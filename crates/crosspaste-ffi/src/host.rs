use std::sync::Arc;

use crosspaste_ui_core as ui;

use crate::*;

#[derive(uniffi::Object)]
pub struct AppHost {
    inner: ui::AppHost,
}

#[uniffi::export]
impl AppHost {
    #[uniffi::constructor]
    pub fn start() -> Result<Arc<Self>, CrossPasteError> {
        let inner = ui::AppHost::start()?;
        Ok(Arc::new(Self { inner }))
    }

    pub fn sync_status(&self) -> SyncStatus {
        self.inner.sync_status().into()
    }

    pub fn app_instance_id(&self) -> String {
        self.inner.app_instance_id().to_owned()
    }

    pub fn app_version(&self) -> String {
        self.inner.app_version().to_owned()
    }

    pub fn is_first_launch(&self) -> bool {
        self.inner.is_first_launch()
    }

    pub fn current_settings(&self) -> Result<SettingsSnapshot, CrossPasteError> {
        Ok(self.inner.current_settings()?.into())
    }

    pub fn refresh_launch_at_login(&self) -> Result<SettingsSnapshot, CrossPasteError> {
        Ok(self.inner.refresh_launch_at_login()?.into())
    }

    pub fn update_settings(
        &self,
        patch: SettingsPatch,
    ) -> Result<SettingsSnapshot, CrossPasteError> {
        Ok(self.inner.update_settings(patch.into())?.into())
    }

    pub fn subscribe_settings(
        &self,
        listener: Arc<dyn SettingsListener>,
    ) -> Result<Arc<SettingsSubscriptionHandle>, CrossPasteError> {
        let bridge = Arc::new(SettingsListenerBridge { foreign: listener });
        let handle = self.inner.subscribe_settings(bridge)?;
        Ok(Arc::new(SettingsSubscriptionHandle { inner: handle }))
    }

    pub fn current_network_interfaces(&self) -> Result<NetworkInterfacesSnapshot, CrossPasteError> {
        Ok(self.inner.current_network_interfaces()?.into())
    }

    pub fn subscribe_network_interfaces(
        &self,
        listener: Arc<dyn NetworkInterfacesListener>,
    ) -> Result<Arc<NetworkInterfacesSubscriptionHandle>, CrossPasteError> {
        let bridge = Arc::new(NetworkInterfacesListenerBridge { foreign: listener });
        let handle = self.inner.subscribe_network_interfaces(bridge)?;
        Ok(Arc::new(NetworkInterfacesSubscriptionHandle {
            inner: handle,
        }))
    }

    pub fn current_sync_progress(&self) -> Result<SyncProgressSnapshot, CrossPasteError> {
        Ok(self.inner.current_sync_progress()?.into())
    }

    pub fn subscribe_sync_progress(
        &self,
        listener: Arc<dyn SyncProgressListener>,
    ) -> Result<Arc<SyncProgressSubscriptionHandle>, CrossPasteError> {
        let bridge = Arc::new(SyncProgressListenerBridge { foreign: listener });
        let handle = self.inner.subscribe_sync_progress(bridge)?;
        Ok(Arc::new(SyncProgressSubscriptionHandle { inner: handle }))
    }

    pub fn notify_network_changed(&self) -> Result<(), CrossPasteError> {
        Ok(self.inner.notify_network_changed()?)
    }

    pub fn notify_system_wake(&self) -> Result<(), CrossPasteError> {
        Ok(self.inner.notify_system_wake()?)
    }

    pub fn current_network_profile(&self) -> Result<NetworkProfileSnapshot, CrossPasteError> {
        Ok(self.inner.current_network_profile()?.into())
    }

    pub fn subscribe_network_profile(
        &self,
        listener: Arc<dyn NetworkProfileListener>,
    ) -> Result<Arc<NetworkProfileSubscriptionHandle>, CrossPasteError> {
        let bridge = Arc::new(NetworkProfileListenerBridge { foreign: listener });
        let handle = self.inner.subscribe_network_profile(bridge)?;
        Ok(Arc::new(NetworkProfileSubscriptionHandle { inner: handle }))
    }

    pub fn refresh_network_profile(&self) -> Result<(), CrossPasteError> {
        Ok(self.inner.refresh_network_profile()?)
    }

    pub fn set_main_window_visible(&self, visible: bool) -> Result<(), CrossPasteError> {
        Ok(self.inner.set_main_window_visible(visible)?)
    }

    pub fn show_network_warning(&self) -> Result<(), CrossPasteError> {
        Ok(self.inner.show_network_warning()?)
    }

    pub fn dismiss_network_warning(&self) -> Result<(), CrossPasteError> {
        Ok(self.inner.dismiss_network_warning()?)
    }

    pub fn open_network_settings(&self) -> Result<(), CrossPasteError> {
        Ok(self.inner.open_network_settings()?)
    }

    pub fn subscribe_notifications(
        &self,
        listener: Arc<dyn NotificationListener>,
    ) -> Result<Arc<NotificationSubscriptionHandle>, CrossPasteError> {
        let bridge = Arc::new(NotificationListenerBridge { foreign: listener });
        let handle = self.inner.subscribe_notifications(bridge)?;
        Ok(Arc::new(NotificationSubscriptionHandle { inner: handle }))
    }

    pub fn send_notification(
        &self,
        title: String,
        message: Option<String>,
        message_type: NotificationMessageType,
        duration_ms: Option<u64>,
    ) -> Result<(), CrossPasteError> {
        Ok(self
            .inner
            .send_notification(title, message, message_type.into(), duration_ms)?)
    }

    pub fn current_devices(&self) -> Result<DevicesSnapshot, CrossPasteError> {
        Ok(self.inner.current_devices()?.into())
    }

    pub fn subscribe_devices(
        &self,
        listener: Arc<dyn DevicesListener>,
    ) -> Result<Arc<DevicesSubscriptionHandle>, CrossPasteError> {
        let bridge = Arc::new(DevicesListenerBridge { foreign: listener });
        let handle = self.inner.subscribe_devices(bridge)?;
        Ok(Arc::new(DevicesSubscriptionHandle { inner: handle }))
    }

    pub fn refresh_all_devices(&self) -> Result<(), CrossPasteError> {
        Ok(self.inner.refresh_all_devices()?)
    }

    pub fn refresh_device(&self, app_instance_id: String) -> Result<(), CrossPasteError> {
        Ok(self.inner.refresh_device(&app_instance_id)?)
    }

    pub fn refresh_nearby_devices(&self) -> Result<(), CrossPasteError> {
        Ok(self.inner.refresh_nearby_devices()?)
    }

    pub fn pair_nearby_device(&self, app_instance_id: String) -> Result<(), CrossPasteError> {
        Ok(self.inner.pair_nearby_device(&app_instance_id)?)
    }

    pub fn block_nearby_device(&self, app_instance_id: String) -> Result<(), CrossPasteError> {
        Ok(self.inner.block_nearby_device(&app_instance_id)?)
    }

    pub fn unblock_device(&self, app_instance_id: String) -> Result<bool, CrossPasteError> {
        Ok(self.inner.unblock_device(&app_instance_id)?)
    }

    pub fn add_device_manually(
        &self,
        ip: String,
        port: u16,
    ) -> Result<AddDeviceOutcome, CrossPasteError> {
        Ok(self.inner.add_device_manually(&ip, port)?.into())
    }

    pub fn update_device_note_name(
        &self,
        app_instance_id: String,
        note_name: String,
    ) -> Result<(), CrossPasteError> {
        Ok(self
            .inner
            .update_device_note_name(&app_instance_id, &note_name)?)
    }

    pub fn update_device_allow_send(
        &self,
        app_instance_id: String,
        allow_send: bool,
    ) -> Result<(), CrossPasteError> {
        Ok(self
            .inner
            .update_device_allow_send(&app_instance_id, allow_send)?)
    }

    pub fn update_device_allow_receive(
        &self,
        app_instance_id: String,
        allow_receive: bool,
    ) -> Result<(), CrossPasteError> {
        Ok(self
            .inner
            .update_device_allow_receive(&app_instance_id, allow_receive)?)
    }

    pub fn remove_device(&self, app_instance_id: String) -> Result<(), CrossPasteError> {
        Ok(self.inner.remove_device(&app_instance_id)?)
    }

    pub fn to_verify_device(&self, app_instance_id: String) -> Result<(), CrossPasteError> {
        Ok(self.inner.to_verify_device(&app_instance_id)?)
    }

    pub fn ignore_verify_device(&self, app_instance_id: String) -> Result<(), CrossPasteError> {
        Ok(self.inner.ignore_verify_device(&app_instance_id)?)
    }

    pub fn pairing_v3_start(
        &self,
        peer_app_instance_id: String,
    ) -> Result<PairingV3UiResult, CrossPasteError> {
        Ok(self.inner.pairing_v3_start(&peer_app_instance_id)?.into())
    }

    pub fn pairing_v3_submit_pin(
        &self,
        session_id: String,
        pin: String,
    ) -> Result<PairingV3UiResult, CrossPasteError> {
        Ok(self.inner.pairing_v3_submit_pin(&session_id, &pin)?.into())
    }

    pub fn pairing_v3_recover(
        &self,
        session_id: String,
    ) -> Result<PairingV3UiResult, CrossPasteError> {
        Ok(self.inner.pairing_v3_recover(&session_id)?.into())
    }

    pub fn pairing_v3_restart(
        &self,
        session_id: String,
        peer_app_instance_id: String,
    ) -> Result<PairingV3UiResult, CrossPasteError> {
        Ok(self
            .inner
            .pairing_v3_restart(&session_id, &peer_app_instance_id)?
            .into())
    }

    pub fn pairing_v3_cancel(&self, session_id: String) -> Result<bool, CrossPasteError> {
        Ok(self.inner.pairing_v3_cancel(&session_id)?)
    }

    pub fn pairing_v3_reject(&self, session_id: String) -> Result<bool, CrossPasteError> {
        Ok(self.inner.pairing_v3_reject(&session_id)?)
    }

    pub fn pairing_v3_dismiss(&self, session_id: String) -> Result<bool, CrossPasteError> {
        Ok(self.inner.pairing_v3_dismiss(&session_id)?)
    }

    pub fn pairing_v3_open_acceptance_window(&self) -> Result<(), CrossPasteError> {
        Ok(self.inner.pairing_v3_open_acceptance_window()?)
    }

    pub fn pairing_v3_renew_acceptance_window(&self) -> Result<(), CrossPasteError> {
        Ok(self.inner.pairing_v3_renew_acceptance_window()?)
    }

    pub fn pairing_v3_close_acceptance_window(&self) -> Result<(), CrossPasteError> {
        Ok(self.inner.pairing_v3_close_acceptance_window()?)
    }

    pub fn pairing_qr_start(&self) -> Result<(), CrossPasteError> {
        Ok(self.inner.pairing_qr_start()?)
    }

    pub fn pairing_qr_stop(&self) -> Result<(), CrossPasteError> {
        Ok(self.inner.pairing_qr_stop()?)
    }

    pub fn is_running(&self) -> bool {
        self.inner.is_running()
    }

    pub fn search_window_height(&self) -> u32 {
        self.inner.search_window_height()
    }

    pub fn query_history_page(
        &self,
        query: HistoryQuery,
    ) -> Result<HistorySnapshot, CrossPasteError> {
        Ok(self.inner.query_history_page(query.into())?.into())
    }

    pub fn subscribe_history(
        &self,
        initial_query: HistoryQuery,
        listener: Arc<dyn HistoryListener>,
    ) -> Result<Arc<SubscriptionHandle>, CrossPasteError> {
        let bridge = Arc::new(ListenerBridge { foreign: listener });
        let handle = self.inner.subscribe_history(initial_query.into(), bridge)?;
        Ok(Arc::new(SubscriptionHandle { inner: handle }))
    }

    pub fn copy_paste(
        &self,
        paste_id: i64,
        mode: PasteWriteMode,
        update_create_time: bool,
    ) -> Result<PasteWriteOutcome, CrossPasteError> {
        Ok(self
            .inner
            .copy_paste(paste_id, mode.into(), update_create_time)?
            .into())
    }

    pub fn paste_selected(
        &self,
        paste_id: i64,
        mode: PasteWriteMode,
    ) -> Result<PasteWriteOutcome, CrossPasteError> {
        Ok(self.inner.paste_selected(paste_id, mode.into())?.into())
    }

    pub fn get_paste_detail(&self, paste_id: i64) -> Result<PasteDetailViewModel, CrossPasteError> {
        Ok(self.inner.get_paste_detail(paste_id)?.into())
    }

    pub fn delete_paste(&self, paste_id: i64) -> Result<(), CrossPasteError> {
        Ok(self.inner.delete_paste(paste_id)?)
    }

    pub fn update_paste_title(&self, paste_id: i64, title: String) -> Result<(), CrossPasteError> {
        Ok(self.inner.update_paste_title(paste_id, title)?)
    }

    pub fn cut_paste(
        &self,
        paste_id: i64,
        undo_delay_ms: i64,
    ) -> Result<PasteWriteOutcome, CrossPasteError> {
        Ok(self.inner.cut_paste(paste_id, undo_delay_ms)?.into())
    }

    pub fn cancel_cut(&self, paste_id: i64) -> Result<(), CrossPasteError> {
        Ok(self.inner.cancel_cut(paste_id)?)
    }

    pub fn load_paste_for_edit(&self, paste_id: i64) -> Result<PasteEditSession, CrossPasteError> {
        Ok(self.inner.load_paste_for_edit(paste_id)?.into())
    }

    pub fn update_paste_text_content(
        &self,
        paste_id: i64,
        text: String,
        original_content_hash: String,
    ) -> Result<PasteEditOutcome, CrossPasteError> {
        Ok(self
            .inner
            .update_paste_text_content(paste_id, text, original_content_hash)?
            .into())
    }

    pub fn update_paste_rich_text_content(
        &self,
        paste_id: i64,
        document: RichTextDocument,
        original_content_hash: String,
    ) -> Result<PasteEditOutcome, CrossPasteError> {
        Ok(self
            .inner
            .update_paste_rich_text_content(paste_id, document.into(), original_content_hash)?
            .into())
    }

    pub fn update_paste_color(
        &self,
        paste_id: i64,
        new_color_argb: i32,
        original_color_argb: i32,
    ) -> Result<PasteEditOutcome, CrossPasteError> {
        Ok(self
            .inner
            .update_paste_color(paste_id, new_color_argb, original_color_argb)?
            .into())
    }

    pub fn prepare_rtf_temp_file(&self, paste_id: i64) -> Result<String, CrossPasteError> {
        Ok(self.inner.prepare_rtf_temp_file(paste_id)?)
    }

    pub fn record_extracted_text(
        &self,
        text: String,
    ) -> Result<Option<PasteWriteOutcome>, CrossPasteError> {
        Ok(self.inner.record_extracted_text(text)?.map(Into::into))
    }

    pub fn list_connected_devices(&self) -> Result<Vec<ConnectedDeviceViewModel>, CrossPasteError> {
        Ok(self
            .inner
            .list_connected_devices()?
            .into_iter()
            .map(Into::into)
            .collect())
    }

    pub fn sync_paste_to_device(
        &self,
        paste_id: i64,
        target_app_instance_id: String,
    ) -> Result<(), CrossPasteError> {
        Ok(self
            .inner
            .sync_paste_to_device(paste_id, target_app_instance_id)?)
    }

    pub fn list_tags(&self) -> Result<Vec<PasteTagViewModel>, CrossPasteError> {
        Ok(self
            .inner
            .list_tags()?
            .into_iter()
            .map(Into::into)
            .collect())
    }

    pub fn create_tag(
        &self,
        name: String,
        color: i64,
    ) -> Result<PasteTagViewModel, CrossPasteError> {
        Ok(self.inner.create_tag(name, color)?.into())
    }

    pub fn rename_tag(&self, tag_id: i64, name: String) -> Result<(), CrossPasteError> {
        Ok(self.inner.rename_tag(tag_id, name)?)
    }

    pub fn update_tag_color(&self, tag_id: i64, color: i64) -> Result<(), CrossPasteError> {
        Ok(self.inner.update_tag_color(tag_id, color)?)
    }

    pub fn delete_tag(&self, tag_id: i64) -> Result<(), CrossPasteError> {
        Ok(self.inner.delete_tag(tag_id)?)
    }

    pub fn reorder_tags(&self, ordered_ids: Vec<i64>) -> Result<(), CrossPasteError> {
        Ok(self.inner.reorder_tags(ordered_ids)?)
    }

    pub fn get_paste_tags(&self, paste_id: i64) -> Result<Vec<i64>, CrossPasteError> {
        Ok(self.inner.get_paste_tags(paste_id)?)
    }

    pub fn toggle_paste_tag(
        &self,
        paste_id: i64,
        tag_id: i64,
    ) -> Result<Vec<i64>, CrossPasteError> {
        Ok(self.inner.toggle_paste_tag(paste_id, tag_id)?)
    }

    pub fn current_locale(&self) -> LocaleSnapshot {
        self.inner.current_locale().into()
    }

    pub fn supported_locales(&self) -> Vec<LocaleInfo> {
        self.inner
            .supported_locales()
            .into_iter()
            .map(Into::into)
            .collect()
    }

    pub fn set_locale(&self, locale: String) -> Result<LocaleSnapshot, CrossPasteError> {
        Ok(self.inner.set_locale(&locale)?.into())
    }

    pub fn subscribe_locale(
        &self,
        listener: Arc<dyn LocaleListener>,
    ) -> Result<Arc<LocaleSubscriptionHandle>, CrossPasteError> {
        let bridge = Arc::new(LocaleListenerBridge { foreign: listener });
        let handle = self.inner.subscribe_locale(bridge)?;
        Ok(Arc::new(LocaleSubscriptionHandle { inner: handle }))
    }

    pub fn translate(&self, key: String, args: Vec<TextArg>) -> String {
        let core_args: Vec<ui::TextArg> = args.into_iter().map(Into::into).collect();
        self.inner.translate(&key, &core_args)
    }

    pub fn format_relative_times(&self, timestamps_ms: Vec<i64>) -> Vec<RelativeTime> {
        self.inner
            .format_relative_times(&timestamps_ms)
            .into_iter()
            .map(Into::into)
            .collect()
    }

    pub fn distinct_paste_sources(&self) -> Result<Vec<String>, CrossPasteError> {
        Ok(self.inner.distinct_paste_sources()?)
    }

    pub fn resolve_source_icon_path(
        &self,
        source: String,
    ) -> Result<Option<String>, CrossPasteError> {
        Ok(self.inner.resolve_source_icon_path(&source)?)
    }

    pub fn shortcut_key_catalog(&self) -> Vec<ShortcutKeyViewModel> {
        self.inner
            .shortcut_key_catalog()
            .into_iter()
            .map(Into::into)
            .collect()
    }

    pub fn current_shortcuts(&self) -> Result<ShortcutsSnapshot, CrossPasteError> {
        Ok(self.inner.current_shortcuts()?.into())
    }

    pub fn update_shortcut(
        &self,
        action: ShortcutAction,
        key_codes: Vec<i32>,
    ) -> Result<ShortcutUpdateResult, CrossPasteError> {
        Ok(self.inner.update_shortcut(action.into(), key_codes)?.into())
    }

    pub fn subscribe_shortcuts(
        &self,
        listener: Arc<dyn ShortcutsListener>,
    ) -> Result<Arc<ShortcutsSubscriptionHandle>, CrossPasteError> {
        let bridge = Arc::new(ShortcutsListenerBridge { foreign: listener });
        let handle = self.inner.subscribe_shortcuts(bridge)?;
        Ok(Arc::new(ShortcutsSubscriptionHandle { inner: handle }))
    }

    pub fn prepare_shortcut_paste(
        &self,
        kind: ShortcutPasteKind,
    ) -> Result<Option<PasteWriteOutcome>, CrossPasteError> {
        Ok(self
            .inner
            .prepare_shortcut_paste(kind.into())?
            .map(Into::into))
    }

    pub fn get_storage_statistics(
        &self,
        tagged_only: bool,
    ) -> Result<StorageStatisticsViewModel, CrossPasteError> {
        Ok(self.inner.get_storage_statistics(tagged_only)?.into())
    }

    pub fn clear_untagged_pastes(&self) -> Result<u64, CrossPasteError> {
        Ok(self.inner.clear_untagged_pastes()?)
    }

    pub fn validate_large_file_destination(
        &self,
        path: String,
    ) -> Result<Option<String>, CrossPasteError> {
        Ok(self.inner.validate_large_file_destination(path)?)
    }

    pub fn check_storage_migration_path(
        &self,
        path: String,
    ) -> Result<Option<String>, CrossPasteError> {
        Ok(self.inner.check_storage_migration_path(path)?)
    }

    pub fn migrate_storage_and_shutdown(&self, target_path: String) -> Result<(), CrossPasteError> {
        Ok(self.inner.migrate_storage_and_shutdown(target_path)?)
    }

    pub fn export_pastes(
        &self,
        request: ExportRequest,
        listener: Option<Arc<dyn TransferProgressListener>>,
    ) -> Result<ExportResult, CrossPasteError> {
        let bridge = listener.map(|foreign| {
            Arc::new(TransferProgressListenerBridge { foreign })
                as Arc<dyn ui::TransferProgressListener>
        });
        Ok(self.inner.export_pastes(request.into(), bridge)?.into())
    }

    pub fn import_pastes(
        &self,
        archive_path: String,
        listener: Option<Arc<dyn TransferProgressListener>>,
    ) -> Result<ImportResult, CrossPasteError> {
        let bridge = listener.map(|foreign| {
            Arc::new(TransferProgressListenerBridge { foreign })
                as Arc<dyn ui::TransferProgressListener>
        });
        Ok(self.inner.import_pastes(archive_path, bridge)?.into())
    }

    pub fn load_saved_notifications(&self) -> Result<NotificationCenterSnapshot, CrossPasteError> {
        Ok(self.inner.load_saved_notifications()?.into())
    }

    pub fn current_saved_notifications(&self) -> NotificationCenterSnapshot {
        self.inner.current_saved_notifications().into()
    }

    pub fn save_notification(
        &self,
        title_key: String,
        message_key: Option<String>,
        message_type: NotificationMessageType,
        once_key: Option<String>,
        message_args: Vec<String>,
    ) -> Result<bool, CrossPasteError> {
        Ok(self.inner.save_notification(
            title_key,
            message_key,
            message_type.into(),
            once_key,
            message_args,
        )?)
    }

    pub fn clear_saved_notifications(&self) -> Result<NotificationCenterSnapshot, CrossPasteError> {
        Ok(self.inner.clear_saved_notifications()?.into())
    }

    pub fn subscribe_saved_notifications(
        &self,
        listener: Arc<dyn NotificationCenterListener>,
    ) -> Result<Arc<NotificationCenterSubscriptionHandle>, CrossPasteError> {
        let bridge = Arc::new(NotificationCenterListenerBridge { foreign: listener });
        let handle = self.inner.subscribe_saved_notifications(bridge)?;
        Ok(Arc::new(NotificationCenterSubscriptionHandle {
            inner: handle,
        }))
    }

    pub fn seed_changelog_version_if_needed(&self) -> Result<SettingsSnapshot, CrossPasteError> {
        Ok(self.inner.seed_changelog_version_if_needed()?.into())
    }

    pub fn load_changelog_entries(&self) -> Vec<ChangelogEntry> {
        self.inner
            .load_changelog_entries()
            .into_iter()
            .map(Into::into)
            .collect()
    }

    pub fn plugins_directory(&self) -> Result<String, CrossPasteError> {
        Ok(self.inner.plugins_directory()?)
    }

    pub fn current_plugins(&self) -> Result<PluginListSnapshot, CrossPasteError> {
        Ok(self.inner.current_plugins()?.into())
    }

    pub fn reload_plugins(&self) -> Result<PluginListSnapshot, CrossPasteError> {
        Ok(self.inner.reload_plugins()?.into())
    }

    pub fn set_plugin_enabled(
        &self,
        directory_path: String,
        enabled: bool,
        approval: Option<PluginEnableApproval>,
    ) -> Result<PluginListSnapshot, CrossPasteError> {
        Ok(self
            .inner
            .set_plugin_enabled(directory_path, enabled, approval.map(Into::into))?
            .into())
    }

    pub fn subscribe_plugins(
        &self,
        listener: Arc<dyn PluginsListener>,
    ) -> Result<Arc<PluginsSubscriptionHandle>, CrossPasteError> {
        let bridge = Arc::new(PluginsListenerBridge { foreign: listener });
        let handle = self.inner.subscribe_plugins(bridge)?;
        Ok(Arc::new(PluginsSubscriptionHandle { inner: handle }))
    }

    pub fn run_plugin_on_paste(
        &self,
        directory_path: String,
        paste_id: i64,
        action_id: Option<String>,
    ) -> Result<PluginRunResult, CrossPasteError> {
        Ok(self
            .inner
            .run_plugin_on_paste(directory_path, paste_id, action_id)?
            .into())
    }

    pub fn open_service_plugin_settings(
        &self,
        directory_path: String,
    ) -> Result<(), CrossPasteError> {
        Ok(self.inner.open_service_plugin_settings(directory_path)?)
    }

    pub fn restart_service_plugin(
        &self,
        directory_path: String,
    ) -> Result<PluginListSnapshot, CrossPasteError> {
        Ok(self.inner.restart_service_plugin(directory_path)?.into())
    }

    pub fn current_crossmouse_promo(&self) -> Result<CrossMousePromoSnapshot, CrossPasteError> {
        Ok(self.inner.current_crossmouse_promo()?.into())
    }

    pub fn subscribe_crossmouse_promo(
        &self,
        listener: Arc<dyn CrossMousePromoListener>,
    ) -> Result<Arc<CrossMousePromoSubscriptionHandle>, CrossPasteError> {
        let bridge = Arc::new(CrossMousePromoListenerBridge { foreign: listener });
        let handle = self.inner.subscribe_crossmouse_promo(bridge)?;
        Ok(Arc::new(CrossMousePromoSubscriptionHandle {
            inner: handle,
        }))
    }

    pub fn mark_crossmouse_plugins_page_viewed(
        &self,
    ) -> Result<CrossMousePromoSnapshot, CrossPasteError> {
        Ok(self.inner.mark_crossmouse_plugins_page_viewed()?.into())
    }

    pub fn dismiss_crossmouse_notice(&self) -> Result<CrossMousePromoSnapshot, CrossPasteError> {
        Ok(self.inner.dismiss_crossmouse_notice()?.into())
    }

    pub fn complete_crossmouse_notice_action(
        &self,
    ) -> Result<CrossMousePromoSnapshot, CrossPasteError> {
        Ok(self.inner.complete_crossmouse_notice_action()?.into())
    }

    pub fn dismiss_crossmouse_owned_prompt(
        &self,
    ) -> Result<CrossMousePromoSnapshot, CrossPasteError> {
        Ok(self.inner.dismiss_crossmouse_owned_prompt()?.into())
    }

    pub fn current_official_plugins(&self) -> Result<OfficialPluginsSnapshot, CrossPasteError> {
        Ok(self.inner.current_official_plugins()?.into())
    }

    pub fn subscribe_official_plugins(
        &self,
        listener: Arc<dyn OfficialPluginsListener>,
    ) -> Result<Arc<OfficialPluginsSubscriptionHandle>, CrossPasteError> {
        let bridge = Arc::new(OfficialPluginsListenerBridge { foreign: listener });
        let handle = self.inner.subscribe_official_plugins(bridge)?;
        Ok(Arc::new(OfficialPluginsSubscriptionHandle {
            inner: handle,
        }))
    }

    pub fn refresh_official_plugins(
        &self,
        force: bool,
    ) -> Result<OfficialPluginsSnapshot, CrossPasteError> {
        Ok(self.inner.refresh_official_plugins(force)?.into())
    }

    pub fn install_or_update_official_plugin(
        &self,
        plugin_id: String,
    ) -> Result<OfficialPluginInstallOutcome, CrossPasteError> {
        Ok(self
            .inner
            .install_or_update_official_plugin(plugin_id)?
            .into())
    }

    pub fn cancel_official_plugin_install(&self, plugin_id: String) -> Result<(), CrossPasteError> {
        Ok(self.inner.cancel_official_plugin_install(plugin_id)?)
    }

    pub fn uninstall_official_plugin(
        &self,
        plugin_id: String,
        expected_directory: Option<String>,
    ) -> Result<PluginListSnapshot, CrossPasteError> {
        Ok(self
            .inner
            .uninstall_official_plugin(plugin_id, expected_directory)?
            .into())
    }

    pub fn consume_dropped_content(
        &self,
        payload: DroppedPastePayload,
    ) -> Result<Option<i64>, CrossPasteError> {
        Ok(self.inner.consume_dropped_content(payload.into())?)
    }

    pub fn current_account(&self) -> Result<AccountSnapshot, CrossPasteError> {
        Ok(self.inner.current_account()?.into())
    }

    pub fn subscribe_account(
        &self,
        listener: Arc<dyn AccountListener>,
    ) -> Result<Arc<AccountSubscriptionHandle>, CrossPasteError> {
        let bridge = Arc::new(AccountListenerBridge { foreign: listener });
        let handle = self.inner.subscribe_account(bridge)?;
        Ok(Arc::new(AccountSubscriptionHandle { inner: handle }))
    }

    pub fn account_start_email_code(
        &self,
        email: String,
    ) -> Result<EmailCodeStartOutcome, CrossPasteError> {
        Ok(self.inner.account_start_email_code(&email)?.into())
    }

    pub fn account_begin_sign_in_attempt(&self) -> Result<u64, CrossPasteError> {
        Ok(self.inner.account_begin_sign_in_attempt()?)
    }

    pub fn account_verify_email_code(
        &self,
        email: String,
        challenge_id: String,
        code: String,
        attempt: u64,
    ) -> Result<AccountActionOutcome, CrossPasteError> {
        Ok(self
            .inner
            .account_verify_email_code(&email, &challenge_id, &code, attempt)?
            .into())
    }

    pub fn account_cancel_pending_sign_in(&self) -> Result<(), CrossPasteError> {
        Ok(self.inner.account_cancel_pending_sign_in()?)
    }

    pub fn account_refresh_page(&self) -> Result<(), CrossPasteError> {
        Ok(self.inner.account_refresh_page()?)
    }

    pub fn account_reset_page_state(&self) -> Result<(), CrossPasteError> {
        Ok(self.inner.account_reset_page_state()?)
    }

    pub fn account_remove_device(
        &self,
        device_id: String,
    ) -> Result<AccountActionOutcome, CrossPasteError> {
        Ok(self.inner.account_remove_device(&device_id)?.into())
    }

    pub fn account_sign_out(&self) -> Result<(), CrossPasteError> {
        Ok(self.inner.account_sign_out()?)
    }

    pub fn account_delete(&self) -> Result<AccountActionOutcome, CrossPasteError> {
        Ok(self.inner.account_delete()?.into())
    }

    pub fn account_dismiss_removed_notice(&self) -> Result<(), CrossPasteError> {
        Ok(self.inner.account_dismiss_removed_notice()?)
    }

    pub fn account_check_session_if_due(&self) -> Result<(), CrossPasteError> {
        Ok(self.inner.account_check_session_if_due()?)
    }

    pub fn release_idle_memory(&self) {
        self.inner.release_idle_memory();
    }

    pub fn shutdown(&self) {
        self.inner.shutdown();
    }
}
