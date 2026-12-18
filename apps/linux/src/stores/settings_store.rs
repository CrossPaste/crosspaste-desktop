//! GTK-free settings & network-interfaces store backed by [`LatestValueMailbox`].
//!
//! Canonical L2 store matching macOS `SettingsStore.swift` and Windows `SettingsStore.cs`.
//! Holds the single app-scoped `SettingsSubscriptionHandle` and `NetworkInterfacesSubscriptionHandle`
//! shared by the Search Window shell, Floating Paste Panel, and Main Window Settings/Extension pages.

use std::sync::Arc;

use crosspaste_ui_core::{
    AppHost, NetworkInterfacesListener, NetworkInterfacesSnapshot, SettingsListener,
    SettingsSnapshot, UiError,
};

use crate::mailbox::LatestValueMailbox;
use crate::stores::CancelableSubscription;

/// Abstract host seam for [`SettingsStore`].
pub trait SettingsHost: Send + Sync {
    fn subscribe_settings(
        &self,
        listener: Arc<dyn SettingsListener>,
    ) -> Result<Box<dyn CancelableSubscription>, UiError>;

    fn subscribe_network_interfaces(
        &self,
        listener: Arc<dyn NetworkInterfacesListener>,
    ) -> Result<Box<dyn CancelableSubscription>, UiError>;
}

impl SettingsHost for AppHost {
    fn subscribe_settings(
        &self,
        listener: Arc<dyn SettingsListener>,
    ) -> Result<Box<dyn CancelableSubscription>, UiError> {
        AppHost::subscribe_settings(self, listener)
            .map(|handle| Box::new(handle) as Box<dyn CancelableSubscription>)
    }

    fn subscribe_network_interfaces(
        &self,
        listener: Arc<dyn NetworkInterfacesListener>,
    ) -> Result<Box<dyn CancelableSubscription>, UiError> {
        AppHost::subscribe_network_interfaces(self, listener)
            .map(|handle| Box::new(handle) as Box<dyn CancelableSubscription>)
    }
}

struct MailboxSettingsListener<W>
where
    W: Fn() + Send + Sync + 'static,
{
    mailbox: Arc<LatestValueMailbox<SettingsSnapshot>>,
    schedule_wakeup: W,
}

impl<W> SettingsListener for MailboxSettingsListener<W>
where
    W: Fn() + Send + Sync + 'static,
{
    fn on_snapshot(&self, snapshot: SettingsSnapshot) {
        if self.mailbox.push(snapshot) {
            (self.schedule_wakeup)();
        }
    }
}

struct MailboxNetworkInterfacesListener<W>
where
    W: Fn() + Send + Sync + 'static,
{
    mailbox: Arc<LatestValueMailbox<NetworkInterfacesSnapshot>>,
    schedule_wakeup: W,
}

impl<W> NetworkInterfacesListener for MailboxNetworkInterfacesListener<W>
where
    W: Fn() + Send + Sync + 'static,
{
    fn on_snapshot(&self, snapshot: NetworkInterfacesSnapshot) {
        if self.mailbox.push(snapshot) {
            (self.schedule_wakeup)();
        }
    }
}

/// App-scoped GTK-free store for persisted settings, network interfaces, source filter list,
/// OCR language save queue, and MCP update coordination.
pub struct SettingsStore {
    snapshot: Option<SettingsSnapshot>,
    has_initial_settings: bool,
    network_interfaces: Option<NetworkInterfacesSnapshot>,
    distinct_sources: Vec<String>,
    ocr_save_queue: OcrLanguageSaveQueue,
    mcp_updating: bool,
    in_flight_mcp_toggle: Option<bool>,
    pending_mcp_toggle: Option<bool>,
    pending_mcp_copy: bool,

    settings_sub: Option<Box<dyn CancelableSubscription>>,
    settings_mailbox: Option<Arc<LatestValueMailbox<SettingsSnapshot>>>,
    net_if_sub: Option<Box<dyn CancelableSubscription>>,
    net_if_mailbox: Option<Arc<LatestValueMailbox<NetworkInterfacesSnapshot>>>,
}

impl Default for SettingsStore {
    fn default() -> Self {
        Self::new()
    }
}

impl SettingsStore {
    pub fn new() -> Self {
        Self {
            snapshot: None,
            has_initial_settings: false,
            network_interfaces: None,
            distinct_sources: Vec::new(),
            ocr_save_queue: OcrLanguageSaveQueue::default(),
            mcp_updating: false,
            in_flight_mcp_toggle: None,
            pending_mcp_toggle: None,
            pending_mcp_copy: false,
            settings_sub: None,
            settings_mailbox: None,
            net_if_sub: None,
            net_if_mailbox: None,
        }
    }

    pub fn attach_settings<W>(
        &mut self,
        host: &dyn SettingsHost,
        schedule_wakeup: W,
    ) -> Result<(), UiError>
    where
        W: Fn() + Send + Sync + 'static,
    {
        self.detach_settings();
        let mailbox = LatestValueMailbox::new();
        let listener: Arc<dyn SettingsListener> = Arc::new(MailboxSettingsListener {
            mailbox: mailbox.clone(),
            schedule_wakeup,
        });
        let sub = host.subscribe_settings(listener)?;
        self.settings_mailbox = Some(mailbox);
        self.settings_sub = Some(sub);
        Ok(())
    }

    pub fn attach_network_interfaces<W>(
        &mut self,
        host: &dyn SettingsHost,
        schedule_wakeup: W,
    ) -> Result<(), UiError>
    where
        W: Fn() + Send + Sync + 'static,
    {
        self.detach_network_interfaces();
        let mailbox = LatestValueMailbox::new();
        let listener: Arc<dyn NetworkInterfacesListener> =
            Arc::new(MailboxNetworkInterfacesListener {
                mailbox: mailbox.clone(),
                schedule_wakeup,
            });
        let sub = host.subscribe_network_interfaces(listener)?;
        self.net_if_mailbox = Some(mailbox);
        self.net_if_sub = Some(sub);
        Ok(())
    }

    pub fn detach_settings(&mut self) {
        if let Some(mailbox) = self.settings_mailbox.take() {
            mailbox.close();
        }
        if let Some(sub) = self.settings_sub.take() {
            sub.cancel();
        }
    }

    pub fn detach_network_interfaces(&mut self) {
        if let Some(mailbox) = self.net_if_mailbox.take() {
            mailbox.close();
        }
        if let Some(sub) = self.net_if_sub.take() {
            sub.cancel();
        }
    }

    pub fn detach(&mut self) {
        self.detach_settings();
        self.detach_network_interfaces();
    }

    /// Drains the latest coalesced settings snapshot and applies it if its revision does not
    /// regress. Returns the accepted snapshot when updated.
    pub fn drain_settings_mailbox(&mut self) -> Option<SettingsSnapshot> {
        let snapshot = self.settings_mailbox.as_ref()?.take_latest()?;
        if self.apply_settings_snapshot(snapshot.clone()) {
            Some(snapshot)
        } else {
            None
        }
    }

    /// Drains the latest coalesced network-interfaces snapshot. Returns `true` if updated.
    pub fn drain_network_interfaces_mailbox(&mut self) -> bool {
        let Some(snapshot) = self.net_if_mailbox.as_ref().and_then(|m| m.take_latest()) else {
            return false;
        };
        self.network_interfaces = Some(snapshot);
        true
    }

    /// Applies `snapshot` only if its revision does not regress behind the currently held snapshot.
    pub fn apply_settings_snapshot(&mut self, snapshot: SettingsSnapshot) -> bool {
        if !should_apply_settings_snapshot(self.snapshot.as_ref(), &snapshot) {
            return false;
        }
        self.snapshot = Some(snapshot);
        self.has_initial_settings = true;
        true
    }

    pub fn set_snapshot_for_test(&mut self, snapshot: Option<SettingsSnapshot>) {
        self.has_initial_settings = snapshot.is_some();
        self.snapshot = snapshot;
    }

    pub fn snapshot(&self) -> Option<&SettingsSnapshot> {
        self.snapshot.as_ref()
    }

    pub fn snapshot_mut(&mut self) -> Option<&mut SettingsSnapshot> {
        self.snapshot.as_mut()
    }

    pub fn has_initial_settings(&self) -> bool {
        self.has_initial_settings
    }

    pub fn network_interfaces(&self) -> Option<&NetworkInterfacesSnapshot> {
        self.network_interfaces.as_ref()
    }

    pub fn set_network_interfaces(&mut self, snapshot: Option<NetworkInterfacesSnapshot>) {
        self.network_interfaces = snapshot;
    }

    pub fn distinct_sources(&self) -> &[String] {
        &self.distinct_sources
    }

    pub fn set_distinct_sources(&mut self, sources: Vec<String>) {
        self.distinct_sources = sources;
    }

    pub fn ocr_save_queue(&self) -> &OcrLanguageSaveQueue {
        &self.ocr_save_queue
    }

    pub fn ocr_save_queue_mut(&mut self) -> &mut OcrLanguageSaveQueue {
        &mut self.ocr_save_queue
    }

    pub fn is_mcp_updating(&self) -> bool {
        self.mcp_updating
    }

    pub fn set_mcp_updating(&mut self, updating: bool) {
        self.mcp_updating = updating;
    }

    pub fn in_flight_mcp_toggle(&self) -> Option<bool> {
        self.in_flight_mcp_toggle
    }

    pub fn set_in_flight_mcp_toggle(&mut self, toggle: Option<bool>) {
        self.in_flight_mcp_toggle = toggle;
    }

    pub fn pending_mcp_toggle(&self) -> Option<bool> {
        self.pending_mcp_toggle
    }

    pub fn set_pending_mcp_toggle(&mut self, toggle: Option<bool>) {
        self.pending_mcp_toggle = toggle;
    }

    pub fn take_pending_mcp_toggle(&mut self) -> Option<bool> {
        self.pending_mcp_toggle.take()
    }

    pub fn pending_mcp_copy(&self) -> bool {
        self.pending_mcp_copy
    }

    pub fn set_pending_mcp_copy(&mut self, pending: bool) {
        self.pending_mcp_copy = pending;
    }

    pub fn replace_pending_mcp_copy(&mut self, pending: bool) -> bool {
        std::mem::replace(&mut self.pending_mcp_copy, pending)
    }
}

impl Drop for SettingsStore {
    fn drop(&mut self) {
        self.detach();
    }
}

/// Validation helpers for the Extensions Proxy section matching Kotlin `ProxySection.kt`.
pub struct ProxySettingsHelper;

impl ProxySettingsHelper {
    pub fn validate_manual_proxy(raw_host: &str, raw_port: &str) -> Option<(String, String)> {
        let host = raw_host.trim();
        let port = raw_port.trim();
        if host.is_empty()
            || host.contains(char::is_whitespace)
            || host.contains('/')
            || host.contains('@')
            || host.contains(':')
        {
            return None;
        }
        if !crosspaste_ui_core::is_valid_proxy_port(port) {
            return None;
        }
        Some((host.to_owned(), port.to_owned()))
    }
}

/// Adds `code` to an ordered OCR language list if absent.
pub fn add_ocr_language(langs: &[String], code: &str) -> Vec<String> {
    let trimmed = code.trim();
    let mut next = langs.to_vec();
    if !trimmed.is_empty() && !next.iter().any(|existing| existing == trimmed) {
        next.push(trimmed.to_owned());
    }
    next
}

/// Removes `code` from an ordered OCR language list.
pub fn remove_ocr_language(langs: &[String], code: &str) -> Vec<String> {
    langs
        .iter()
        .filter(|l| l.as_str() != code)
        .cloned()
        .collect()
}

/// Moves an OCR language entry from `from` to `to`, clamping out-of-bounds operations safely.
pub fn move_ocr_language(langs: &[String], from: usize, to: usize) -> Vec<String> {
    if from >= langs.len() || to >= langs.len() || from == to {
        return langs.to_vec();
    }
    let mut next = langs.to_vec();
    let item = next.remove(from);
    next.insert(to, item);
    next
}

/// Returns `true` when `incoming` should replace `current` without regressing to an older
/// settings snapshot revision.
///
/// Strictly older revisions are rejected so out-of-order async save results never overwrite newer
/// subscribed settings snapshots.
pub fn should_apply_settings_snapshot(
    current: Option<&SettingsSnapshot>,
    incoming: &SettingsSnapshot,
) -> bool {
    match current {
        None => true,
        Some(cur) => incoming.revision >= cur.revision,
    }
}

/// Serializes rapid OCR language list mutations (add / remove / reorder) onto a single latest
/// draft so consecutive clicks never overwrite each other across concurrent background saves.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct OcrLanguageSaveQueue {
    /// Target value currently being persisted on a background thread.
    in_flight: Option<String>,
    /// Newer user-edited target queued while `in_flight` is still running.
    queued: Option<String>,
}

impl OcrLanguageSaveQueue {
    /// Returns the authoritative draft string if any save is in flight or queued, otherwise
    /// falls back to `persisted`.
    pub fn effective_language<'a>(&'a self, persisted: &'a str) -> &'a str {
        self.queued
            .as_deref()
            .or(self.in_flight.as_deref())
            .unwrap_or(persisted)
    }

    pub fn is_busy(&self) -> bool {
        self.in_flight.is_some() || self.queued.is_some()
    }

    /// Records a new desired `ocr_language` value. Returns `Some(to_dispatch)` when a background
    /// save should be started immediately, or `None` if a save is already running (the new value
    /// will be dispatched automatically when the current save completes) or nothing changed.
    pub fn enqueue(&mut self, next: String, persisted: &str) -> Option<String> {
        if self.effective_language(persisted) == next {
            return None;
        }
        if self.in_flight.is_none() {
            self.in_flight = Some(next.clone());
            Some(next)
        } else {
            self.queued = Some(next);
            None
        }
    }

    /// Completes the current in-flight save. Returns `Some(next_to_dispatch)` if another edit was
    /// queued while saving, or `None` when idle. On error, clears any stale queue so UI reverts
    /// cleanly to the persisted snapshot.
    pub fn finish(&mut self, succeeded: bool) -> Option<String> {
        self.in_flight = None;
        if !succeeded {
            self.queued = None;
            return None;
        }
        if let Some(next) = self.queued.take() {
            self.in_flight = Some(next.clone());
            Some(next)
        } else {
            None
        }
    }
}

/// Resolves a persisted `font` configuration value (either a Kotlin-compatible `system:<encoded>`
/// URI or a plain font family name) into a clean font family name, or `None` for default/system
/// or unsupported URI schemes (`file:`, `resource:`, etc.).
pub fn resolve_font_family_name(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    let candidate = if let Some((scheme, encoded)) = trimmed.split_once(':') {
        if !scheme.eq_ignore_ascii_case("system") {
            return None;
        }
        percent_decode_utf8(encoded).trim().to_owned()
    } else {
        trimmed.to_owned()
    };

    if candidate.is_empty()
        || candidate.eq_ignore_ascii_case("system")
        || candidate.eq_ignore_ascii_case("default")
        || candidate.chars().any(|c| c.is_control())
    {
        return None;
    }

    Some(candidate)
}

fn percent_decode_utf8(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| input.to_owned())
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Validates and formats a configured UI font family for GTK CSS (`"Font Name", sans-serif`).
/// Supports both Kotlin `system:` URIs (e.g. `system:DejaVu%20Sans%20Mono`) and plain font names.
pub fn format_css_font_family(font: &str) -> Option<String> {
    let family = resolve_font_family_name(font)?;
    let escaped = family.replace('\\', "\\\\").replace('"', "\\\"");
    Some(format!("\"{escaped}\", sans-serif"))
}

/// RFC 3986 percent-encoding for URL query values and `system:` font URIs.
pub fn percent_encode_query(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 16);
    for byte in input.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => {
                use std::fmt::Write;
                let _ = write!(&mut out, "%{byte:02X}");
            }
        }
    }
    out
}

/// Encodes a system font family name into Kotlin's persisted `system:<encoded>` URI format.
/// Empty or `"System"` / `"Default"` values normalize to an empty string (system default).
pub fn encode_system_font_uri(family: &str) -> String {
    let trimmed = family.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("system")
        || trimmed.eq_ignore_ascii_case("default")
    {
        return String::new();
    }
    format!("system:{}", percent_encode_query(trimmed))
}

/// Formats a persisted `font` configuration value for display in the Appearance Font row.
pub fn font_display_name(raw: &str, system_label: &str) -> String {
    resolve_font_family_name(raw).unwrap_or_else(|| system_label.to_owned())
}

/// Formats the sync listener port matching Kotlin `NetworkSettingsContentView.kt`:
/// `port == 0` displays `unknown_label`, otherwise the decimal port number.
pub fn format_sync_port(port: u16, unknown_label: &str) -> String {
    if port == 0 {
        unknown_label.to_owned()
    } else {
        port.to_string()
    }
}

/// Computes the updated `(use_network_interfaces, enable_discovery)` pair when toggling one
/// network interface checkbox (1:1 with Kotlin `NetworkSettingsContentView.kt`).
pub fn compute_network_interface_toggle(
    current_interfaces: &[String],
    interface_name: &str,
    checked: bool,
) -> (Vec<String>, bool) {
    let mut next = current_interfaces.to_vec();
    if checked {
        if !next.iter().any(|n| n == interface_name) {
            next.push(interface_name.to_owned());
        }
    } else {
        next.retain(|n| n != interface_name);
    }
    let enable_discovery = !next.is_empty();
    (next, enable_discovery)
}

/// Computes the updated `(use_network_interfaces, enable_discovery)` pair when toggling the
/// discovery switch itself (1:1 with Kotlin `NetworkSettingsContentView.kt`).
pub fn compute_discovery_toggle(
    available_interfaces: &[String],
    enabled: bool,
) -> (Vec<String>, bool) {
    if enabled {
        let next = available_interfaces.first().cloned().into_iter().collect();
        (next, true)
    } else {
        (Vec::new(), false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crosspaste_ui_core::{PastePanelButtonSize, ThemeMode};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    struct FakeSub(Arc<AtomicBool>);
    impl CancelableSubscription for FakeSub {
        fn cancel(&self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    struct FakeSettingsHost {
        settings_listener: Mutex<Option<Arc<dyn SettingsListener>>>,
        net_if_listener: Mutex<Option<Arc<dyn NetworkInterfacesListener>>>,
        settings_cancelled: Arc<AtomicBool>,
        net_if_cancelled: Arc<AtomicBool>,
    }

    impl FakeSettingsHost {
        fn new() -> Self {
            Self {
                settings_listener: Mutex::new(None),
                net_if_listener: Mutex::new(None),
                settings_cancelled: Arc::new(AtomicBool::new(false)),
                net_if_cancelled: Arc::new(AtomicBool::new(false)),
            }
        }

        fn emit_settings(&self, revision: u64, height: u32) {
            if let Some(l) = self.settings_listener.lock().unwrap().as_ref() {
                l.on_snapshot(dummy_settings(revision, height));
            }
        }

        fn emit_net_if(&self, revision: u64) {
            if let Some(l) = self.net_if_listener.lock().unwrap().as_ref() {
                l.on_snapshot(NetworkInterfacesSnapshot {
                    revision,
                    interfaces: Vec::new(),
                });
            }
        }
    }

    impl SettingsHost for FakeSettingsHost {
        fn subscribe_settings(
            &self,
            listener: Arc<dyn SettingsListener>,
        ) -> Result<Box<dyn CancelableSubscription>, UiError> {
            *self.settings_listener.lock().unwrap() = Some(listener);
            Ok(Box::new(FakeSub(self.settings_cancelled.clone())))
        }

        fn subscribe_network_interfaces(
            &self,
            listener: Arc<dyn NetworkInterfacesListener>,
        ) -> Result<Box<dyn CancelableSubscription>, UiError> {
            *self.net_if_listener.lock().unwrap() = Some(listener);
            Ok(Box::new(FakeSub(self.net_if_cancelled.clone())))
        }
    }

    fn dummy_settings(revision: u64, height: u32) -> SettingsSnapshot {
        SettingsSnapshot {
            revision,
            app_version: "3.0.0".into(),
            language_code: Some("en".into()),
            font: String::new(),
            theme_mode: ThemeMode::System,
            enable_auto_start_up: false,
            auto_download_update: false,
            enable_debug_mode: false,
            search_window_height: height,
            enable_search_window_animation: true,
            search_window_cover_taskbar: false,
            show_dock_icon: true,
            show_paste_panel_button: true,
            paste_panel_button_size: PastePanelButtonSize::Normal,
            enable_pasteboard_listening: true,
            paste_primary_type_only: false,
            legacy_software_compatibility: false,
            enable_url_preview: true,
            enable_sound_effect: true,
            source_exclusions: Vec::new(),
            source_exclusion_patterns: Vec::new(),
            max_non_file_paste_size_mib: 16,
            max_backup_file_size_mib: 64,
            large_file_destination_path: String::new(),
            resolved_large_file_destination_path: "/tmp".into(),
            port: 13135,
            enable_discovery: true,
            use_network_interfaces: Vec::new(),
            unresolved_legacy_network_interfaces: Vec::new(),
            enable_encrypt_sync: true,
            enable_clipboard_relay: false,
            enable_auto_paste_pull: true,
            enable_auto_pull_write_clipboard: false,
            enable_remote_show_pairing_code: true,
            enable_sync_text: true,
            enable_sync_url: true,
            enable_sync_html: true,
            enable_sync_rtf: true,
            enable_sync_image: true,
            enable_sync_file: true,
            enable_sync_color: true,
            enabled_sync_file_size_limit: true,
            max_sync_file_size_mib: 128,
            use_default_storage_path: true,
            storage_path: String::new(),
            effective_storage_path: "/tmp/crosspaste".into(),
            enable_expiration_cleanup: true,
            image_clean_time_index: 0,
            file_clean_time_index: 0,
            enable_threshold_cleanup: true,
            max_storage_mib: 1024,
            cleanup_percentage: 20,
            show_tutorial: false,
            last_seen_changelog_version: "3.0.0".into(),
            show_changelog_badge: false,
            ocr_language: String::new(),
            use_manual_proxy: false,
            proxy_type: String::new(),
            proxy_host: String::new(),
            proxy_port: String::new(),
            show_grant_accessibility: false,
            show_install_cli_prompt: false,
            enable_mcp_server: false,
            mcp_server_port: 18765,
            linux_remote_desktop_restore_token: String::new(),
        }
    }

    #[test]
    fn coalesces_settings_and_net_interfaces_with_revision_guard_and_detach() {
        let host = FakeSettingsHost::new();
        let settings_wakeups = Arc::new(AtomicUsize::new(0));
        let net_wakeups = Arc::new(AtomicUsize::new(0));

        let mut store = SettingsStore::new();
        let sw = settings_wakeups.clone();
        store
            .attach_settings(&host, move || {
                sw.fetch_add(1, Ordering::SeqCst);
            })
            .unwrap();
        let nw = net_wakeups.clone();
        store
            .attach_network_interfaces(&host, move || {
                nw.fetch_add(1, Ordering::SeqCst);
            })
            .unwrap();

        host.emit_settings(1, 320);
        host.emit_settings(3, 380);
        assert_eq!(settings_wakeups.load(Ordering::SeqCst), 1);

        let drained = store.drain_settings_mailbox().expect("settings expected");
        assert_eq!(drained.revision, 3);
        assert_eq!(drained.search_window_height, 380);
        assert!(store.has_initial_settings());

        // Stale revision must be ignored.
        host.emit_settings(2, 300);
        assert!(store.drain_settings_mailbox().is_none());
        assert_eq!(store.snapshot().unwrap().revision, 3);

        // Network interfaces coalesce too.
        host.emit_net_if(1);
        host.emit_net_if(4);
        assert_eq!(net_wakeups.load(Ordering::SeqCst), 1);
        assert!(store.drain_network_interfaces_mailbox());
        assert_eq!(store.network_interfaces().unwrap().revision, 4);

        // Detach cancels both handles and drops pending snapshots.
        host.emit_settings(5, 420);
        host.emit_net_if(5);
        store.detach();
        assert!(host.settings_cancelled.load(Ordering::SeqCst));
        assert!(host.net_if_cancelled.load(Ordering::SeqCst));
        assert!(store.drain_settings_mailbox().is_none());
        assert!(!store.drain_network_interfaces_mailbox());
    }

    #[test]
    fn proxy_validators_match_kotlin_bounds() {
        assert_eq!(
            ProxySettingsHelper::validate_manual_proxy(" 127.0.0.1 ", " 7890 "),
            Some(("127.0.0.1".into(), "7890".into()))
        );
        assert_eq!(
            ProxySettingsHelper::validate_manual_proxy("http://127.0.0.1", "7890"),
            None
        );
        assert_eq!(
            ProxySettingsHelper::validate_manual_proxy("127.0.0.1", "99999"),
            None
        );
    }

    #[test]
    fn ocr_language_order_helpers() {
        let langs = vec!["eng".to_owned(), "chi_sim".to_owned(), "jpn".to_owned()];
        assert_eq!(
            move_ocr_language(&langs, 2, 0),
            vec!["jpn", "eng", "chi_sim"]
        );
        assert_eq!(move_ocr_language(&langs, 1, 1), langs);
        assert_eq!(move_ocr_language(&langs, 9, 0), langs);
        assert_eq!(
            add_ocr_language(&langs, "kor"),
            vec!["eng", "chi_sim", "jpn", "kor"]
        );
        assert_eq!(add_ocr_language(&langs, "eng"), langs);
        assert_eq!(remove_ocr_language(&langs, "chi_sim"), vec!["eng", "jpn"]);
    }

    #[test]
    fn ocr_language_save_queue_serializes_rapid_consecutive_edits() {
        let mut q = OcrLanguageSaveQueue::default();
        let persisted = "eng+chi_sim+jpn";
        assert_eq!(q.effective_language(persisted), "eng+chi_sim+jpn");

        let first = q.enqueue("eng+jpn+chi_sim".into(), persisted);
        assert_eq!(first.as_deref(), Some("eng+jpn+chi_sim"));
        assert!(q.is_busy());

        let second = q.enqueue("jpn+chi_sim".into(), persisted);
        assert_eq!(second, None);
        assert_eq!(q.effective_language(persisted), "jpn+chi_sim");

        let dispatched = q.finish(true);
        assert_eq!(dispatched.as_deref(), Some("jpn+chi_sim"));
        assert!(q.is_busy());

        assert_eq!(q.finish(true), None);
        assert!(!q.is_busy());

        assert_eq!(
            q.enqueue("eng".into(), "jpn+chi_sim").as_deref(),
            Some("eng")
        );
        assert_eq!(q.enqueue("kor".into(), "jpn+chi_sim"), None);
        assert_eq!(q.finish(false), None);
        assert!(!q.is_busy());
    }

    #[test]
    fn format_css_font_family_handles_legacy_system_uris_and_plain_names() {
        assert_eq!(format_css_font_family(""), None);
        assert_eq!(format_css_font_family("  System "), None);
        assert_eq!(format_css_font_family("default"), None);
        assert_eq!(format_css_font_family("Bad\nFont"), None);
        assert_eq!(format_css_font_family("file:///tmp/custom.ttf"), None);
        assert_eq!(format_css_font_family("resource:fonts/inter.ttf"), None);
        assert_eq!(
            resolve_font_family_name("system:DejaVu%20Sans%20Mono"),
            Some("DejaVu Sans Mono".into())
        );
        assert_eq!(
            format_css_font_family("system:DejaVu%20Sans%20Mono"),
            Some("\"DejaVu Sans Mono\", sans-serif".into())
        );
        assert_eq!(
            format_css_font_family("SYSTEM:Noto%20Sans%20CJK%20SC"),
            Some("\"Noto Sans CJK SC\", sans-serif".into())
        );
        assert_eq!(
            format_css_font_family("Noto Sans CJK SC"),
            Some("\"Noto Sans CJK SC\", sans-serif".into())
        );
        // Multi-byte UTF-8 font family names where byte offset 7 falls mid-character must not panic.
        assert_eq!(
            resolve_font_family_name("思源黑体"),
            Some("思源黑体".into())
        );
        assert_eq!(
            format_css_font_family("思源黑体"),
            Some("\"思源黑体\", sans-serif".into())
        );
        assert_eq!(
            resolve_font_family_name("system:%E6%80%9D%E6%BA%90%E9%BB%91%E4%BD%93"),
            Some("思源黑体".into())
        );
        assert_eq!(
            resolve_font_family_name("system:思源黑体"),
            Some("思源黑体".into())
        );
        assert_eq!(
            format_css_font_family(r#"My "Quoted" Font"#),
            Some(r#""My \"Quoted\" Font", sans-serif"#.into())
        );
    }

    #[test]
    fn network_interface_and_discovery_toggles_stay_in_sync() {
        let (ifaces, disc) = compute_network_interface_toggle(&["eth0".into()], "eth0", false);
        assert!(ifaces.is_empty());
        assert!(!disc);

        let (ifaces2, disc2) = compute_network_interface_toggle(&[], "eth0", true);
        assert_eq!(ifaces2, vec!["eth0"]);
        assert!(disc2);

        let (ifaces3, disc3) = compute_discovery_toggle(&["eth0".into(), "wlan0".into()], true);
        assert_eq!(ifaces3, vec!["eth0"]);
        assert!(disc3);

        let (ifaces4, disc4) = compute_discovery_toggle(&["eth0".into()], false);
        assert!(ifaces4.is_empty());
        assert!(!disc4);
    }

    #[test]
    fn system_font_uri_and_display_name_round_trip() {
        assert_eq!(encode_system_font_uri(""), "");
        assert_eq!(encode_system_font_uri("System"), "");
        assert_eq!(encode_system_font_uri("default"), "");
        assert_eq!(
            encode_system_font_uri("Noto Sans CJK SC"),
            "system:Noto%20Sans%20CJK%20SC"
        );
        assert_eq!(
            resolve_font_family_name(&encode_system_font_uri("Noto Sans CJK SC")),
            Some("Noto Sans CJK SC".into())
        );
        assert_eq!(font_display_name("", "System"), "System");
        assert_eq!(
            font_display_name("system:DejaVu%20Sans", "System"),
            "DejaVu Sans"
        );
    }

    #[test]
    fn format_sync_port_matches_kotlin() {
        assert_eq!(format_sync_port(0, "Unknown"), "Unknown");
        assert_eq!(format_sync_port(13135, "Unknown"), "13135");
    }

    #[test]
    fn settings_snapshot_revision_guard_rejects_strictly_older_revisions() {
        let mut rev2 = SettingsSnapshot {
            revision: 2,
            app_version: "3.0.0".into(),
            language_code: Some("en".into()),
            font: String::new(),
            theme_mode: crosspaste_ui_core::ThemeMode::System,
            enable_auto_start_up: false,
            auto_download_update: false,
            enable_debug_mode: false,
            search_window_height: 320,
            enable_search_window_animation: true,
            search_window_cover_taskbar: false,
            show_dock_icon: true,
            show_paste_panel_button: true,
            paste_panel_button_size: crosspaste_ui_core::PastePanelButtonSize::Normal,
            enable_pasteboard_listening: true,
            paste_primary_type_only: false,
            legacy_software_compatibility: false,
            enable_url_preview: true,
            enable_sound_effect: true,
            source_exclusions: Vec::new(),
            source_exclusion_patterns: Vec::new(),
            max_non_file_paste_size_mib: 16,
            max_backup_file_size_mib: 64,
            large_file_destination_path: String::new(),
            resolved_large_file_destination_path: "/tmp".into(),
            port: 13135,
            enable_discovery: true,
            use_network_interfaces: Vec::new(),
            unresolved_legacy_network_interfaces: Vec::new(),
            enable_encrypt_sync: true,
            enable_clipboard_relay: false,
            enable_auto_paste_pull: true,
            enable_auto_pull_write_clipboard: false,
            enable_remote_show_pairing_code: true,
            enable_sync_text: true,
            enable_sync_url: true,
            enable_sync_html: true,
            enable_sync_rtf: true,
            enable_sync_image: true,
            enable_sync_file: true,
            enable_sync_color: true,
            enabled_sync_file_size_limit: true,
            max_sync_file_size_mib: 128,
            use_default_storage_path: true,
            storage_path: String::new(),
            effective_storage_path: "/tmp/crosspaste".into(),
            enable_expiration_cleanup: true,
            image_clean_time_index: 0,
            file_clean_time_index: 0,
            enable_threshold_cleanup: true,
            max_storage_mib: 1024,
            cleanup_percentage: 20,
            show_tutorial: false,
            last_seen_changelog_version: "3.0.0".into(),
            show_changelog_badge: false,
            ocr_language: "eng".into(),
            use_manual_proxy: false,
            proxy_type: String::new(),
            proxy_host: String::new(),
            proxy_port: String::new(),
            show_grant_accessibility: false,
            show_install_cli_prompt: false,
            enable_mcp_server: false,
            mcp_server_port: 13130,
            linux_remote_desktop_restore_token: String::new(),
        };
        assert!(should_apply_settings_snapshot(None, &rev2));
        let mut rev1 = rev2.clone();
        rev1.revision = 1;
        assert!(
            !should_apply_settings_snapshot(Some(&rev2), &rev1),
            "Strictly older settings snapshot must be rejected"
        );
        assert!(should_apply_settings_snapshot(Some(&rev2), &rev2));
        rev2.revision = 3;
        assert!(should_apply_settings_snapshot(Some(&rev1), &rev2));
    }
}
