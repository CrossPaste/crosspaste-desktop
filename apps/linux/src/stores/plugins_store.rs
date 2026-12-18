//! GTK-free plugins catalog store backed by [`LatestValueMailbox`].
//!
//! Canonical L2 store matching macOS `PluginsStore.swift` and Windows `PluginsStore.cs`.
//! Holds the single app-scoped `PluginsSubscriptionHandle` shared by the Search Window card
//! context menus and the Main Window Plugins page.

use crosspaste_ui_core::CliSymlinkState;
use std::sync::Arc;

use crosspaste_ui_core::{
    AppHost, PluginItemViewModel, PluginListSnapshot, PluginsListener, UiError,
};

use crate::mailbox::LatestValueMailbox;
use crate::stores::CancelableSubscription;

/// Abstract host seam for [`PluginsStore`].
pub trait PluginsHost: Send + Sync {
    fn subscribe_plugins(
        &self,
        listener: Arc<dyn PluginsListener>,
    ) -> Result<Box<dyn CancelableSubscription>, UiError>;
}

impl PluginsHost for AppHost {
    fn subscribe_plugins(
        &self,
        listener: Arc<dyn PluginsListener>,
    ) -> Result<Box<dyn CancelableSubscription>, UiError> {
        AppHost::subscribe_plugins(self, listener)
            .map(|handle| Box::new(handle) as Box<dyn CancelableSubscription>)
    }
}

struct MailboxPluginsListener<W>
where
    W: Fn() + Send + Sync + 'static,
{
    mailbox: Arc<LatestValueMailbox<PluginListSnapshot>>,
    schedule_wakeup: W,
}

impl<W> PluginsListener for MailboxPluginsListener<W>
where
    W: Fn() + Send + Sync + 'static,
{
    fn on_plugins_changed(&self, snapshot: PluginListSnapshot) {
        if self.mailbox.push(snapshot) {
            (self.schedule_wakeup)();
        }
    }
}

/// App-scoped GTK-free store for installed plugins and reload state.
pub struct PluginsStore {
    snapshot: Option<PluginListSnapshot>,
    reloading: bool,
    subscription: Option<Box<dyn CancelableSubscription>>,
    mailbox: Option<Arc<LatestValueMailbox<PluginListSnapshot>>>,
}

impl Default for PluginsStore {
    fn default() -> Self {
        Self::new()
    }
}

impl PluginsStore {
    pub fn new() -> Self {
        Self {
            snapshot: None,
            reloading: false,
            subscription: None,
            mailbox: None,
        }
    }

    pub fn attach<W>(&mut self, host: &dyn PluginsHost, schedule_wakeup: W) -> Result<(), UiError>
    where
        W: Fn() + Send + Sync + 'static,
    {
        self.detach();
        let mailbox = LatestValueMailbox::new();
        let listener: Arc<dyn PluginsListener> = Arc::new(MailboxPluginsListener {
            mailbox: mailbox.clone(),
            schedule_wakeup,
        });
        let sub = host.subscribe_plugins(listener)?;
        self.mailbox = Some(mailbox);
        self.subscription = Some(sub);
        Ok(())
    }

    pub fn detach(&mut self) {
        if let Some(mailbox) = self.mailbox.take() {
            mailbox.close();
        }
        if let Some(sub) = self.subscription.take() {
            sub.cancel();
        }
    }

    /// Drains the latest coalesced plugin catalog snapshot. Returns `true` if a new snapshot arrived.
    pub fn drain_mailbox(&mut self) -> bool {
        let Some(snapshot) = self.mailbox.as_ref().and_then(|m| m.take_latest()) else {
            return false;
        };
        self.snapshot = Some(snapshot);
        true
    }

    pub fn set_snapshot(&mut self, snapshot: Option<PluginListSnapshot>) {
        self.snapshot = snapshot;
    }

    pub fn snapshot(&self) -> Option<&PluginListSnapshot> {
        self.snapshot.as_ref()
    }

    pub fn is_reloading(&self) -> bool {
        self.reloading
    }

    pub fn set_reloading(&mut self, reloading: bool) {
        self.reloading = reloading;
    }

    /// Returns `true` if `pending` still matches the currently loaded plugin manifest & eligibility.
    pub fn is_consent_still_valid(&self, pending: &PluginItemViewModel) -> bool {
        self.snapshot
            .as_ref()
            .is_some_and(|snap| plugin_consent_still_valid(pending, &snap.plugins))
    }
}

impl Drop for PluginsStore {
    fn drop(&mut self) {
        self.detach();
    }
}

/// Built-in MCP Server endpoint & port validation helpers matching Kotlin `McpContentView.kt`.
pub struct McpExtensionConfig;

impl McpExtensionConfig {
    pub const DEFAULT_PORT: u16 = 13130;
    pub const MIN_PORT: u16 = 1024;
    pub const MAX_PORT: u16 = 65535;
    pub const HTTP_PATH: &'static str = "/mcp";

    pub fn resolve_port(raw_port: u16) -> u16 {
        if raw_port >= Self::MIN_PORT {
            raw_port
        } else {
            Self::DEFAULT_PORT
        }
    }

    pub fn endpoint_url(port: u16) -> String {
        format!(
            "http://127.0.0.1:{}{}",
            Self::resolve_port(port),
            Self::HTTP_PATH
        )
    }

    pub fn claude_command(port: u16) -> String {
        format!(
            "claude mcp add --transport http crosspaste {}",
            Self::endpoint_url(port)
        )
    }

    pub fn parse_valid_port(raw: &str) -> Option<u16> {
        let parsed: u16 = raw.trim().parse().ok()?;
        (parsed >= Self::MIN_PORT).then_some(parsed)
    }
}

/// CLI tool status presentation helpers matching macOS `CliToolView` & Windows `CliToolPresentation`.
pub struct CliToolPresentation;

impl CliToolPresentation {
    pub fn title_key(state: CliSymlinkState) -> &'static str {
        match state {
            CliSymlinkState::Probing
            | CliSymlinkState::BinaryMissing
            | CliSymlinkState::ExternallyManaged => "command_line",
            CliSymlinkState::Installed
            | CliSymlinkState::NotInstalled
            | CliSymlinkState::NeedsRepair
            | CliSymlinkState::Translocated
            | CliSymlinkState::Conflict => "install_cli_tool",
        }
    }

    pub fn subtitle_key(state: CliSymlinkState, is_debug: bool) -> &'static str {
        match state {
            CliSymlinkState::Translocated => "cli_tool_translocated_desc",
            CliSymlinkState::Conflict => "cli_tool_conflict_desc",
            CliSymlinkState::ExternallyManaged => "cli_tool_external_desc",
            CliSymlinkState::BinaryMissing => {
                if is_debug {
                    "cli_binary_missing_dev_desc"
                } else {
                    "cli_binary_missing_desc"
                }
            }
            CliSymlinkState::NotInstalled
            | CliSymlinkState::NeedsRepair
            | CliSymlinkState::Installed
            | CliSymlinkState::Probing => "install_cli_tool_desc",
        }
    }

    pub fn is_actionable(state: CliSymlinkState) -> bool {
        matches!(
            state,
            CliSymlinkState::NotInstalled | CliSymlinkState::NeedsRepair
        )
    }

    pub fn action_key(state: CliSymlinkState) -> &'static str {
        if state == CliSymlinkState::NeedsRepair {
            "repair"
        } else {
            "install"
        }
    }
}

/// Formats the plugin identity metadata line shown in the enable-consent dialog, matching
/// Kotlin `PluginsContentView.kt`, macOS `PluginsExtensionView`, and Windows `PluginsModalOverlay`.
pub fn format_plugin_metadata_line(plugin: &PluginItemViewModel) -> String {
    let id_part = plugin.id.as_deref().unwrap_or(&plugin.directory_name);
    let version_part = plugin
        .version
        .as_deref()
        .filter(|v| !v.is_empty())
        .map(|v| format!(" {v}"))
        .unwrap_or_default();
    let types_part = plugin.paste_types.join(", ");
    format!("{id_part}{version_part} · {types_part}")
}

/// Verifies whether a pending enable-consent plugin still matches the latest scanned manifest
/// (manifest drift guard matching macOS `PluginsExtensionView` & Windows `PluginsModalOverlay`).
pub fn plugin_consent_still_valid(
    pending: &PluginItemViewModel,
    updated_plugins: &[PluginItemViewModel],
) -> bool {
    updated_plugins.iter().any(|latest| {
        latest.directory_path == pending.directory_path
            && latest.id == pending.id
            && latest.version == pending.version
            && latest.paste_types == pending.paste_types
            && latest.hosts == pending.hosts
            && latest.toggleable
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crosspaste_ui_core::PasteKind;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    struct FakeSub(Arc<AtomicBool>);
    impl CancelableSubscription for FakeSub {
        fn cancel(&self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    struct FakePluginsHost {
        listener: Mutex<Option<Arc<dyn PluginsListener>>>,
        cancelled: Arc<AtomicBool>,
    }

    impl FakePluginsHost {
        fn new() -> Self {
            Self {
                listener: Mutex::new(None),
                cancelled: Arc::new(AtomicBool::new(false)),
            }
        }

        fn emit(&self, snapshot: PluginListSnapshot) {
            if let Some(l) = self.listener.lock().unwrap().as_ref() {
                l.on_plugins_changed(snapshot);
            }
        }
    }

    impl PluginsHost for FakePluginsHost {
        fn subscribe_plugins(
            &self,
            listener: Arc<dyn PluginsListener>,
        ) -> Result<Box<dyn CancelableSubscription>, UiError> {
            *self.listener.lock().unwrap() = Some(listener);
            Ok(Box::new(FakeSub(self.cancelled.clone())))
        }
    }

    #[test]
    fn coalesces_plugin_catalog_updates_and_cancels_on_detach() {
        let host = FakePluginsHost::new();
        let wakeups = Arc::new(AtomicUsize::new(0));
        let w = wakeups.clone();

        let mut store = PluginsStore::new();
        store
            .attach(&host, move || {
                w.fetch_add(1, Ordering::SeqCst);
            })
            .unwrap();

        host.emit(PluginListSnapshot {
            revision: 1,
            plugins_directory: "/tmp/plugins-1".to_owned(),
            plugins: Vec::new(),
        });
        host.emit(PluginListSnapshot {
            revision: 2,
            plugins_directory: "/tmp/plugins-2".to_owned(),
            plugins: Vec::new(),
        });
        assert_eq!(wakeups.load(Ordering::SeqCst), 1);

        assert!(store.drain_mailbox());
        assert_eq!(
            store.snapshot().map(|s| s.plugins_directory.as_str()),
            Some("/tmp/plugins-2")
        );
        assert!(!store.drain_mailbox());

        host.emit(PluginListSnapshot {
            revision: 3,
            plugins_directory: "/tmp/plugins-3".to_owned(),
            plugins: Vec::new(),
        });
        store.detach();
        assert!(host.cancelled.load(Ordering::SeqCst));
        assert!(!store.drain_mailbox());
        assert_eq!(
            store.snapshot().map(|s| s.plugins_directory.as_str()),
            Some("/tmp/plugins-2")
        );
    }

    #[test]
    fn synchronous_initial_callback_during_attach_preserves_first_snapshot_for_deferred_drain() {
        struct SyncInitialPluginsHost {
            cancelled: Arc<AtomicBool>,
        }

        impl PluginsHost for SyncInitialPluginsHost {
            fn subscribe_plugins(
                &self,
                listener: Arc<dyn PluginsListener>,
            ) -> Result<Box<dyn CancelableSubscription>, UiError> {
                // Mirrors `PluginsService::subscribe`, which emits the initial snapshot
                // synchronously on the calling thread before returning the subscription handle.
                listener.on_plugins_changed(PluginListSnapshot {
                    revision: 1,
                    plugins_directory: "/tmp/sync-initial".to_owned(),
                    plugins: Vec::new(),
                });
                Ok(Box::new(FakeSub(self.cancelled.clone())))
            }
        }

        let host = SyncInitialPluginsHost {
            cancelled: Arc::new(AtomicBool::new(false)),
        };
        let wakeups = Arc::new(AtomicUsize::new(0));
        let w = wakeups.clone();

        let store = std::cell::RefCell::new(PluginsStore::new());
        // Simulates `ShellController::attach_host_subscriptions` holding a `RefMut` while
        // scheduling a deferred wakeup (e.g. `glib::idle_add_once`).
        store
            .borrow_mut()
            .attach(&host, move || {
                w.fetch_add(1, Ordering::SeqCst);
            })
            .unwrap();
        assert_eq!(wakeups.load(Ordering::SeqCst), 1);

        // Once the deferred wakeup runs after `attach` returns, the mailbox is installed and the
        // initial snapshot is drained cleanly.
        assert!(store.borrow_mut().drain_mailbox());
        assert_eq!(
            store
                .borrow()
                .snapshot()
                .map(|s| s.plugins_directory.as_str()),
            Some("/tmp/sync-initial")
        );
    }

    #[test]
    fn mcp_config_validators_match_kotlin_bounds() {
        assert_eq!(McpExtensionConfig::resolve_port(0), 13130);
        assert_eq!(McpExtensionConfig::resolve_port(14000), 14000);
        assert_eq!(McpExtensionConfig::parse_valid_port("1023"), None);
        assert_eq!(McpExtensionConfig::parse_valid_port("13130"), Some(13130));
        assert_eq!(
            McpExtensionConfig::claude_command(13130),
            "claude mcp add --transport http crosspaste http://127.0.0.1:13130/mcp"
        );
    }

    #[test]
    fn cli_tool_presentation_matches_macos_and_windows_keys() {
        assert_eq!(
            CliToolPresentation::title_key(CliSymlinkState::Installed),
            "install_cli_tool"
        );
        assert_eq!(
            CliToolPresentation::title_key(CliSymlinkState::ExternallyManaged),
            "command_line"
        );
        assert_eq!(
            CliToolPresentation::subtitle_key(CliSymlinkState::BinaryMissing, false),
            "cli_binary_missing_desc"
        );
        assert_eq!(
            CliToolPresentation::subtitle_key(CliSymlinkState::BinaryMissing, true),
            "cli_binary_missing_dev_desc"
        );
        assert!(CliToolPresentation::is_actionable(
            CliSymlinkState::NotInstalled
        ));
        assert!(CliToolPresentation::is_actionable(
            CliSymlinkState::NeedsRepair
        ));
        assert!(!CliToolPresentation::is_actionable(
            CliSymlinkState::Installed
        ));
        assert_eq!(
            CliToolPresentation::action_key(CliSymlinkState::NotInstalled),
            "install"
        );
        assert_eq!(
            CliToolPresentation::action_key(CliSymlinkState::NeedsRepair),
            "repair"
        );
    }

    #[test]
    fn plugin_consent_drift_guard_and_metadata_line() {
        let base = PluginItemViewModel {
            id: Some("com.crosspaste.translate".into()),
            directory_name: "translate".into(),
            directory_path: "/tmp/plugins/translate".into(),
            display_name: "Translate".into(),
            version: Some("1.0.0".into()),
            paste_types: vec!["text".into(), "url".into()],
            supported_kinds: vec![PasteKind::Text, PasteKind::Url],
            hosts: vec!["api.example.com".into()],
            actions: Vec::new(),
            enabled: false,
            toggleable: true,
            runnable: false,
            status_text: "Ready".into(),
            has_error_status: false,
        };
        assert_eq!(
            format_plugin_metadata_line(&base),
            "com.crosspaste.translate 1.0.0 · text, url"
        );
        assert!(plugin_consent_still_valid(
            &base,
            std::slice::from_ref(&base)
        ));

        let mut drifted = base.clone();
        drifted.hosts.push("evil.example.com".into());
        assert!(!plugin_consent_still_valid(&base, &[drifted]));

        let mut disabled = base.clone();
        disabled.toggleable = false;
        assert!(!plugin_consent_still_valid(&base, &[disabled]));
    }
}
