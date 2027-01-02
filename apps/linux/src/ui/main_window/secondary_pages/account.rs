//! Cloud Account management page, two-step email verification sign-in modal,
//! and removed-from-account notice modal for the GTK4 Main Window.

use std::cell::Cell;
use std::rc::Rc;

use crosspaste_ui_core::{
    AccountCloudPlan, AccountDeviceViewModel, AccountIdentityViewModel, CloudSyncAlertKind,
    CloudSyncAlertViewModel, CloudSyncLinkStatus, MAX_CLOUD_AUTO_UPLOAD_MAX_SIZE_MIB,
    MIN_CLOUD_AUTO_UPLOAD_MAX_SIZE_MIB, SettingsPatch, SettingsSnapshot,
    account_sanitize_email_code,
};
use gtk4::gdk;
use gtk4::glib;
use gtk4::pango;
use gtk4::prelude::*;

use crate::icons::CrossPasteIcon;
use crate::stores::account_store::AccountEmailSignInStep;
use crate::stores::devices_store::TokenViewMetrics;
use crate::ui::icons::icon_image;
use crate::ui::main_window::MainWindowController;
use crate::ui::main_window::router::{CrossPasteWebUrl, MainWindowRoute};
use crate::ui::main_window::widgets::{
    DIVIDER_INSET_NORMAL, SettingCounterHandle, SettingRowOptions, icon_badge, icon_badge_sized,
    platform_icon, row_divider, section_header, setting_counter_control,
    setting_list_item_with_options, setting_section_card, setting_switch_item_with_options,
    wrap_centered_modal_card,
};
use crate::ui::search::paste_card::sanitize_for_gtk_label;

/// Weak handle for the mounted `Account` cloud auto-upload size counter so echoed numeric saves
/// sync in place without rebuilding the page or disturbing focus.
#[derive(Clone)]
pub struct ActiveAccountCounters {
    cloud_auto_upload_max_size: SettingCounterHandle,
}

impl ActiveAccountCounters {
    pub fn sync_from_settings(&self, settings: &SettingsSnapshot) -> bool {
        self.cloud_auto_upload_max_size
            .sync_value(settings.cloud_auto_upload_max_size_mib.clamp(
                MIN_CLOUD_AUTO_UPLOAD_MAX_SIZE_MIB,
                MAX_CLOUD_AUTO_UPLOAD_MAX_SIZE_MIB,
            ))
    }
}

/// Returns `true` when any cloud sync setting surfaced on the Account page changed.
pub fn account_cloud_settings_changed(prev: &SettingsSnapshot, next: &SettingsSnapshot) -> bool {
    prev.enable_cloud_sync != next.enable_cloud_sync
        || prev.cloud_allow_send != next.cloud_allow_send
        || prev.cloud_allow_receive != next.cloud_allow_receive
        || prev.enable_cloud_history_backup != next.enable_cloud_history_backup
        || prev.auto_download_cloud_original_image != next.auto_download_cloud_original_image
        || prev.cloud_auto_upload_max_size_mib != next.cloud_auto_upload_max_size_mib
}

/// Returns `true` when only the numeric auto-upload threshold counter changed on Account.
pub fn account_settings_only_counters_changed(
    prev: &SettingsSnapshot,
    next: &SettingsSnapshot,
) -> bool {
    prev.enable_cloud_sync == next.enable_cloud_sync
        && prev.cloud_allow_send == next.cloud_allow_send
        && prev.cloud_allow_receive == next.cloud_allow_receive
        && prev.enable_cloud_history_backup == next.enable_cloud_history_backup
        && prev.auto_download_cloud_original_image == next.auto_download_cloud_original_image
        && prev.cloud_auto_upload_max_size_mib != next.cloud_auto_upload_max_size_mib
}

// ============================================================================
// Account Management Page (`MainWindowRoute::Account`)
// ============================================================================

pub fn build_account_page(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    let palette = ctrl.palette.get();
    let (snapshot, removing_device_id, remove_device_error, deleting_account, delete_account_error) = {
        let store = ctrl.stores.account.borrow();
        (
            store.snapshot().clone(),
            store.removing_device_id().map(ToOwned::to_owned),
            store.remove_device_error().map(ToOwned::to_owned),
            store.is_deleting_account(),
            store.delete_account_error().map(ToOwned::to_owned),
        )
    };

    if !snapshot.signed_in {
        let ctrl_weak = Rc::downgrade(ctrl);
        glib::idle_add_local_once(move || {
            if let Some(ctrl) = ctrl_weak.upgrade()
                && ctrl.router.borrow().current_route() == MainWindowRoute::Account
            {
                if ctrl.router.borrow().can_navigate_back() {
                    ctrl.navigate_back();
                } else {
                    ctrl.navigate_and_clear_stack(MainWindowRoute::Devices, None);
                }
            }
        });
        return gtk4::Box::new(gtk4::Orientation::Vertical, 0).upcast();
    }

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 6);

    // 0. Non-intrusive inline cloud sync alert (413 quota exceeded / 402 subscription required)
    if let Some(alert) = snapshot.cloud_sync_alert.as_ref() {
        root.append(&build_cloud_sync_alert_banner(ctrl, &snapshot, alert));
    }

    // 1. Sign-in methods
    root.append(&section_header(
        &ctrl.translate("account_sign_in_methods"),
        8,
        None,
    ));
    let identity_rows: Vec<gtk4::Widget> = snapshot
        .identities
        .iter()
        .map(|identity| build_identity_row(ctrl, identity, palette.icon_colors.indigo))
        .collect();
    if !identity_rows.is_empty() {
        root.append(&setting_section_card(identity_rows, DIVIDER_INSET_NORMAL));
    }

    // 2. Cloud plan, real-time sync link & storage dashboard
    root.append(&section_header(
        &ctrl.translate("account_cloud_plan"),
        14,
        None,
    ));
    let plan_row = build_cloud_plan_row(ctrl, &snapshot, palette.icon_colors.blue);
    root.append(&setting_section_card(vec![plan_row], 0));

    // 2b. Cloud sync settings
    if let Some(settings) = ctrl.stores.settings.borrow().snapshot().cloned() {
        root.append(&section_header(
            &ctrl.translate("cloud_sync_settings"),
            14,
            None,
        ));
        root.append(&build_cloud_sync_settings_card(
            ctrl, &snapshot, &settings, &palette,
        ));
        if !snapshot.has_cloud_entitlement {
            let note = gtk4::Label::new(Some(&ctrl.translate("cloud_sync_requires_subscription")));
            note.add_css_class("cp-row-subtitle");
            note.set_xalign(0.0);
            note.set_wrap(true);
            note.set_margin_start(8);
            note.set_margin_end(8);
            note.set_margin_top(4);
            root.append(&note);
        }
    }

    // 3. Active devices
    let devices_title = if snapshot.devices.is_empty() {
        ctrl.translate("devices")
    } else {
        format!(
            "{} ({}/{})",
            ctrl.translate("devices"),
            snapshot.devices.len(),
            snapshot.max_devices
        )
    };
    root.append(&section_header(&devices_title, 14, None));

    if snapshot.refreshing && snapshot.devices.is_empty() {
        let spin_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        spin_box.set_halign(gtk4::Align::Center);
        spin_box.set_margin_top(14);
        spin_box.set_margin_bottom(14);
        let spinner = gtk4::Spinner::new();
        spinner.set_spinning(true);
        spin_box.append(&spinner);
        root.append(&setting_section_card(vec![spin_box.upcast()], 0));
    } else if !snapshot.devices.is_empty() {
        let device_rows: Vec<gtk4::Widget> = snapshot
            .devices
            .iter()
            .map(|dev| {
                build_device_row(
                    ctrl,
                    dev,
                    snapshot.refreshing,
                    removing_device_id.as_deref(),
                    deleting_account,
                )
            })
            .collect();
        root.append(&setting_section_card(device_rows, DIVIDER_INSET_NORMAL));
    }

    let hints = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    hints.set_margin_start(8);
    hints.set_margin_end(8);
    hints.set_margin_top(4);

    let limit_lbl = gtk4::Label::new(Some(&ctrl.translate("account_devices_limit_hint")));
    limit_lbl.add_css_class("cp-row-subtitle");
    limit_lbl.set_xalign(0.0);
    limit_lbl.set_wrap(true);
    hints.append(&limit_lbl);

    if !snapshot.devices.is_empty() && !snapshot.can_manage_devices {
        let owner_lbl = gtk4::Label::new(Some(&ctrl.translate("account_device_manage_owner_only")));
        owner_lbl.add_css_class("cp-row-subtitle");
        owner_lbl.set_xalign(0.0);
        owner_lbl.set_wrap(true);
        hints.append(&owner_lbl);
    }

    if let Some(err) = remove_device_error
        && !err.is_empty()
    {
        let err_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(&err)));
        err_lbl.add_css_class("cp-pairing-error-lbl");
        err_lbl.set_xalign(0.0);
        err_lbl.set_wrap(true);
        hints.append(&err_lbl);
    }
    root.append(&hints);

    // 4. Refresh failure retry banner
    if snapshot.refresh_failed {
        let retry_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        retry_row.set_margin_start(16);
        retry_row.set_margin_end(16);
        retry_row.set_margin_top(12);
        retry_row.set_margin_bottom(12);

        let msg = gtk4::Label::new(Some(&ctrl.translate("account_network_error")));
        msg.add_css_class("cp-row-subtitle");
        msg.set_xalign(0.0);
        msg.set_hexpand(true);
        msg.set_wrap(true);
        retry_row.append(&msg);

        let retry_btn = gtk4::Button::with_label(&ctrl.translate("retry"));
        retry_btn.add_css_class("cp-notif-header-btn");
        retry_btn.set_sensitive(
            !snapshot.refreshing && !deleting_account && removing_device_id.is_none(),
        );
        {
            let c = ctrl.clone();
            retry_btn.connect_clicked(move |_| c.account_refresh_page());
        }
        retry_row.append(&retry_btn);

        let retry_card = setting_section_card(vec![retry_row.upcast()], 0);
        retry_card.set_margin_top(8);
        root.append(&retry_card);
    }

    // 5. Sign out & Delete account actions
    let mut action_rows: Vec<gtk4::Widget> = Vec::new();

    let sign_out_btn = build_action_row(
        CrossPasteIcon::Logout,
        &ctrl.translate("account_sign_out"),
        false,
        !deleting_account,
        false,
        {
            let c = ctrl.clone();
            Box::new(move || c.account_sign_out())
        },
    );
    action_rows.push(sign_out_btn.upcast());

    if snapshot.can_delete_account {
        let delete_btn = build_action_row(
            CrossPasteIcon::Delete,
            &ctrl.translate("account_delete"),
            true,
            !deleting_account,
            deleting_account,
            {
                let c = ctrl.clone();
                Box::new(move || {
                    c.stores.account.borrow_mut().clear_delete_account_error();
                    let title = c.translate("account_delete_confirm_title");
                    let body = c.translate("account_delete_confirm_message");
                    let cancel_label = c.translate("cancel");
                    let confirm_label = c.translate("account_delete");
                    let c_confirm = c.clone();
                    c.open_confirm_modal(
                        title,
                        body,
                        cancel_label,
                        confirm_label,
                        true,
                        Rc::new(move || c_confirm.spawn_account_delete()),
                    );
                })
            },
        );
        action_rows.push(delete_btn.upcast());
    }

    let actions_card = setting_section_card(action_rows, 16);
    actions_card.set_margin_top(14);
    root.append(&actions_card);

    if let Some(err) = delete_account_error
        && !err.is_empty()
    {
        let err_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(&err)));
        err_lbl.add_css_class("cp-pairing-error-lbl");
        err_lbl.set_xalign(0.0);
        err_lbl.set_wrap(true);
        err_lbl.set_margin_start(8);
        err_lbl.set_margin_end(8);
        err_lbl.set_margin_top(4);
        root.append(&err_lbl);
    }

    root.upcast()
}

fn build_identity_row(
    ctrl: &Rc<MainWindowController>,
    identity: &AccountIdentityViewModel,
    badge_color: crosspaste_ui_core::IconColorPair,
) -> gtk4::Widget {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    row.set_margin_start(16);
    row.set_margin_end(16);
    row.set_margin_top(12);
    row.set_margin_bottom(12);

    row.append(&icon_badge_sized(CrossPasteIcon::Mail, badge_color, true));

    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    col.set_valign(gtk4::Align::Center);
    col.set_hexpand(true);

    let provider_lbl = gtk4::Label::new(Some(&localized_provider_name(ctrl, &identity.provider)));
    provider_lbl.add_css_class("cp-row-title");
    provider_lbl.set_xalign(0.0);
    col.append(&provider_lbl);

    if let Some(email) = identity.email.as_deref()
        && !email.is_empty()
    {
        let email_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(email)));
        email_lbl.add_css_class("cp-row-subtitle");
        email_lbl.set_xalign(0.0);
        email_lbl.set_selectable(true);
        email_lbl.set_wrap(true);
        col.append(&email_lbl);
    }

    row.append(&col);
    row.upcast()
}

fn build_cloud_sync_alert_banner(
    ctrl: &Rc<MainWindowController>,
    snapshot: &crosspaste_ui_core::AccountSnapshot,
    alert: &CloudSyncAlertViewModel,
) -> gtk4::Widget {
    let banner = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    banner.add_css_class("cp-inline-alert");
    banner.add_css_class(match alert.kind {
        CloudSyncAlertKind::QuotaExceeded => "cp-inline-alert-error",
        CloudSyncAlertKind::SubscriptionRequired => "cp-inline-alert-warn",
    });
    banner.add_css_class("cp-cloud-alert-banner");
    banner.set_margin_top(6);

    let icon = icon_image(CrossPasteIcon::WarningFilled, 18);
    icon.add_css_class("cp-inline-alert-icon");
    icon.set_valign(gtk4::Align::Start);
    icon.set_margin_top(2);
    banner.append(&icon);

    let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    text_col.set_hexpand(true);

    let title_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(
        &ctrl.translate(&alert.i18n_key),
    )));
    title_lbl.add_css_class("cp-inline-alert-title");
    title_lbl.set_xalign(0.0);
    title_lbl.set_wrap(true);
    text_col.append(&title_lbl);

    if let Some(detail) = alert
        .detail_message
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let detail_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(detail)));
        detail_lbl.add_css_class("cp-inline-alert-message");
        detail_lbl.set_xalign(0.0);
        detail_lbl.set_wrap(true);
        text_col.append(&detail_lbl);
    }

    if let (Some(action_key), Some(url)) = (
        snapshot.subscription_action_i18n_key.as_deref(),
        CrossPasteWebUrl::cloud_subscription_url(ctrl.stores.locale.borrow().locale_code()),
    ) {
        let action_btn = gtk4::Button::with_label(&ctrl.translate(action_key));
        action_btn.add_css_class("cp-cloud-alert-cta");
        action_btn.set_halign(gtk4::Align::Start);
        let c = ctrl.clone();
        action_btn.connect_clicked(move |_| {
            (c.callbacks.on_open_external)(&url);
        });
        text_col.append(&action_btn);
    }

    banner.append(&text_col);

    let dismiss_btn = gtk4::Button::new();
    dismiss_btn.add_css_class("cp-inline-alert-dismiss");
    dismiss_btn.set_valign(gtk4::Align::Start);
    dismiss_btn.set_tooltip_text(Some(&ctrl.translate("close")));
    dismiss_btn.set_child(Some(&icon_image(CrossPasteIcon::Close, 16)));
    {
        let c = ctrl.clone();
        dismiss_btn.connect_clicked(move |_| c.account_dismiss_cloud_sync_alert());
    }
    banner.append(&dismiss_btn);

    banner.upcast()
}

fn build_cloud_plan_row(
    ctrl: &Rc<MainWindowController>,
    snapshot: &crosspaste_ui_core::AccountSnapshot,
    badge_color: crosspaste_ui_core::IconColorPair,
) -> gtk4::Widget {
    let outer = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    outer.set_margin_start(16);
    outer.set_margin_end(16);
    outer.set_margin_top(12);
    outer.set_margin_bottom(12);

    // Header: Plan icon + name + remaining days / subtitle + Upgrade / Manage CTA button
    let top_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    top_row.append(&icon_badge_sized(CrossPasteIcon::Cloud, badge_color, true));

    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    col.set_valign(gtk4::Align::Center);
    col.set_hexpand(true);

    let plan_lbl = gtk4::Label::new(Some(&ctrl.translate(&snapshot.plan_i18n_key)));
    plan_lbl.add_css_class("cp-row-title");
    plan_lbl.set_xalign(0.0);
    col.append(&plan_lbl);

    let plan_subtitle = cloud_plan_subtitle(ctrl, snapshot);
    if !plan_subtitle.is_empty() {
        let sub_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(&plan_subtitle)));
        sub_lbl.add_css_class("cp-row-subtitle");
        sub_lbl.set_xalign(0.0);
        sub_lbl.set_wrap(true);
        col.append(&sub_lbl);
    }
    top_row.append(&col);

    if let (Some(action_key), Some(url)) = (
        snapshot.subscription_action_i18n_key.as_deref(),
        CrossPasteWebUrl::cloud_subscription_url(ctrl.stores.locale.borrow().locale_code()),
    ) {
        let cta_btn = gtk4::Button::with_label(&ctrl.translate(action_key));
        cta_btn.add_css_class(if snapshot.has_cloud_entitlement {
            "cp-tonal-btn"
        } else {
            "cp-primary-btn"
        });
        cta_btn.set_valign(gtk4::Align::Center);
        let c = ctrl.clone();
        cta_btn.connect_clicked(move |_| {
            (c.callbacks.on_open_external)(&url);
        });
        top_row.append(&cta_btn);
    }

    outer.append(&top_row);

    // Real-time sync link status row
    outer.append(&row_divider(0));
    let link_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    link_row.set_valign(gtk4::Align::Center);
    let link_title = gtk4::Label::new(Some(&ctrl.translate("cloud_sync_link_status")));
    link_title.add_css_class("cp-row-subtitle");
    link_title.set_xalign(0.0);
    link_title.set_hexpand(true);
    link_row.append(&link_title);

    let link_pill = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    link_pill.add_css_class("cp-cloud-link-pill");
    let (pill_class, dot_class) = match snapshot.cloud_sync_link_status {
        CloudSyncLinkStatus::Connected => ("cp-status-success", "cp-status-dot-online"),
        CloudSyncLinkStatus::Reconnecting => ("cp-status-warn", "cp-status-dot-warn"),
        CloudSyncLinkStatus::FallbackToLan => ("cp-status-info", "cp-status-dot-info"),
        CloudSyncLinkStatus::Inactive => ("cp-status-neutral", "cp-status-dot-offline"),
    };
    link_pill.add_css_class(pill_class);
    link_pill.set_valign(gtk4::Align::Center);

    let dot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    dot.add_css_class(dot_class);
    dot.set_valign(gtk4::Align::Center);
    link_pill.append(&dot);

    let status_lbl = gtk4::Label::new(Some(
        &ctrl.translate(&snapshot.cloud_sync_link_status_i18n_key),
    ));
    status_lbl.set_single_line_mode(true);
    link_pill.append(&status_lbl);
    link_row.append(&link_pill);
    outer.append(&link_row);

    // Cloud storage usage dashboard & history retention
    if snapshot.quota_storage_bytes > 0 {
        outer.append(&row_divider(0));
        let storage_col = gtk4::Box::new(gtk4::Orientation::Vertical, 6);

        let storage_header = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let storage_lbl = gtk4::Label::new(Some(&ctrl.translate("account_cloud_storage")));
        storage_lbl.add_css_class("cp-row-subtitle");
        storage_lbl.set_xalign(0.0);
        storage_lbl.set_hexpand(true);
        storage_header.append(&storage_lbl);

        if let Some(usage) = snapshot.storage_usage_label.as_deref()
            && !usage.is_empty()
        {
            let usage_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(usage)));
            usage_lbl.add_css_class("cp-row-subtitle");
            usage_lbl.set_valign(gtk4::Align::Center);
            storage_header.append(&usage_lbl);
        }
        storage_col.append(&storage_header);

        let ratio = snapshot.storage_usage_ratio.clamp(0.0, 1.0);
        let bar = gtk4::ProgressBar::new();
        bar.add_css_class("cp-account-storage-bar");
        if ratio >= 0.95 {
            bar.add_css_class("cp-error");
        } else if ratio >= 0.80 {
            bar.add_css_class("cp-warn");
        }
        bar.set_fraction(ratio);
        storage_col.append(&bar);

        if snapshot.quota_retention_days > 0 {
            let days_str = snapshot.quota_retention_days.to_string();
            let retention_lbl = gtk4::Label::new(Some(&ctrl.translate_arg(
                "account_cloud_retention_days",
                "days",
                &days_str,
            )));
            retention_lbl.add_css_class("cp-muted");
            retention_lbl.set_xalign(0.0);
            storage_col.append(&retention_lbl);
        }

        outer.append(&storage_col);
    }

    outer.upcast()
}

fn cloud_plan_subtitle(
    ctrl: &MainWindowController,
    snapshot: &crosspaste_ui_core::AccountSnapshot,
) -> String {
    if !snapshot.has_cloud_entitlement {
        return ctrl.translate("account_cloud_free_desc");
    }
    if snapshot.plan == AccountCloudPlan::CloudLifetime {
        return ctrl.translate("account_cloud_lifetime_active");
    }
    let mut parts = Vec::new();
    if let Some(days) = snapshot.entitlement_remaining_days {
        parts.push(ctrl.translate_arg("account_cloud_days_remaining", "days", &days.to_string()));
    }
    if let Some(date) = snapshot
        .entitlement_ends_at_date
        .as_deref()
        .filter(|d| !d.is_empty())
    {
        parts.push(ctrl.translate_arg("account_cloud_active_until", "date", date));
    }
    parts.join(" · ")
}

fn build_cloud_sync_settings_card(
    ctrl: &Rc<MainWindowController>,
    snapshot: &crosspaste_ui_core::AccountSnapshot,
    settings: &SettingsSnapshot,
    palette: &crosspaste_ui_core::ThemePalette,
) -> gtk4::Widget {
    let entitled = snapshot.has_cloud_entitlement;
    let cloud_active = entitled && settings.enable_cloud_sync;
    let cloud_send_active = cloud_active && settings.cloud_allow_send;
    let cloud_receive_active = cloud_active && settings.cloud_allow_receive;
    let opts = SettingRowOptions {
        is_small: true,
        subtitle_max_lines: 2,
        ..SettingRowOptions::small()
    };

    let mut rows: Vec<gtk4::Widget> = Vec::with_capacity(6);

    // 1. Master Cloud Clipboard Sync switch
    {
        let c = ctrl.clone();
        rows.push(setting_switch_item_with_options(
            Some((CrossPasteIcon::Cloud, palette.icon_colors.blue)),
            &ctrl.translate("cloud_sync_enable"),
            Some(&ctrl.translate("cloud_sync_enable_desc")),
            settings.enable_cloud_sync,
            entitled,
            opts,
            Box::new(move |v| {
                c.update_settings_patch(SettingsPatch {
                    enable_cloud_sync: Some(v),
                    ..Default::default()
                });
            }),
        ));
    }

    // 2. Allow send to cloud
    {
        let c = ctrl.clone();
        rows.push(setting_switch_item_with_options(
            Some((CrossPasteIcon::ArrowForward, palette.icon_colors.blue)),
            &ctrl.translate("cloud_allow_send"),
            Some(&ctrl.translate("cloud_allow_send_desc")),
            settings.cloud_allow_send,
            cloud_active,
            opts,
            Box::new(move |v| {
                c.update_settings_patch(SettingsPatch {
                    cloud_allow_send: Some(v),
                    ..Default::default()
                });
            }),
        ));
    }

    // 3. Allow receive from cloud
    {
        let c = ctrl.clone();
        rows.push(setting_switch_item_with_options(
            Some((CrossPasteIcon::ArrowBack, palette.icon_colors.green)),
            &ctrl.translate("cloud_allow_receive"),
            Some(&ctrl.translate("cloud_allow_receive_desc")),
            settings.cloud_allow_receive,
            cloud_active,
            opts,
            Box::new(move |v| {
                c.update_settings_patch(SettingsPatch {
                    cloud_allow_receive: Some(v),
                    ..Default::default()
                });
            }),
        ));
    }

    // 4. Always back up to cloud history
    {
        let c = ctrl.clone();
        rows.push(setting_switch_item_with_options(
            Some((CrossPasteIcon::Archive, palette.icon_colors.indigo)),
            &ctrl.translate("cloud_sync_always_backup"),
            Some(&ctrl.translate("cloud_sync_always_backup_desc")),
            settings.enable_cloud_history_backup,
            cloud_send_active,
            opts,
            Box::new(move |v| {
                c.update_settings_patch(SettingsPatch {
                    enable_cloud_history_backup: Some(v),
                    ..Default::default()
                });
            }),
        ));
    }

    // 5. Auto-download original images
    {
        let c = ctrl.clone();
        rows.push(setting_switch_item_with_options(
            Some((CrossPasteIcon::Image, palette.icon_colors.green)),
            &ctrl.translate("cloud_sync_auto_download_original"),
            Some(&ctrl.translate("cloud_sync_auto_download_original_desc")),
            settings.auto_download_cloud_original_image,
            cloud_receive_active,
            opts,
            Box::new(move |v| {
                c.update_settings_patch(SettingsPatch {
                    auto_download_cloud_original_image: Some(v),
                    ..Default::default()
                });
            }),
        ));
    }

    // 6. Auto-upload max size (1..=100 MB)
    {
        let c = ctrl.clone();
        let initial_mib = settings.cloud_auto_upload_max_size_mib.clamp(
            MIN_CLOUD_AUTO_UPLOAD_MAX_SIZE_MIB,
            MAX_CLOUD_AUTO_UPLOAD_MAX_SIZE_MIB,
        );
        let (counter, handle) = setting_counter_control(
            initial_mib,
            MIN_CLOUD_AUTO_UPLOAD_MAX_SIZE_MIB,
            Some(MAX_CLOUD_AUTO_UPLOAD_MAX_SIZE_MIB),
            1,
            "MB",
            cloud_send_active,
            Rc::new(move |v| {
                let clamped = v.clamp(
                    MIN_CLOUD_AUTO_UPLOAD_MAX_SIZE_MIB,
                    MAX_CLOUD_AUTO_UPLOAD_MAX_SIZE_MIB,
                );
                c.update_settings_patch(SettingsPatch {
                    cloud_auto_upload_max_size_mib: Some(clamped),
                    ..Default::default()
                });
            }),
        );
        ctrl.register_account_counters(ActiveAccountCounters {
            cloud_auto_upload_max_size: handle,
        });
        let row = setting_list_item_with_options(
            Some((CrossPasteIcon::Upload, palette.icon_colors.amber)),
            &ctrl.translate("cloud_sync_auto_upload_max_size"),
            Some(&ctrl.translate("cloud_sync_auto_upload_max_size_desc")),
            Some(counter.upcast()),
            false,
            opts,
            None,
        );
        if !cloud_send_active {
            row.set_opacity(0.60);
        }
        rows.push(row);
    }

    setting_section_card(rows, DIVIDER_INSET_NORMAL).upcast()
}

fn build_device_row(
    ctrl: &Rc<MainWindowController>,
    device: &AccountDeviceViewModel,
    refreshing: bool,
    removing_device_id: Option<&str>,
    deleting_account: bool,
) -> gtk4::Widget {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    row.set_margin_start(16);
    row.set_margin_end(16);
    row.set_margin_top(10);
    row.set_margin_bottom(10);

    let icon_wrap = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    icon_wrap.add_css_class("cp-account-device-badge");
    icon_wrap.set_size_request(32, 32);
    icon_wrap.set_halign(gtk4::Align::Center);
    icon_wrap.set_valign(gtk4::Align::Center);
    let icon = icon_image(platform_icon(device.platform_kind), 18);
    icon.set_halign(gtk4::Align::Center);
    icon.set_valign(gtk4::Align::Center);
    icon.set_hexpand(true);
    icon_wrap.append(&icon);
    row.append(&icon_wrap);

    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    col.set_valign(gtk4::Align::Center);
    col.set_hexpand(true);

    let name_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(&device.name)));
    name_lbl.add_css_class("cp-row-title");
    name_lbl.set_xalign(0.0);
    name_lbl.set_ellipsize(pango::EllipsizeMode::End);
    col.append(&name_lbl);

    let subtitle_lbl = gtk4::Label::new(Some(&device_subtitle(ctrl, device)));
    subtitle_lbl.add_css_class("cp-row-subtitle");
    subtitle_lbl.set_xalign(0.0);
    subtitle_lbl.set_ellipsize(pango::EllipsizeMode::End);
    col.append(&subtitle_lbl);

    row.append(&col);

    if device.can_remove && !device.is_current {
        if removing_device_id == Some(device.device_id.as_str()) {
            let spinner = gtk4::Spinner::new();
            spinner.set_spinning(true);
            spinner.set_valign(gtk4::Align::Center);
            row.append(&spinner);
        } else {
            let remove_btn = gtk4::Button::with_label(&ctrl.translate("remove"));
            remove_btn.add_css_class("cp-account-remove-btn");
            remove_btn.set_valign(gtk4::Align::Center);
            remove_btn
                .set_sensitive(removing_device_id.is_none() && !deleting_account && !refreshing);
            let c = ctrl.clone();
            let device_id = device.device_id.clone();
            remove_btn.connect_clicked(move |_| {
                c.stores.account.borrow_mut().clear_remove_device_error();
                let title = c.translate("account_device_remove_confirm_title");
                let body = c.translate("account_device_remove_confirm_message");
                let cancel_label = c.translate("cancel");
                let confirm_label = c.translate("remove");
                let c_confirm = c.clone();
                let id_confirm = device_id.clone();
                c.open_confirm_modal(
                    title,
                    body,
                    cancel_label,
                    confirm_label,
                    true,
                    Rc::new(move || c_confirm.spawn_account_remove_device(id_confirm.clone())),
                );
            });
            row.append(&remove_btn);
        }
    }

    row.upcast()
}

fn build_action_row(
    icon: CrossPasteIcon,
    title: &str,
    destructive: bool,
    sensitive: bool,
    loading: bool,
    on_click: Box<dyn Fn()>,
) -> gtk4::Button {
    let btn = gtk4::Button::new();
    btn.add_css_class("cp-account-action-row");
    if destructive {
        btn.add_css_class("cp-destructive");
    }
    btn.set_sensitive(sensitive);

    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    row.set_valign(gtk4::Align::Center);
    row.append(&icon_image(icon, 18));

    let lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(title)));
    lbl.set_xalign(0.0);
    lbl.set_hexpand(true);
    row.append(&lbl);

    if loading {
        let spinner = gtk4::Spinner::new();
        spinner.set_spinning(true);
        row.append(&spinner);
    }

    btn.set_child(Some(&row));
    btn.connect_clicked(move |_| on_click());
    btn
}

fn device_subtitle(ctrl: &MainWindowController, device: &AccountDeviceViewModel) -> String {
    let mut parts = vec![device.platform_display_name.clone()];
    if device.is_current {
        parts.push(ctrl.translate("this_device"));
    }
    if device.is_owner {
        parts.push(ctrl.translate("account_device_owner"));
    }
    parts.join(" · ")
}

fn localized_provider_name(ctrl: &MainWindowController, provider: &str) -> String {
    match provider.to_ascii_lowercase().as_str() {
        "apple" => "Apple".to_owned(),
        "google" => "Google".to_owned(),
        "email" => ctrl.translate("account_provider_email"),
        _ => provider.to_owned(),
    }
}

// ============================================================================
// Two-Step Email Verification Sign-In Modal (`ActiveAppModal::AccountSignIn`)
// ============================================================================

/// Live widget handle allowing the Account Sign-In modal to sync busy/error/countdown/OTP-box
/// updates in place without rebuilding the widget tree or stealing keyboard focus.
pub struct ActiveAccountSignInModal {
    step_rendered: Cell<AccountEmailSignInStep>,
    email_entry: glib::WeakRef<gtk4::Entry>,
    send_btn: glib::WeakRef<gtk4::Button>,
    send_label: glib::WeakRef<gtk4::Label>,
    send_spinner: glib::WeakRef<gtk4::Spinner>,
    code_subtitle: glib::WeakRef<gtk4::Label>,
    code_row: glib::WeakRef<gtk4::Box>,
    code_boxes: [glib::WeakRef<gtk4::Box>; 6],
    code_labels: [glib::WeakRef<gtk4::Label>; 6],
    code_carets: [glib::WeakRef<gtk4::Box>; 6],
    code_focused: Rc<Cell<bool>>,
    change_email_btn: glib::WeakRef<gtk4::Button>,
    resend_btn: glib::WeakRef<gtk4::Button>,
    verify_btn: glib::WeakRef<gtk4::Button>,
    verify_label: glib::WeakRef<gtk4::Label>,
    verify_spinner: glib::WeakRef<gtk4::Spinner>,
    error_lbl: glib::WeakRef<gtk4::Label>,
    suppress_email_change: Rc<Cell<bool>>,
}

impl ActiveAccountSignInModal {
    pub fn sync(&self, ctrl: &Rc<MainWindowController>) -> bool {
        let (
            step,
            email_input,
            email_valid,
            normalized_email,
            code_input,
            code_complete,
            busy,
            error,
            resend_remaining,
        ) = {
            let store = ctrl.stores.account.borrow();
            (
                store.email_step(),
                store.email_input().to_owned(),
                store.is_email_input_valid(),
                store.normalized_email().to_owned(),
                store.code_input().to_owned(),
                store.is_code_input_complete(),
                store.is_sign_in_busy(),
                store.sign_in_error().map(ToOwned::to_owned),
                store.resend_remaining_seconds(),
            )
        };

        if step != self.step_rendered.get() {
            return false;
        }

        if let Some(err_lbl) = self.error_lbl.upgrade() {
            if let Some(msg) = error.as_deref()
                && !msg.is_empty()
            {
                err_lbl.set_text(&sanitize_for_gtk_label(msg));
                err_lbl.set_visible(true);
            } else {
                err_lbl.set_text("");
                err_lbl.set_visible(false);
            }
        }

        match step {
            AccountEmailSignInStep::EmailInput => {
                if let Some(entry) = self.email_entry.upgrade() {
                    if entry.text().as_str() != email_input {
                        self.suppress_email_change.set(true);
                        entry.set_text(&email_input);
                        self.suppress_email_change.set(false);
                    }
                    entry.set_sensitive(!busy);
                }
                if let Some(btn) = self.send_btn.upgrade() {
                    btn.set_sensitive(email_valid && !busy);
                }
                if let Some(lbl) = self.send_label.upgrade() {
                    lbl.set_opacity(if busy { 0.0 } else { 1.0 });
                }
                if let Some(spin) = self.send_spinner.upgrade() {
                    spin.set_visible(busy);
                    spin.set_spinning(busy);
                }
            }
            AccountEmailSignInStep::CodeInput => {
                if let Some(sub) = self.code_subtitle.upgrade() {
                    sub.set_text(&ctrl.translate_arg(
                        "account_email_code_sent_to",
                        "email",
                        &normalized_email,
                    ));
                }
                let has_error = error.as_deref().is_some_and(|s| !s.is_empty());
                let focused = self.code_focused.get();
                let chars: Vec<char> = code_input.chars().collect();
                let active_idx = chars.len().min(5);
                if let Some(row) = self.code_row.upgrade() {
                    if busy {
                        row.add_css_class("cp-locked");
                    } else {
                        row.remove_css_class("cp-locked");
                    }
                }
                for idx in 0..6 {
                    let ch = chars.get(idx).copied();
                    let is_active = focused && !busy && idx == active_idx;
                    if let Some(box_w) = self.code_boxes[idx].upgrade() {
                        if has_error {
                            box_w.add_css_class("cp-error");
                            box_w.remove_css_class("cp-active");
                        } else {
                            box_w.remove_css_class("cp-error");
                            if is_active {
                                box_w.add_css_class("cp-active");
                            } else {
                                box_w.remove_css_class("cp-active");
                            }
                        }
                    }
                    if let Some(lbl) = self.code_labels[idx].upgrade() {
                        if let Some(c) = ch {
                            lbl.set_text(&c.to_string());
                        } else {
                            lbl.set_text("");
                        }
                    }
                    if let Some(caret) = self.code_carets[idx].upgrade() {
                        caret.set_visible(is_active && ch.is_none() && !has_error);
                    }
                }

                if let Some(btn) = self.change_email_btn.upgrade() {
                    btn.set_sensitive(!busy);
                }
                if let Some(btn) = self.resend_btn.upgrade() {
                    let label = if resend_remaining > 0 {
                        ctrl.translate_arg(
                            "account_email_resend_countdown",
                            "seconds",
                            &resend_remaining.to_string(),
                        )
                    } else {
                        ctrl.translate("account_email_resend_code")
                    };
                    btn.set_label(&label);
                    btn.set_sensitive(!busy && resend_remaining == 0);
                }
                if let Some(btn) = self.verify_btn.upgrade() {
                    btn.set_sensitive(code_complete && !busy);
                }
                if let Some(lbl) = self.verify_label.upgrade() {
                    lbl.set_opacity(if busy { 0.0 } else { 1.0 });
                }
                if let Some(spin) = self.verify_spinner.upgrade() {
                    spin.set_visible(busy);
                    spin.set_spinning(busy);
                }
            }
        }
        true
    }
}

pub fn build_account_sign_in_modal(
    ctrl: &Rc<MainWindowController>,
) -> (gtk4::Widget, Rc<ActiveAccountSignInModal>) {
    let step = ctrl.stores.account.borrow().email_step();
    let palette = ctrl.palette.get();

    let stack = gtk4::Box::new(gtk4::Orientation::Vertical, 14);

    // Top chrome row: optional Back + Close
    let top_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    if step == AccountEmailSignInStep::CodeInput {
        let back_btn = gtk4::Button::new();
        back_btn.add_css_class("cp-main-icon-btn");
        back_btn.set_tooltip_text(Some(&ctrl.translate("back")));
        back_btn.set_child(Some(&icon_image(CrossPasteIcon::ArrowBack, 18)));
        {
            let c = ctrl.clone();
            back_btn.connect_clicked(move |_| c.account_back_to_email_input());
        }
        top_bar.append(&back_btn);
    }

    let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    top_bar.append(&spacer);

    let close_btn = gtk4::Button::new();
    close_btn.add_css_class("cp-main-icon-btn");
    close_btn.set_tooltip_text(Some(&ctrl.translate("close")));
    close_btn.set_child(Some(&icon_image(CrossPasteIcon::Close, 18)));
    {
        let c = ctrl.clone();
        close_btn.connect_clicked(move |_| c.close_account_sign_in_modal());
    }
    top_bar.append(&close_btn);
    stack.append(&top_bar);

    let suppress_email_change = Rc::new(Cell::new(false));
    let code_focused = Rc::new(Cell::new(false));
    let mut email_entry_ref = glib::WeakRef::new();
    let mut send_btn_ref = glib::WeakRef::new();
    let mut send_label_ref = glib::WeakRef::new();
    let mut send_spinner_ref = glib::WeakRef::new();
    let mut code_subtitle_ref = glib::WeakRef::new();
    let mut code_row_ref = glib::WeakRef::new();
    let mut code_boxes_vec = Vec::with_capacity(6);
    let mut code_labels_vec = Vec::with_capacity(6);
    let mut code_carets_vec = Vec::with_capacity(6);
    let mut change_email_btn_ref = glib::WeakRef::new();
    let mut resend_btn_ref = glib::WeakRef::new();
    let mut verify_btn_ref = glib::WeakRef::new();
    let mut verify_label_ref = glib::WeakRef::new();
    let mut verify_spinner_ref = glib::WeakRef::new();

    match step {
        AccountEmailSignInStep::EmailInput => {
            let title_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
            title_row.set_valign(gtk4::Align::Center);
            title_row.append(&icon_badge(
                CrossPasteIcon::Mail,
                palette.icon_colors.indigo,
            ));

            let title = gtk4::Label::new(Some(&ctrl.translate("account_email_sign_in_title")));
            title.add_css_class("cp-dialog-title-sm");
            title.set_xalign(0.0);
            title.set_wrap(true);
            title_row.append(&title);
            stack.append(&title_row);

            let desc = gtk4::Label::new(Some(&ctrl.translate("account_email_sign_in_message")));
            desc.add_css_class("cp-dialog-desc");
            desc.set_xalign(0.0);
            desc.set_wrap(true);
            stack.append(&desc);

            let entry = gtk4::Entry::new();
            entry.add_css_class("cp-dialog-entry");
            entry.set_placeholder_text(Some(&ctrl.translate("account_email_placeholder")));
            entry.set_text(ctrl.stores.account.borrow().email_input());
            {
                let c = ctrl.clone();
                let suppress = suppress_email_change.clone();
                entry.connect_changed(move |e| {
                    if suppress.get() {
                        return;
                    }
                    c.stores
                        .account
                        .borrow_mut()
                        .update_email_input(e.text().to_string());
                    c.sync_account_sign_in_modal();
                });
            }
            {
                let c = ctrl.clone();
                entry.connect_activate(move |_| {
                    let can_send = {
                        let store = c.stores.account.borrow();
                        store.is_email_input_valid() && !store.is_sign_in_busy()
                    };
                    if can_send {
                        c.spawn_account_send_email_code(false);
                    }
                });
            }
            stack.append(&entry);
            email_entry_ref = entry.downgrade();

            let (send_btn, send_lbl, send_spin) =
                build_loading_filled_button(&ctrl.translate("account_email_send_code"));
            {
                let c = ctrl.clone();
                send_btn.connect_clicked(move |_| c.spawn_account_send_email_code(false));
            }
            let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            actions.set_halign(gtk4::Align::End);
            actions.append(&send_btn);
            stack.append(&actions);

            send_btn_ref = send_btn.downgrade();
            send_label_ref = send_lbl.downgrade();
            send_spinner_ref = send_spin.downgrade();

            let entry_weak = entry.downgrade();
            glib::idle_add_local_once(move || {
                if let Some(e) = entry_weak.upgrade() {
                    e.grab_focus();
                }
            });
        }
        AccountEmailSignInStep::CodeInput => {
            let title = gtk4::Label::new(Some(&ctrl.translate("account_email_code_title")));
            title.add_css_class("cp-dialog-title-sm");
            title.set_xalign(0.0);
            title.set_wrap(true);
            stack.append(&title);

            let normalized = ctrl.stores.account.borrow().normalized_email().to_owned();
            let subtitle = gtk4::Label::new(Some(&ctrl.translate_arg(
                "account_email_code_sent_to",
                "email",
                &normalized,
            )));
            subtitle.add_css_class("cp-dialog-desc");
            subtitle.set_xalign(0.0);
            subtitle.set_wrap(true);
            stack.append(&subtitle);
            code_subtitle_ref = subtitle.downgrade();

            // Strictly LTR 6-box verification code row matching PairingV3 PIN input
            let code_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
            code_row.add_css_class("cp-pin-row");
            code_row.set_direction(gtk4::TextDirection::Ltr);
            code_row.set_hexpand(true);
            code_row.set_focusable(true);
            code_row.set_can_focus(true);
            code_row.set_cursor_from_name(Some("text"));

            for idx in 0..6 {
                if idx > 0 {
                    let gap = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
                    gap.set_hexpand(true);
                    code_row.append(&gap);
                }
                let digit_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
                digit_box.add_css_class("cp-pin-digit-box");
                digit_box.set_size_request(
                    TokenViewMetrics::DIGIT_BOX_WIDTH,
                    TokenViewMetrics::DIGIT_BOX_HEIGHT,
                );
                digit_box.set_valign(gtk4::Align::Center);

                let digit_overlay = gtk4::Overlay::new();
                digit_overlay.set_hexpand(true);
                digit_overlay.set_vexpand(true);

                let digit_lbl = gtk4::Label::new(None);
                digit_lbl.add_css_class("cp-pin-digit-lbl");
                digit_lbl.set_halign(gtk4::Align::Center);
                digit_lbl.set_valign(gtk4::Align::Center);
                digit_overlay.set_child(Some(&digit_lbl));

                let caret = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
                caret.add_css_class("cp-pin-caret");
                caret.set_size_request(2, 24);
                caret.set_halign(gtk4::Align::Center);
                caret.set_valign(gtk4::Align::Center);
                caret.set_can_target(false);
                caret.set_visible(false);
                digit_overlay.add_overlay(&caret);

                digit_box.append(&digit_overlay);
                code_row.append(&digit_box);

                code_boxes_vec.push(digit_box.downgrade());
                code_labels_vec.push(digit_lbl.downgrade());
                code_carets_vec.push(caret.downgrade());
            }
            stack.append(&code_row);
            code_row_ref = code_row.downgrade();

            // Click focuses code row
            {
                let row_w = code_row.downgrade();
                let click = gtk4::GestureClick::new();
                click.set_button(1);
                click.connect_pressed(move |g, _, _, _| {
                    g.set_state(gtk4::EventSequenceState::Claimed);
                    if let Some(row) = row_w.upgrade() {
                        row.grab_focus();
                    }
                });
                code_row.add_controller(click);
            }

            // Focus tracking for active box highlight
            {
                let focus = gtk4::EventControllerFocus::new();
                let f_in = code_focused.clone();
                let c_in = Rc::downgrade(ctrl);
                focus.connect_enter(move |_| {
                    f_in.set(true);
                    if let Some(ctrl) = c_in.upgrade() {
                        ctrl.sync_account_sign_in_modal();
                    }
                });
                let f_out = code_focused.clone();
                let c_out = Rc::downgrade(ctrl);
                focus.connect_leave(move |_| {
                    f_out.set(false);
                    if let Some(ctrl) = c_out.upgrade() {
                        ctrl.sync_account_sign_in_modal();
                    }
                });
                code_row.add_controller(focus);
            }

            // Keyboard input (digits, BackSpace, Ctrl+V paste, Enter, Escape)
            {
                let key_ctrl = gtk4::EventControllerKey::new();
                let c = Rc::downgrade(ctrl);
                key_ctrl.connect_key_pressed(move |_, key, _, modifiers| {
                    let Some(ctrl) = c.upgrade() else {
                        return glib::Propagation::Proceed;
                    };
                    if key == gdk::Key::Escape {
                        ctrl.close_account_sign_in_modal();
                        return glib::Propagation::Stop;
                    }
                    if ctrl.stores.account.borrow().is_sign_in_busy() {
                        return glib::Propagation::Proceed;
                    }
                    let digit_str = match key {
                        gdk::Key::_0 | gdk::Key::KP_0 => Some("0".to_owned()),
                        gdk::Key::_1 | gdk::Key::KP_1 => Some("1".to_owned()),
                        gdk::Key::_2 | gdk::Key::KP_2 => Some("2".to_owned()),
                        gdk::Key::_3 | gdk::Key::KP_3 => Some("3".to_owned()),
                        gdk::Key::_4 | gdk::Key::KP_4 => Some("4".to_owned()),
                        gdk::Key::_5 | gdk::Key::KP_5 => Some("5".to_owned()),
                        gdk::Key::_6 | gdk::Key::KP_6 => Some("6".to_owned()),
                        gdk::Key::_7 | gdk::Key::KP_7 => Some("7".to_owned()),
                        gdk::Key::_8 | gdk::Key::KP_8 => Some("8".to_owned()),
                        gdk::Key::_9 | gdk::Key::KP_9 => Some("9".to_owned()),
                        _ => key
                            .to_unicode()
                            .map(|ch| account_sanitize_email_code(&ch.to_string()))
                            .filter(|s| !s.is_empty()),
                    };
                    if let Some(digits) = digit_str {
                        let mut next = ctrl.stores.account.borrow().code_input().to_owned();
                        if next.len() < 6 {
                            next.push_str(&digits);
                            ctrl.account_update_code_input(&next);
                        }
                        return glib::Propagation::Stop;
                    }
                    if key == gdk::Key::BackSpace {
                        let mut next = ctrl.stores.account.borrow().code_input().to_owned();
                        if next.pop().is_some() {
                            ctrl.account_update_code_input(&next);
                        }
                        return glib::Propagation::Stop;
                    }
                    if matches!(key, gdk::Key::Return | gdk::Key::KP_Enter) {
                        if ctrl.stores.account.borrow().is_code_input_complete() {
                            ctrl.spawn_account_verify_email_code();
                        }
                        return glib::Propagation::Stop;
                    }
                    let is_paste = (modifiers.contains(gdk::ModifierType::CONTROL_MASK)
                        && matches!(key, gdk::Key::v | gdk::Key::V))
                        || (modifiers.contains(gdk::ModifierType::SHIFT_MASK)
                            && key == gdk::Key::Insert);
                    if is_paste && let Some(display) = gdk::Display::default() {
                        let c_p = Rc::downgrade(&ctrl);
                        display.clipboard().read_text_async(
                            gtk4::gio::Cancellable::NONE,
                            move |res| {
                                if let Ok(Some(text)) = res
                                    && let Some(ctrl) = c_p.upgrade()
                                    && !ctrl.stores.account.borrow().is_sign_in_busy()
                                {
                                    let digits = account_sanitize_email_code(text.as_str());
                                    if !digits.is_empty() {
                                        ctrl.account_update_code_input(&digits);
                                    }
                                }
                            },
                        );
                        return glib::Propagation::Stop;
                    }
                    glib::Propagation::Proceed
                });
                code_row.add_controller(key_ctrl);
            }

            // Links row: Change email + Resend code / countdown
            let links_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            let change_btn = gtk4::Button::with_label(&ctrl.translate("account_email_change"));
            change_btn.add_css_class("cp-notif-header-btn");
            {
                let c = ctrl.clone();
                change_btn.connect_clicked(move |_| c.account_back_to_email_input());
            }
            links_row.append(&change_btn);
            change_email_btn_ref = change_btn.downgrade();

            let link_spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
            link_spacer.set_hexpand(true);
            links_row.append(&link_spacer);

            let resend_btn = gtk4::Button::with_label(&ctrl.translate("account_email_resend_code"));
            resend_btn.add_css_class("cp-notif-header-btn");
            {
                let c = ctrl.clone();
                resend_btn.connect_clicked(move |_| c.spawn_account_send_email_code(true));
            }
            links_row.append(&resend_btn);
            resend_btn_ref = resend_btn.downgrade();
            stack.append(&links_row);

            let (verify_btn, verify_lbl, verify_spin) =
                build_loading_filled_button(&ctrl.translate("account_sign_in"));
            {
                let c = ctrl.clone();
                verify_btn.connect_clicked(move |_| c.spawn_account_verify_email_code());
            }
            let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            actions.set_halign(gtk4::Align::End);
            actions.append(&verify_btn);
            stack.append(&actions);

            verify_btn_ref = verify_btn.downgrade();
            verify_label_ref = verify_lbl.downgrade();
            verify_spinner_ref = verify_spin.downgrade();

            let row_weak = code_row.downgrade();
            glib::idle_add_local_once(move || {
                if let Some(row) = row_weak.upgrade() {
                    row.grab_focus();
                }
            });
        }
    }

    let error_lbl = gtk4::Label::new(None);
    error_lbl.add_css_class("cp-pairing-error-lbl");
    error_lbl.set_xalign(0.0);
    error_lbl.set_wrap(true);
    error_lbl.set_visible(false);
    stack.append(&error_lbl);

    while code_boxes_vec.len() < 6 {
        code_boxes_vec.push(glib::WeakRef::new());
        code_labels_vec.push(glib::WeakRef::new());
        code_carets_vec.push(glib::WeakRef::new());
    }

    let handle = Rc::new(ActiveAccountSignInModal {
        step_rendered: Cell::new(step),
        email_entry: email_entry_ref,
        send_btn: send_btn_ref,
        send_label: send_label_ref,
        send_spinner: send_spinner_ref,
        code_subtitle: code_subtitle_ref,
        code_row: code_row_ref,
        code_boxes: code_boxes_vec.try_into().expect("exact 6 boxes"),
        code_labels: code_labels_vec.try_into().expect("exact 6 labels"),
        code_carets: code_carets_vec.try_into().expect("exact 6 carets"),
        code_focused,
        change_email_btn: change_email_btn_ref,
        resend_btn: resend_btn_ref,
        verify_btn: verify_btn_ref,
        verify_label: verify_label_ref,
        verify_spinner: verify_spinner_ref,
        error_lbl: error_lbl.downgrade(),
        suppress_email_change,
    });
    handle.sync(ctrl);

    (
        wrap_centered_modal_card(stack.upcast_ref(), 380).upcast(),
        handle,
    )
}

fn build_loading_filled_button(title: &str) -> (gtk4::Button, gtk4::Label, gtk4::Spinner) {
    let btn = gtk4::Button::new();
    btn.add_css_class("cp-dialog-filled-btn");
    let overlay = gtk4::Overlay::new();
    let lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(title)));
    lbl.set_halign(gtk4::Align::Center);
    lbl.set_valign(gtk4::Align::Center);
    overlay.set_child(Some(&lbl));
    let spinner = gtk4::Spinner::new();
    spinner.add_css_class("cp-dialog-btn-spinner");
    spinner.set_halign(gtk4::Align::Center);
    spinner.set_valign(gtk4::Align::Center);
    spinner.set_visible(false);
    overlay.add_overlay(&spinner);
    btn.set_child(Some(&overlay));
    (btn, lbl, spinner)
}

// ============================================================================
// Removed-From-Account Notice Modal (`ActiveAppModal::AccountRemovedNotice`)
// ============================================================================

pub fn build_account_removed_notice_modal(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    let stack = gtk4::Box::new(gtk4::Orientation::Vertical, 16);

    let title = gtk4::Label::new(Some(&ctrl.translate("account_removed_title")));
    title.add_css_class("cp-dialog-title-sm");
    title.set_xalign(0.0);
    title.set_wrap(true);
    stack.append(&title);

    let body = gtk4::Label::new(Some(&ctrl.translate("account_removed_message")));
    body.add_css_class("cp-dialog-desc");
    body.set_xalign(0.0);
    body.set_wrap(true);
    stack.append(&body);

    let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    actions.set_halign(gtk4::Align::End);

    let close_btn = gtk4::Button::with_label(&ctrl.translate("close"));
    close_btn.add_css_class("cp-dialog-filled-btn");
    {
        let c = ctrl.clone();
        close_btn.connect_clicked(move |_| c.dismiss_account_removed_notice());
    }
    actions.append(&close_btn);
    stack.append(&actions);

    wrap_centered_modal_card(stack.upcast_ref(), 360).upcast()
}
