//! Shared host commands, clipboard/share actions, transfer launchers, and translation
//! helpers invoked by Main Window sub-pages.

use super::*;

/// Writes `text` to `display`'s clipboard with CrossPaste's local-only MIME marker so
/// CrossPaste's own pasteboard listener ignores the self-write.
pub(crate) fn copy_text_local_only_to_display(display: &gdk::Display, text: &str) -> bool {
    let text_bytes = glib::Bytes::from(text.as_bytes());
    let marker_bytes = glib::Bytes::from_static(CROSSPASTE_LOCAL_ONLY_MARKER);
    let text_provider = gdk::ContentProvider::for_bytes("text/plain;charset=utf-8", &text_bytes);
    let plain_provider = gdk::ContentProvider::for_bytes("text/plain", &text_bytes);
    let marker_provider =
        gdk::ContentProvider::for_bytes(CROSSPASTE_LOCAL_ONLY_MIME, &marker_bytes);
    let union = gdk::ContentProvider::new_union(&[text_provider, plain_provider, marker_provider]);
    display.clipboard().set_content(Some(&union)).is_ok()
}

impl MainWindowController {
    // ========================================================================
    // Shared Host Commands & Helpers for Sub-pages
    // ========================================================================

    pub fn translate(&self, key: &str) -> String {
        self.shell
            .translate(key, || self.stores.locale.borrow().translate(key))
    }

    pub fn translate_arg(&self, key: &str, name: &str, value: &str) -> String {
        let arg = [TextArg::new(name, value)];
        self.translate_args(key, &arg)
    }

    pub fn translate_args(&self, key: &str, args: &[TextArg]) -> String {
        self.shell.translate_args(key, args, || {
            self.stores.locale.borrow().translate_args(key, args)
        })
    }

    pub fn supported_locales(&self) -> Vec<LocaleInfo> {
        self.shell.supported_locales()
    }

    pub fn is_host_running(&self) -> bool {
        self.shell.is_host_running()
    }

    pub fn app_version(&self) -> Option<String> {
        self.shell.app_version()
    }

    pub fn load_changelog_entries(&self) -> Vec<ChangelogEntry> {
        let locale = self.stores.locale.borrow().locale_code().to_owned();
        self.shell.load_changelog_entries(&locale)
    }

    pub fn plugins_directory(&self) -> Option<String> {
        self.shell.plugins_directory()
    }

    pub fn shortcut_key_catalog(&self) -> Vec<ShortcutKeyViewModel> {
        self.shell.shortcut_key_catalog()
    }

    pub fn resolve_source_icon_path(&self, source: &str) -> Option<String> {
        self.shell.resolve_source_icon_path(source)
    }

    pub fn list_running_app_names(&self) -> Vec<String> {
        self.shell.list_running_app_names()
    }

    pub fn resolve_linux_desktop_source(&self, path: &std::path::Path) -> Option<String> {
        self.shell.resolve_linux_desktop_source(path)
    }

    pub fn translate_or_raw(&self, key_or_raw: &str) -> String {
        let translated = self.translate(key_or_raw);
        if translated == format!("[{key_or_raw}]") {
            key_or_raw.to_owned()
        } else {
            translated
        }
    }

    pub fn check_storage_migration_path(
        &self,
        target_path: String,
    ) -> Result<Option<String>, UiError> {
        self.shell.check_storage_migration_path(target_path)
    }

    pub fn validate_large_file_destination(&self, dir: String) -> Result<Option<String>, UiError> {
        self.shell.validate_large_file_destination(dir)
    }

    pub fn set_locale(&self, locale: String) {
        if !self.shell.is_host_running() {
            return;
        }
        let shell = self.shell.clone();
        let events = self.events.clone();
        std::thread::spawn(move || {
            if let Err(err) = shell.set_locale(&locale) {
                events.post(MainEvent::ActionError(format!(
                    "Failed to switch language: {err}"
                )));
            }
        });
    }

    pub fn update_settings_patch(&self, patch: SettingsPatch) {
        if !self.shell.is_host_running() {
            return;
        }
        let shell = self.shell.clone();
        let events = self.events.clone();
        let err_title = self.translate("failed_to_save_config");
        std::thread::spawn(move || {
            if let Err(err) = shell.update_settings(patch) {
                events.post(MainEvent::Toast {
                    title: err_title,
                    message: Some(err.to_string()),
                    kind: NotificationMessageType::Error,
                    duration_ms: 4_000,
                });
            }
        });
    }

    pub fn spawn_update_mcp_settings(self: &Rc<Self>, patch: SettingsPatch) {
        {
            let mut store = self.stores.settings.borrow_mut();
            if store.is_mcp_updating() {
                if let Some(enabled) = patch.enable_mcp_server {
                    store.set_pending_mcp_toggle(Some(enabled));
                }
                return;
            }
            store.set_mcp_updating(true);
            store.set_in_flight_mcp_toggle(patch.enable_mcp_server);
        }
        // Update MCP controls in place without rebuilding the page so pointer release on a
        // sibling button (switch or Copy) after port Entry focus-leave is never swallowed.
        if let Some(settings) = self.stores.settings.borrow().snapshot().cloned() {
            let _ = self.sync_mcp_page_in_place(&settings, false);
        }
        if !self.shell.is_host_running() {
            {
                let mut store = self.stores.settings.borrow_mut();
                store.set_mcp_updating(false);
                store.set_in_flight_mcp_toggle(None);
            }
            if let Some(settings) = self.stores.settings.borrow().snapshot().cloned() {
                let _ = self.sync_mcp_page_in_place(&settings, false);
            }
            return;
        }
        let shell = self.shell.clone();
        let events = self.events.clone();
        std::thread::spawn(move || {
            let res = shell
                .update_settings(patch)
                .map(Box::new)
                .map_err(|e| e.to_string());
            events.post(MainEvent::McpSettingsUpdateFinished(res));
        });
    }

    pub fn request_toggle_mcp_server(self: &Rc<Self>, enabled: bool) {
        if self.stores.settings.borrow().is_mcp_updating() {
            self.stores
                .settings
                .borrow_mut()
                .set_pending_mcp_toggle(Some(enabled));
            if let Some(settings) = self.stores.settings.borrow().snapshot().cloned() {
                let _ = self.sync_mcp_page_in_place(&settings, false);
            }
            return;
        }
        self.spawn_update_mcp_settings(SettingsPatch {
            enable_mcp_server: Some(enabled),
            ..Default::default()
        });
    }

    pub fn request_copy_mcp_config(&self) {
        if self.stores.settings.borrow().is_mcp_updating() {
            self.stores.settings.borrow_mut().set_pending_mcp_copy(true);
            return;
        }
        let port = self
            .stores
            .settings
            .borrow()
            .snapshot()
            .map(|s| McpExtensionConfig::resolve_port(s.mcp_server_port))
            .unwrap_or(McpExtensionConfig::DEFAULT_PORT);
        let cmd = McpExtensionConfig::claude_command(port);
        let copied_title = self.translate("mcp_config_copied");
        self.copy_text_to_clipboard_with_toast(&cmd, &copied_title);
    }

    /// Returns the effective OCR language string (latest queued/in-flight edit if any, else persisted).
    pub fn effective_ocr_language(&self) -> String {
        let store = self.stores.settings.borrow();
        let persisted = store
            .snapshot()
            .map(|s| s.ocr_language.as_str())
            .unwrap_or_default();
        store
            .ocr_save_queue()
            .effective_language(persisted)
            .to_owned()
    }

    /// Applies an OCR language list mutation sequentially onto the latest draft and serializes
    /// background persistence so rapid consecutive edits never overwrite each other.
    pub fn mutate_ocr_languages(self: &Rc<Self>, transform: impl FnOnce(&[String]) -> Vec<String>) {
        let (persisted, current_effective) = {
            let store = self.stores.settings.borrow();
            let persisted = store
                .snapshot()
                .map(|s| s.ocr_language.clone())
                .unwrap_or_default();
            let current_effective = store
                .ocr_save_queue()
                .effective_language(&persisted)
                .to_owned();
            (persisted, current_effective)
        };
        let current_langs = crate::platform::ocr::split_ocr_languages(&current_effective);
        let next_langs = transform(&current_langs);
        let next_str = crate::platform::ocr::join_ocr_languages(&next_langs);
        if next_str == current_effective {
            return;
        }
        let to_dispatch = self
            .stores
            .settings
            .borrow_mut()
            .ocr_save_queue_mut()
            .enqueue(next_str, &persisted);
        if self.router.borrow().current_route() == MainWindowRoute::OcrSettings {
            self.render_content();
        }
        if let Some(val) = to_dispatch {
            self.dispatch_ocr_language_save(val);
        }
    }

    pub(super) fn dispatch_ocr_language_save(&self, ocr_language: String) {
        if !self.shell.is_host_running() {
            self.stores
                .settings
                .borrow_mut()
                .ocr_save_queue_mut()
                .finish(false);
            return;
        }
        let shell = self.shell.clone();
        let events = self.events.clone();
        std::thread::spawn(move || {
            let res = shell
                .update_settings(SettingsPatch {
                    ocr_language: Some(ocr_language),
                    ..Default::default()
                })
                .map(Box::new)
                .map_err(|e| e.to_string());
            events.post(MainEvent::OcrLanguageSaveFinished(res));
        });
    }

    pub fn copy_text_to_clipboard(&self, text: &str) {
        self.copy_text_to_clipboard_with_toast(text, &self.translate("copy_successful"));
    }

    pub fn copy_text_to_clipboard_with_toast(&self, text: &str, success_title: &str) {
        if let Some(display) = gdk::Display::default() {
            display.clipboard().set_text(text);
            self.show_toast(success_title, None, NotificationMessageType::Success, 2_500);
        } else {
            self.show_toast(
                &self.translate("copy_failed"),
                None,
                NotificationMessageType::Error,
                3_000,
            );
        }
    }

    /// Writes `text` to the system clipboard with CrossPaste's local-only MIME marker so
    /// CrossPaste's own pasteboard listener ignores the self-write (1:1 macOS `com.crosspaste`
    /// and Windows `"CrossPaste"` local-only writes).
    pub fn copy_text_local_only(&self, text: &str) -> bool {
        let Some(display) = gdk::Display::default() else {
            return false;
        };
        copy_text_local_only_to_display(&display, text)
    }

    /// Executes the Kotlin/macOS/Windows-parity Share action for `platform`:
    /// - For `Facebook` / `LinkedIn` / `Mail` / `Clipboard`: copies `share_text` locally (no
    ///   self-capture), emits `copy_successful` toast, and opens the target URL after 2s (unless
    ///   cancelled by route exit, window hide, or another click).
    /// - For `X` / `Weibo` / `Reddit` / `Telegram`: opens the target URL immediately.
    pub fn trigger_share_platform(
        self: &Rc<Self>,
        platform: SharePlatform,
        title: String,
        content: String,
        download_url: String,
    ) {
        self.cancel_pending_share_action();
        let payload = crosspaste_ui_core::SharePayload::new(title, content, download_url);
        let mut did_copy = false;
        if platform.copies_before_opening() {
            did_copy = self.copy_text_local_only(&payload.share_text);
            if did_copy {
                self.show_toast(
                    &self.translate("copy_successful"),
                    None,
                    NotificationMessageType::Success,
                    2_500,
                );
            } else {
                self.show_toast(
                    &self.translate("copy_failed"),
                    None,
                    NotificationMessageType::Error,
                    3_000,
                );
            }
        }
        let Some(target_url) = platform.build_url(&payload) else {
            return;
        };
        if did_copy {
            let ctrl_weak = Rc::downgrade(self);
            let src = glib::timeout_add_local_once(
                Duration::from_millis(SHARE_COPY_BEFORE_OPEN_DELAY_MS),
                move || {
                    let Some(ctrl) = ctrl_weak.upgrade() else {
                        return;
                    };
                    ctrl.share_pending_source.borrow_mut().take();
                    ctrl.spawn_open_share_target(platform, target_url);
                },
            );
            *self.share_pending_source.borrow_mut() = Some(src);
        } else {
            self.spawn_open_share_target(platform, target_url);
        }
    }

    pub(super) fn spawn_open_share_target(&self, platform: SharePlatform, target_url: String) {
        self.spawn_open_share_target_with(
            platform,
            target_url,
            crate::platform::portal_settings::open_external_url,
        );
    }

    pub(super) fn spawn_open_share_target_with<F>(
        &self,
        platform: SharePlatform,
        target_url: String,
        opener: F,
    ) where
        F: FnOnce(&str) -> Result<(), String> + Send + 'static,
    {
        let events = self.events.clone();
        std::thread::spawn(move || {
            if opener(&target_url).is_err() {
                events.post(MainEvent::ShareOpenFailed {
                    platform,
                    target_url,
                });
            }
        });
    }

    pub(super) fn mark_changelog_seen(&self) {
        let Some(settings) = self.stores.settings.borrow().snapshot().cloned() else {
            return;
        };
        if settings.show_changelog_badge {
            self.update_settings_patch(SettingsPatch {
                last_seen_changelog_version: Some(settings.app_version),
                ..Default::default()
            });
        }
    }

    pub fn spawn_load_storage_stats(&self) {
        self.spawn_load_storage_stats_inner(false);
    }

    pub(super) fn spawn_load_storage_stats_periodic(&self) {
        self.spawn_load_storage_stats_inner(true);
    }

    pub(super) fn spawn_load_storage_stats_inner(&self, is_periodic: bool) {
        if !self.shell.is_host_running() {
            return;
        }
        let (tagged_only, token) = {
            let mut store = self.stores.storage.borrow_mut();
            let tagged_only = store.storage_stats_tagged_only();
            let Some(token) = store.begin_stats_request(is_periodic) else {
                return;
            };
            (tagged_only, token)
        };
        let shell = self.shell.clone();
        let events = self.events.clone();
        std::thread::spawn(move || {
            events.post(MainEvent::StorageStats {
                token,
                result: Box::new(shell.get_storage_statistics(tagged_only)),
            });
        });
    }

    pub fn spawn_clear_untagged(&self) {
        if !self.shell.is_host_running() {
            return;
        }
        let shell = self.shell.clone();
        let events = self.events.clone();
        std::thread::spawn(move || {
            events.post(MainEvent::ClearUntaggedFinished(
                shell.clear_untagged_pastes(),
            ));
        });
    }

    pub fn spawn_migrate_storage(self: &Rc<Self>, target_path: String) {
        if self.stores.storage.borrow().is_migrating() || !self.shell.is_host_running() {
            return;
        }
        self.stores.storage.borrow_mut().set_migrating(true);
        self.render_sidebar();
        self.render_content();
        let shell = self.shell.clone();
        let events = self.events.clone();
        std::thread::spawn(move || {
            let result = shell.migrate_storage_and_shutdown(target_path);
            let host_stopped = result.is_err() && !shell.is_host_running();
            events.post(MainEvent::MigrateFinished {
                result,
                host_stopped,
            });
        });
    }

    pub fn toggle_export_kind(self: &Rc<Self>, kind: PasteKind) {
        let updated = {
            let mut storage = self.stores.storage.borrow_mut();
            let st = storage.export_state_mut();
            if !st.toggle_kind(kind) {
                return;
            }
            (
                st.selected_kinds.clone(),
                st.is_exporting,
                st.progress,
                st.can_export(),
            )
        };
        if self.router.borrow().current_route() == MainWindowRoute::ExportData {
            let (selected_kinds, running, progress, can_export) = updated;
            let chips_ok = self
                .active_export_chips
                .borrow()
                .as_ref()
                .is_some_and(|h| h.sync_selected(&selected_kinds));
            let bar_ok = self
                .active_transfer_bottom_bar
                .borrow()
                .as_ref()
                .filter(|h| h.mode() == transfer_pages::TransferBottomBarMode::Export)
                .is_some_and(|h| h.sync(self, running, progress, can_export));
            if !(chips_ok && bar_ok) {
                self.render_content();
            }
        }
    }

    pub fn set_export_tagged_only(self: &Rc<Self>, enabled: bool) {
        let _ = self
            .stores
            .storage
            .borrow_mut()
            .export_state_mut()
            .set_tagged_only(enabled);
    }

    pub fn set_export_size_filter_enabled(self: &Rc<Self>, enabled: bool) {
        if self
            .stores
            .storage
            .borrow_mut()
            .export_state_mut()
            .set_size_filter_enabled(enabled)
            && self.router.borrow().current_route() == MainWindowRoute::ExportData
        {
            self.render_content();
        }
    }

    pub fn set_export_max_file_size_mib(&self, value: i64) {
        let _ = self
            .stores
            .storage
            .borrow_mut()
            .export_state_mut()
            .set_max_file_size_mib(value);
    }

    pub fn start_configured_export(self: &Rc<Self>, export_dir: String) {
        let Some(request) = self
            .stores
            .storage
            .borrow()
            .export_state()
            .build_request(export_dir)
        else {
            return;
        };
        self.spawn_export_pastes(request);
    }

    pub fn spawn_export_pastes(self: &Rc<Self>, request: ExportRequest) {
        if !self.shell.is_host_running() {
            return;
        }
        let listener = {
            let mut store = self.stores.storage.borrow_mut();
            store.export_state_mut().begin_export();
            store.begin_export_progress_listener(|| {
                glib::idle_add_once(drain_storage_progress_on_main_thread);
            })
        };
        if self.router.borrow().current_route() == MainWindowRoute::ExportData {
            self.render_content();
        }

        let shell = self.shell.clone();
        let events = self.events.clone();
        std::thread::spawn(move || {
            let res = shell.export_pastes(request, Some(listener));
            events.post(MainEvent::ExportFinished(res));
        });
    }

    pub fn select_import_file(self: &Rc<Self>, path: PathBuf) {
        if self
            .stores
            .storage
            .borrow_mut()
            .import_state_mut()
            .select_file(path)
            && self.router.borrow().current_route() == MainWindowRoute::ImportData
        {
            self.render_content();
        }
    }

    pub fn clear_selected_import_file(self: &Rc<Self>) {
        if self
            .stores
            .storage
            .borrow_mut()
            .import_state_mut()
            .clear_selected_file()
            && self.router.borrow().current_route() == MainWindowRoute::ImportData
        {
            self.render_content();
        }
    }

    pub fn dismiss_import_outcome(self: &Rc<Self>) {
        if self
            .stores
            .storage
            .borrow_mut()
            .import_state_mut()
            .dismiss_outcome()
            && self.router.borrow().current_route() == MainWindowRoute::ImportData
        {
            self.render_content();
        }
    }

    pub fn start_selected_import(self: &Rc<Self>) {
        if !self.shell.is_host_running() {
            return;
        }
        let (archive_path, file_name, listener) = {
            let mut store = self.stores.storage.borrow_mut();
            let Some((archive_path, file_name)) = store.import_state_mut().begin_import() else {
                return;
            };
            let listener = store.begin_import_progress_listener(|| {
                glib::idle_add_once(drain_storage_progress_on_main_thread);
            });
            (archive_path, file_name, listener)
        };
        if self.router.borrow().current_route() == MainWindowRoute::ImportData {
            self.render_content();
        }

        let shell = self.shell.clone();
        let events = self.events.clone();
        std::thread::spawn(move || {
            let result = shell.import_pastes(archive_path, Some(listener));
            events.post(MainEvent::ImportFinished { file_name, result });
        });
    }

    pub(super) fn spawn_consume_dropped_files(&self, file_paths: Vec<PathBuf>) {
        if !self.shell.is_host_running() {
            return;
        }
        let shell = self.shell.clone();
        let events = self.events.clone();
        let ok_title = self.translate("copy_successful");
        std::thread::spawn(move || {
            let payload = DroppedPastePayload {
                file_paths,
                ..Default::default()
            };
            match shell.consume_dropped_content(payload) {
                Ok(Some(_)) => events.post(MainEvent::Toast {
                    title: ok_title,
                    message: None,
                    kind: NotificationMessageType::Success,
                    duration_ms: 2_500,
                }),
                Ok(None) => {}
                Err(err) => events.post(MainEvent::ActionError(err.to_string())),
            }
        });
    }

    pub fn spawn_load_distinct_sources(&self) {
        if !self.shell.is_host_running() {
            return;
        }
        let shell = self.shell.clone();
        let events = self.events.clone();
        std::thread::spawn(move || {
            if let Ok(sources) = shell.distinct_paste_sources() {
                events.post(MainEvent::SourcesLoaded(sources));
            }
        });
    }

    pub fn spawn_inspect_cli_tool(&self) {
        let events = self.events.clone();
        std::thread::spawn(move || {
            events.post(MainEvent::CliStatus(inspect_cli_tool(true)));
        });
    }

    pub fn spawn_probe_ocr(&self) {
        let events = self.events.clone();
        std::thread::spawn(move || {
            events.post(MainEvent::OcrEnv(crate::platform::ocr::probe_linux_ocr()));
        });
    }

    pub fn spawn_install_cli_tool(self: &Rc<Self>) {
        if self.cli_installing.replace(true) {
            return;
        }
        self.render_content();
        let events = self.events.clone();
        std::thread::spawn(move || {
            events.post(MainEvent::CliInstallFinished(install_cli_tool()));
        });
    }

    pub fn spawn_reload_plugins(self: &Rc<Self>) {
        self.spawn_reload_plugins_with_catalog(false);
    }

    pub fn spawn_reload_plugins_with_catalog(self: &Rc<Self>, force_catalog: bool) {
        {
            let mut store = self.stores.plugins.borrow_mut();
            if store.is_reloading() {
                return;
            }
            store.set_reloading(true);
        }
        if self.router.borrow().current_route() == MainWindowRoute::Plugins {
            self.render_content();
        }
        if !self.shell.is_host_running() {
            self.stores.plugins.borrow_mut().set_reloading(false);
            if self.router.borrow().current_route() == MainWindowRoute::Plugins {
                self.render_content();
            }
            return;
        }
        let shell = self.shell.clone();
        let events = self.events.clone();
        std::thread::spawn(move || {
            let res = shell.reload_plugins();
            events.post(MainEvent::PluginsReloadFinished(res));
        });
        self.spawn_refresh_official_plugins(force_catalog);
    }

    pub fn spawn_refresh_official_plugins(&self, force: bool) {
        if !self.shell.is_host_running() {
            return;
        }
        let shell = self.shell.clone();
        let events = self.events.clone();
        std::thread::spawn(move || {
            if let Ok(snapshot) = shell.refresh_official_plugins(force) {
                events.post(MainEvent::OfficialPluginsUpdated(snapshot));
            }
        });
    }

    pub fn spawn_install_or_update_official_plugin(&self, plugin_id: String) {
        if !self.shell.is_host_running() {
            return;
        }
        let shell = self.shell.clone();
        let events = self.events.clone();
        std::thread::spawn(move || {
            let result = shell.install_or_update_official_plugin(plugin_id);
            events.post(MainEvent::OfficialPluginInstallFinished(Box::new(result)));
        });
    }

    pub fn spawn_cancel_official_plugin_install(&self, plugin_id: String) {
        if !self.shell.is_host_running() {
            return;
        }
        let shell = self.shell.clone();
        std::thread::spawn(move || {
            if let Err(err) = shell.cancel_official_plugin_install(plugin_id) {
                tracing::warn!(%err, "Failed to cancel official plugin installation");
            }
        });
    }

    pub fn spawn_uninstall_official_plugin(
        &self,
        plugin_id: String,
        expected_directory: Option<String>,
    ) {
        if !self.shell.is_host_running() {
            return;
        }
        let shell = self.shell.clone();
        std::thread::spawn(move || {
            if let Err(err) = shell.uninstall_official_plugin(plugin_id, expected_directory) {
                tracing::warn!(%err, "Failed to uninstall official plugin");
            }
        });
    }

    pub fn activate_or_install_crossmouse(self: &Rc<Self>) {
        let official = self
            .stores
            .plugins
            .borrow()
            .crossmouse_official_plugin()
            .cloned();
        if let Some(item) = official {
            self.perform_official_plugin_primary_action(&item);
            return;
        }
        let bundled = self.stores.plugins.borrow().snapshot().and_then(|snap| {
            snap.plugins
                .iter()
                .find(|p| {
                    p.id.as_deref() == Some(crosspaste_ui_core::CROSSMOUSE_PLUGIN_ID)
                        && !p.enabled
                        && p.toggleable
                })
                .cloned()
        });
        if let Some(plugin) = bundled {
            self.open_app_modal(ActiveAppModal::EnablePlugin(plugin));
            return;
        }
        self.spawn_install_or_update_official_plugin(
            crosspaste_ui_core::CROSSMOUSE_PLUGIN_ID.to_owned(),
        );
    }

    pub fn perform_official_plugin_primary_action(self: &Rc<Self>, item: &OfficialPluginViewModel) {
        use crosspaste_ui_core::OfficialPluginAction;
        match item.action {
            OfficialPluginAction::Install
            | OfficialPluginAction::Update
            | OfficialPluginAction::Retry => {
                self.spawn_install_or_update_official_plugin(item.plugin_id.clone());
            }
            OfficialPluginAction::Enable => {
                let candidate = self
                    .stores
                    .plugins
                    .borrow()
                    .snapshot()
                    .and_then(|snap| {
                        snap.plugins.iter().find(|p| {
                            if let Some(dir) = item.installed_directory.as_deref()
                                && p.directory_path == dir
                            {
                                return true;
                            }
                            p.id.as_deref() == Some(item.plugin_id.as_str())
                        })
                    })
                    .cloned();
                if let Some(plugin) = candidate
                    && plugin.toggleable
                {
                    self.open_app_modal(ActiveAppModal::EnablePlugin(plugin));
                }
            }
            OfficialPluginAction::OpenSettings => {
                if let Some(dir) = item.installed_directory.clone() {
                    self.spawn_open_service_plugin_settings(dir);
                }
            }
            OfficialPluginAction::Restart => {
                if let Some(dir) = item.installed_directory.clone() {
                    self.spawn_restart_service_plugin(dir);
                }
            }
            OfficialPluginAction::Installed
            | OfficialPluginAction::Busy
            | OfficialPluginAction::Starting
            | OfficialPluginAction::Incompatible => {}
        }
    }

    pub fn spawn_set_plugin_enabled(
        &self,
        directory_path: String,
        enabled: bool,
        approval: Option<PluginEnableApproval>,
    ) {
        if !self.shell.is_host_running() {
            return;
        }
        let shell = self.shell.clone();
        let events = self.events.clone();
        std::thread::spawn(move || {
            if let Err(err) = shell.set_plugin_enabled(directory_path, enabled, approval) {
                events.post(MainEvent::ActionError(err.to_string()));
            }
        });
    }

    pub fn spawn_open_service_plugin_settings(&self, directory_path: String) {
        if !self.shell.is_host_running() {
            return;
        }
        let shell = self.shell.clone();
        std::thread::spawn(move || {
            if let Err(err) = shell.open_service_plugin_settings(directory_path) {
                tracing::warn!(%err, "Failed to open service plugin settings");
            }
        });
    }

    pub fn spawn_restart_service_plugin(&self, directory_path: String) {
        if !self.shell.is_host_running() {
            return;
        }
        let shell = self.shell.clone();
        std::thread::spawn(move || {
            if let Err(err) = shell.restart_service_plugin(directory_path) {
                tracing::warn!(%err, "Failed to restart service plugin");
            }
        });
    }

    pub fn spawn_mark_crossmouse_plugins_page_viewed(&self) {
        if !self.shell.is_host_running() {
            return;
        }
        let shell = self.shell.clone();
        let events = self.events.clone();
        std::thread::spawn(move || {
            if let Ok(snapshot) = shell.mark_crossmouse_plugins_page_viewed() {
                events.post(MainEvent::CrossMousePromoUpdated(snapshot));
            }
        });
    }

    pub fn spawn_dismiss_crossmouse_notice(&self) {
        if !self.shell.is_host_running() {
            return;
        }
        let shell = self.shell.clone();
        let events = self.events.clone();
        std::thread::spawn(move || {
            if let Ok(snapshot) = shell.dismiss_crossmouse_notice() {
                events.post(MainEvent::CrossMousePromoUpdated(snapshot));
            }
        });
    }

    pub fn spawn_complete_crossmouse_notice_action(&self) {
        if !self.shell.is_host_running() {
            return;
        }
        let shell = self.shell.clone();
        let events = self.events.clone();
        std::thread::spawn(move || {
            if let Ok(snapshot) = shell.complete_crossmouse_notice_action() {
                events.post(MainEvent::CrossMousePromoUpdated(snapshot));
            }
        });
    }

    pub fn spawn_dismiss_crossmouse_owned_prompt(&self) {
        if !self.shell.is_host_running() {
            return;
        }
        let shell = self.shell.clone();
        let events = self.events.clone();
        std::thread::spawn(move || {
            if let Ok(snapshot) = shell.dismiss_crossmouse_owned_prompt() {
                events.post(MainEvent::CrossMousePromoUpdated(snapshot));
            }
        });
    }

    pub fn spawn_refresh_all_devices(&self) {
        if !self.shell.is_host_running() {
            return;
        }
        let shell = self.shell.clone();
        std::thread::spawn(move || {
            let _ = shell.refresh_all_devices();
        });
    }

    pub fn spawn_refresh_nearby_devices(&self) {
        if !self.shell.is_host_running() {
            return;
        }
        let shell = self.shell.clone();
        std::thread::spawn(move || {
            let _ = shell.refresh_nearby_devices();
        });
    }

    pub fn spawn_pair_nearby_device(&self, app_instance_id: String) {
        if !self.shell.is_host_running() {
            return;
        }
        let shell = self.shell.clone();
        std::thread::spawn(move || {
            let _ = shell.pair_nearby_device(&app_instance_id);
        });
    }

    pub fn spawn_block_nearby_device(&self, app_instance_id: String) {
        if !self.shell.is_host_running() {
            return;
        }
        let shell = self.shell.clone();
        std::thread::spawn(move || {
            let _ = shell.block_nearby_device(&app_instance_id);
        });
    }

    pub fn spawn_unblock_device(&self, app_instance_id: String) {
        if !self.shell.is_host_running() {
            return;
        }
        let shell = self.shell.clone();
        std::thread::spawn(move || {
            let _ = shell.unblock_device(&app_instance_id);
        });
    }

    pub fn spawn_remove_device(&self, app_instance_id: String) {
        if !self.shell.is_host_running() {
            return;
        }
        let shell = self.shell.clone();
        std::thread::spawn(move || {
            let _ = shell.remove_device(&app_instance_id);
        });
    }

    pub fn spawn_to_verify_device(&self, app_instance_id: String) {
        if !self.shell.is_host_running() {
            return;
        }
        let shell = self.shell.clone();
        std::thread::spawn(move || {
            let _ = shell.to_verify_device(&app_instance_id);
        });
    }

    pub fn spawn_update_device_allow_send(&self, app_instance_id: String, allow_send: bool) {
        if !self.shell.is_host_running() {
            return;
        }
        let shell = self.shell.clone();
        std::thread::spawn(move || {
            let _ = shell.update_device_allow_send(&app_instance_id, allow_send);
        });
    }

    pub fn spawn_update_device_allow_receive(&self, app_instance_id: String, allow_receive: bool) {
        if !self.shell.is_host_running() {
            return;
        }
        let shell = self.shell.clone();
        std::thread::spawn(move || {
            let _ = shell.update_device_allow_receive(&app_instance_id, allow_receive);
        });
    }

    pub fn spawn_update_device_note_name(&self, app_instance_id: String, note_name: String) {
        if !self.shell.is_host_running() {
            return;
        }
        let shell = self.shell.clone();
        std::thread::spawn(move || {
            let _ = shell.update_device_note_name(&app_instance_id, &note_name);
        });
    }

    pub fn spawn_cancel_pairing_modal_session(
        &self,
        session_id: Option<(String, bool)>,
        peer_app_instance_id: String,
    ) {
        if !self.shell.is_host_running() {
            return;
        }
        let shell = self.shell.clone();
        std::thread::spawn(move || {
            if let Some((sid, is_terminal)) = session_id {
                if is_terminal {
                    let _ = shell.pairing_v3_dismiss(&sid);
                } else {
                    let _ = shell.pairing_v3_cancel(&sid);
                }
            }
            let _ = shell.ignore_verify_device(&peer_app_instance_id);
        });
    }

    pub fn spawn_pairing_v3_cancel(&self, session_id: String) {
        if !self.shell.is_host_running() {
            return;
        }
        let shell = self.shell.clone();
        std::thread::spawn(move || {
            let _ = shell.pairing_v3_cancel(&session_id);
        });
    }

    pub fn spawn_pairing_v3_dismiss_or_reject(&self, session_id: String, is_terminal: bool) {
        if !self.shell.is_host_running() {
            return;
        }
        let shell = self.shell.clone();
        std::thread::spawn(move || {
            if is_terminal {
                let _ = shell.pairing_v3_dismiss(&session_id);
            } else {
                let _ = shell.pairing_v3_reject(&session_id);
            }
        });
    }

    pub fn spawn_refresh_device(self: &Rc<Self>, app_instance_id: String) {
        if !self
            .stores
            .devices
            .borrow_mut()
            .start_manual_refresh(app_instance_id.clone())
        {
            return;
        }
        self.render_content();
        let started_at = std::time::Instant::now();
        if !self.shell.is_host_running() {
            self.finish_device_manual_refresh(&app_instance_id);
            return;
        }
        let shell = self.shell.clone();
        let events = self.events.clone();
        std::thread::spawn(move || {
            let _ = shell.refresh_device(&app_instance_id);
            events.post(MainEvent::DeviceRefreshFinished {
                app_instance_id,
                started_at,
            });
        });
    }

    pub(super) fn finish_device_manual_refresh(self: &Rc<Self>, app_instance_id: &str) {
        if self
            .stores
            .devices
            .borrow_mut()
            .finish_manual_refresh(app_instance_id)
            && matches!(
                self.router.borrow().current_route(),
                MainWindowRoute::Devices | MainWindowRoute::DeviceDetail
            )
        {
            self.render_content();
        }
    }

    pub fn spawn_add_device_manually(&self, ip: String, port: u16) {
        let dialog_seq = self.add_device_dialog_seq.get();
        self.in_flight_add_device_seq.set(Some(dialog_seq));
        if !self.shell.is_host_running() {
            self.events.post(MainEvent::AddDeviceFinished {
                dialog_seq,
                ip,
                port,
                result: Err(UiError::HostStopped),
            });
            return;
        }
        let shell = self.shell.clone();
        let events = self.events.clone();
        std::thread::spawn(move || {
            let result = shell.add_device_manually(&ip, port);
            events.post(MainEvent::AddDeviceFinished {
                dialog_seq,
                ip,
                port,
                result,
            });
        });
    }

    pub fn spawn_pairing_v3_start(&self, peer_app_instance_id: String) {
        if !self.shell.is_host_running() {
            self.events.post(MainEvent::PairingStartFinished {
                peer_app_instance_id,
                result: Err(UiError::HostStopped),
            });
            return;
        }
        let shell = self.shell.clone();
        let events = self.events.clone();
        std::thread::spawn(move || {
            let result = shell.pairing_v3_start(&peer_app_instance_id);
            events.post(MainEvent::PairingStartFinished {
                peer_app_instance_id,
                result,
            });
        });
    }

    pub fn spawn_pairing_v3_submit_pin(
        &self,
        peer_app_instance_id: String,
        session_id: String,
        pin: String,
    ) {
        if !self.shell.is_host_running() {
            self.events.post(MainEvent::PairingStepFinished {
                peer_app_instance_id,
                session_id,
                from_submit_pin: true,
                result: Err(UiError::HostStopped),
            });
            return;
        }
        let shell = self.shell.clone();
        let events = self.events.clone();
        std::thread::spawn(move || {
            let result = shell.pairing_v3_submit_pin(&session_id, &pin);
            events.post(MainEvent::PairingStepFinished {
                peer_app_instance_id,
                session_id,
                from_submit_pin: true,
                result,
            });
        });
    }

    pub fn spawn_pairing_v3_recover(&self, peer_app_instance_id: String, session_id: String) {
        if !self.shell.is_host_running() {
            self.events.post(MainEvent::PairingStepFinished {
                peer_app_instance_id,
                session_id,
                from_submit_pin: false,
                result: Err(UiError::HostStopped),
            });
            return;
        }
        let shell = self.shell.clone();
        let events = self.events.clone();
        std::thread::spawn(move || {
            let result = shell.pairing_v3_recover(&session_id);
            events.post(MainEvent::PairingStepFinished {
                peer_app_instance_id,
                session_id,
                from_submit_pin: false,
                result,
            });
        });
    }

    pub fn spawn_pairing_v3_restart(&self, peer_app_instance_id: String, session_id: String) {
        if !self.shell.is_host_running() {
            self.events.post(MainEvent::PairingStepFinished {
                peer_app_instance_id,
                session_id,
                from_submit_pin: false,
                result: Err(UiError::HostStopped),
            });
            return;
        }
        let shell = self.shell.clone();
        let events = self.events.clone();
        std::thread::spawn(move || {
            let result = shell.pairing_v3_restart(&session_id, &peer_app_instance_id);
            events.post(MainEvent::PairingStepFinished {
                peer_app_instance_id,
                session_id,
                from_submit_pin: false,
                result,
            });
        });
    }

    pub fn spawn_update_shortcut(
        &self,
        action: ShortcutAction,
        keys: Vec<ShortcutKeyViewModel>,
        modal_seq: u64,
    ) -> bool {
        if !self.shell.is_host_running() {
            return false;
        }
        let codes: Vec<i32> = keys.into_iter().map(|k| k.code).collect();
        let shell = self.shell.clone();
        let events = self.events.clone();
        std::thread::spawn(move || {
            let result = shell.update_shortcut(action, codes);
            events.post(MainEvent::ShortcutUpdated {
                action,
                modal_seq,
                result,
            });
        });
        true
    }

    pub fn spawn_load_saved_notifications(self: &Rc<Self>) {
        self.stores
            .notifications
            .borrow_mut()
            .set_load_failed(false);
        if !self.shell.is_host_running() {
            return;
        }
        let shell = self.shell.clone();
        let events = self.events.clone();
        std::thread::spawn(move || {
            let res = shell.load_saved_notifications();
            events.post(MainEvent::SavedNotificationsLoadResult(res));
        });
    }

    pub fn spawn_clear_saved_notifications(self: &Rc<Self>) {
        {
            let mut store = self.stores.notifications.borrow_mut();
            if store.is_clearing() {
                return;
            }
            store.set_clearing(true);
        }
        if self.router.borrow().current_route() == MainWindowRoute::NotificationCenter {
            self.render_content();
        }
        if !self.shell.is_host_running() {
            self.stores.notifications.borrow_mut().set_clearing(false);
            if self.router.borrow().current_route() == MainWindowRoute::NotificationCenter {
                self.render_content();
            }
            return;
        }
        let shell = self.shell.clone();
        let events = self.events.clone();
        std::thread::spawn(move || {
            let res = shell.clear_saved_notifications();
            events.post(MainEvent::SavedNotificationsClearResult(res));
        });
    }

    // ========================================================================
    // Cloud Account Sign-In & Management Commands
    // ========================================================================

    pub fn open_account_sign_in_modal(self: &Rc<Self>) {
        self.stop_account_resend_countdown_timer();
        self.stores.account.borrow_mut().open_sign_in_modal();
        self.open_app_modal(ActiveAppModal::AccountSignIn);
    }

    pub fn close_account_sign_in_modal(self: &Rc<Self>) {
        self.stop_account_resend_countdown_timer();
        let should_cancel = self.stores.account.borrow_mut().close_sign_in_modal();
        if should_cancel {
            self.account_cancel_pending_sign_in();
        }
        if matches!(
            self.active_app_modal.borrow().as_ref(),
            Some(ActiveAppModal::AccountSignIn)
        ) {
            self.close_app_modal();
        }
        // If removed_from_account notice is still pending, surface it once sign-in closes.
        let show_removed = {
            let store = self.stores.account.borrow();
            let snap = store.snapshot();
            !snap.signed_in && snap.removed_from_account
        };
        if show_removed && self.active_app_modal.borrow().is_none() {
            self.open_app_modal(ActiveAppModal::AccountRemovedNotice);
        }
    }

    pub fn account_back_to_email_input(self: &Rc<Self>) {
        self.stop_account_resend_countdown_timer();
        if self.stores.account.borrow_mut().back_to_email_input() {
            self.account_cancel_pending_sign_in();
        }
        if matches!(
            self.active_app_modal.borrow().as_ref(),
            Some(ActiveAppModal::AccountSignIn)
        ) {
            self.open_app_modal(ActiveAppModal::AccountSignIn);
        }
    }

    pub fn account_update_code_input(self: &Rc<Self>, raw: &str) {
        let maybe_verify = self.stores.account.borrow_mut().update_code_input(raw);
        self.sync_account_sign_in_modal();
        if let Some((generation, email, challenge_id, code)) = maybe_verify {
            self.spawn_account_verify_with_args(generation, email, challenge_id, code);
        }
    }

    pub fn sync_account_sign_in_modal(self: &Rc<Self>) {
        if !matches!(
            self.active_app_modal.borrow().as_ref(),
            Some(ActiveAppModal::AccountSignIn)
        ) {
            return;
        }
        let synced = self
            .active_account_sign_in_modal
            .borrow()
            .as_ref()
            .is_some_and(|handle| handle.sync(self));
        if !synced {
            self.open_app_modal(ActiveAppModal::AccountSignIn);
        }
    }

    pub fn ensure_account_resend_countdown_timer(self: &Rc<Self>) {
        self.stop_account_resend_countdown_timer();
        if self.stores.account.borrow().resend_remaining_seconds() == 0 {
            return;
        }
        let ctrl_weak = Rc::downgrade(self);
        let src = glib::timeout_add_local(Duration::from_millis(500), move || {
            let Some(ctrl) = ctrl_weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let keep_going = ctrl
                .stores
                .account
                .borrow_mut()
                .tick_resend_countdown(std::time::Instant::now());
            ctrl.sync_account_sign_in_modal();
            if keep_going {
                glib::ControlFlow::Continue
            } else {
                ctrl.account_resend_countdown_source.borrow_mut().take();
                glib::ControlFlow::Break
            }
        });
        *self.account_resend_countdown_source.borrow_mut() = Some(src);
    }

    pub fn stop_account_resend_countdown_timer(&self) {
        if let Some(src) = self.account_resend_countdown_source.borrow_mut().take() {
            src.remove();
        }
    }

    pub fn spawn_account_send_email_code(self: &Rc<Self>, is_resend: bool) {
        let invalid_msg = self.translate("account_email_invalid");
        let started = self
            .stores
            .account
            .borrow_mut()
            .begin_send_email_code(is_resend, &invalid_msg);
        self.sync_account_sign_in_modal();
        let Some((generation, target_email)) = started else {
            return;
        };
        if !self.shell.is_host_running() {
            let fallback = self.translate("account_email_send_failed");
            self.stores.account.borrow_mut().finish_send_email_code(
                generation,
                is_resend,
                target_email,
                Err(fallback.clone()),
                &fallback,
                std::time::Instant::now(),
            );
            self.sync_account_sign_in_modal();
            return;
        }
        let flow_gen = self.stores.account.borrow().flow_generation_token();
        let shell = self.shell.clone();
        let events = self.events.clone();
        std::thread::spawn(move || {
            if flow_gen.load(std::sync::atomic::Ordering::Acquire) != generation {
                return;
            }
            let result = shell.account_start_email_code(&target_email);
            events.post(MainEvent::AccountSendCodeFinished {
                generation,
                is_resend,
                target_email,
                result,
            });
        });
    }

    pub fn spawn_account_verify_email_code(self: &Rc<Self>) {
        let started = self.stores.account.borrow_mut().begin_verify_email_code();
        self.sync_account_sign_in_modal();
        if let Some((generation, email, challenge_id, code)) = started {
            self.spawn_account_verify_with_args(generation, email, challenge_id, code);
        }
    }

    fn spawn_account_verify_with_args(
        self: &Rc<Self>,
        generation: u64,
        email: String,
        challenge_id: String,
        code: String,
    ) {
        // Reserve the Rust sign-in attempt ID synchronously on the UI thread before spawning so
        // any subsequent `account_cancel_pending_sign_in()` invalidates this attempt even if the
        // worker thread has not entered Rust yet.
        let Ok(attempt) = self.shell.account_begin_sign_in_attempt() else {
            let fallback = self.translate("account_sign_in_failed");
            self.stores.account.borrow_mut().finish_verify_email_code(
                generation,
                Err(fallback.clone()),
                &fallback,
            );
            self.sync_account_sign_in_modal();
            return;
        };
        let flow_gen = self.stores.account.borrow().flow_generation_token();
        let shell = self.shell.clone();
        let events = self.events.clone();
        std::thread::spawn(move || {
            if flow_gen.load(std::sync::atomic::Ordering::Acquire) != generation {
                return;
            }
            let result = shell.account_verify_email_code(&email, &challenge_id, &code, attempt);
            events.post(MainEvent::AccountVerifyCodeFinished { generation, result });
        });
    }

    pub fn account_cancel_pending_sign_in(&self) {
        if !self.shell.is_host_running() {
            return;
        }
        // Non-blocking atomic bump in `CloudSession`; invoke synchronously on the UI thread
        // before any subsequent verify worker is spawned so a late cancel cannot drop a newer
        // sign-in attempt.
        let _ = self.shell.account_cancel_pending_sign_in();
    }

    pub fn account_refresh_page(&self) {
        self.stores.account.borrow_mut().clear_remove_device_error();
        if !self.shell.is_host_running() {
            return;
        }
        // Non-blocking (in-memory state + tokio::spawn); run synchronously to preserve UI order.
        let _ = self.shell.account_refresh_page();
    }

    pub fn account_reset_and_refresh_page(&self) {
        self.stores.account.borrow_mut().clear_page_errors();
        if !self.shell.is_host_running() {
            return;
        }
        let _ = self.shell.account_reset_page_state();
        let _ = self.shell.account_refresh_page();
    }

    pub fn account_reset_page_state(&self) {
        self.stores.account.borrow_mut().clear_page_errors();
        if !self.shell.is_host_running() {
            return;
        }
        let _ = self.shell.account_reset_page_state();
    }

    pub fn spawn_account_remove_device(self: &Rc<Self>, device_id: String) {
        if !self
            .stores
            .account
            .borrow_mut()
            .begin_remove_device(device_id.clone())
        {
            return;
        }
        if self.router.borrow().current_route() == MainWindowRoute::Account {
            self.render_content();
        }
        if !self.shell.is_host_running() {
            let fallback = self.translate("account_device_remove_failed");
            self.stores
                .account
                .borrow_mut()
                .finish_remove_device(Err(fallback.clone()), &fallback);
            if self.router.borrow().current_route() == MainWindowRoute::Account {
                self.render_content();
            }
            return;
        }
        let shell = self.shell.clone();
        let events = self.events.clone();
        std::thread::spawn(move || {
            let result = shell.account_remove_device(&device_id);
            events.post(MainEvent::AccountRemoveDeviceFinished(result));
        });
    }

    pub fn account_sign_out(&self) {
        if self.stores.account.borrow().is_deleting_account() {
            return;
        }
        self.stores.account.borrow_mut().clear_page_errors();
        if !self.shell.is_host_running() {
            return;
        }
        let _ = self.shell.account_sign_out();
    }

    pub fn spawn_account_delete(self: &Rc<Self>) {
        if !self.stores.account.borrow_mut().begin_delete_account() {
            return;
        }
        if self.router.borrow().current_route() == MainWindowRoute::Account {
            self.render_content();
        }
        if !self.shell.is_host_running() {
            let fallback = self.translate("account_delete_failed");
            self.stores
                .account
                .borrow_mut()
                .finish_delete_account(Err(fallback.clone()), &fallback);
            if self.router.borrow().current_route() == MainWindowRoute::Account {
                self.render_content();
            }
            return;
        }
        let shell = self.shell.clone();
        let events = self.events.clone();
        std::thread::spawn(move || {
            let result = shell.account_delete();
            events.post(MainEvent::AccountDeleteFinished(result));
        });
    }

    pub fn dismiss_account_removed_notice(self: &Rc<Self>) {
        if matches!(
            self.active_app_modal.borrow().as_ref(),
            Some(ActiveAppModal::AccountRemovedNotice)
        ) {
            self.close_app_modal();
        }
        if !self.shell.is_host_running() {
            return;
        }
        let _ = self.shell.account_dismiss_removed_notice();
    }

    pub fn account_check_session_if_due(&self) {
        if !self.shell.is_host_running() {
            return;
        }
        let _ = self.shell.account_check_session_if_due();
    }

    pub fn pairing_error_text(&self, err: PairingV3UiError) -> String {
        let key = match err {
            PairingV3UiError::PinExpired => "pairing_v3_pin_expired",
            PairingV3UiError::IncorrectPin => "pairing_v3_incorrect_pin",
            PairingV3UiError::NetworkFailure => "pairing_v3_network_failure",
            PairingV3UiError::NotAccepting => "pairing_v3_not_accepting",
            PairingV3UiError::Rejected => "pairing_v3_rejected",
            PairingV3UiError::Cancelled => "pairing_v3_cancelled",
            PairingV3UiError::SessionExpired => "pairing_v3_session_expired",
            PairingV3UiError::RateLimited => "pairing_v3_rate_limited",
            PairingV3UiError::CapacityExceeded => "pairing_v3_capacity_exceeded",
            PairingV3UiError::Unsupported => "pairing_v3_unsupported",
            PairingV3UiError::IdentityInvalid => "pairing_v3_identity_invalid",
            PairingV3UiError::Failed => "pairing_v3_failed",
        };
        self.translate(key)
    }

    pub fn pairing_state_text(&self, state: PairingSessionState) -> String {
        let key = match state {
            PairingSessionState::IntentReceived | PairingSessionState::PinAvailable => {
                "pairing_v3_waiting"
            }
            PairingSessionState::PakeNegotiating => "pairing_v3_negotiating",
            PairingSessionState::PeerConfirmed | PairingSessionState::Committing => {
                "pairing_v3_confirming"
            }
            PairingSessionState::Trusted => "pairing_v3_trusted",
            PairingSessionState::Rejected => "pairing_v3_rejected",
            PairingSessionState::Cancelled => "pairing_v3_cancelled",
            PairingSessionState::Expired => "pairing_v3_session_expired",
            PairingSessionState::Failed => "pairing_v3_failed",
        };
        self.translate(key)
    }
}
