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
use crate::main_window_model::{OcrLanguageSaveQueue, should_apply_settings_snapshot};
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
}
