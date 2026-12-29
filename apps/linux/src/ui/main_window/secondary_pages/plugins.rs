//! Plugins list page and enable-plugin consent modal.

use super::*;

// ============================================================================
// Plugins Sub-Page (`PluginsContentView.kt` / macOS `PluginsExtensionView`
// / Windows `PluginsPageView`)
// ============================================================================

pub fn build_plugins_page(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    let palette = ctrl.palette.get();
    let snapshot = ctrl.stores.plugins.borrow().snapshot().cloned();
    let is_reloading = ctrl.stores.plugins.borrow().is_reloading();

    let dir_path = snapshot
        .as_ref()
        .map(|s| s.plugins_directory.clone())
        .filter(|p| !p.is_empty())
        .or_else(|| ctrl.plugins_directory())
        .unwrap_or_default();
    let dir_display = if dir_path.is_empty() {
        "—".to_owned()
    } else {
        dir_path.clone()
    };

    // Card 1: Plugin directory (full-row click with chevron) + Reload plugins (full-row click with spinner)
    let folder_row = {
        let open_local = ctrl.callbacks.on_open_local_path.clone();
        let dir_c = dir_path.clone();
        setting_list_item_with_options(
            Some((CrossPasteIcon::Folder, palette.icon_colors.amber)),
            &ctrl.translate("plugin_directory"),
            Some(&dir_display),
            None,
            true,
            SettingRowOptions::path_subtitle(),
            Some(Box::new(move || {
                if !dir_c.is_empty() {
                    open_local(&dir_c);
                }
            })),
        )
    };

    let reload_trailing: Option<gtk4::Widget> = if is_reloading {
        let sp = gtk4::Spinner::new();
        sp.set_size_request(16, 16);
        sp.set_valign(gtk4::Align::Center);
        sp.start();
        Some(sp.upcast())
    } else {
        None
    };
    let reload_row = {
        let c = ctrl.clone();
        setting_list_item(
            Some((CrossPasteIcon::Refresh, palette.icon_colors.blue)),
            &ctrl.translate("plugin_reload"),
            Some(&ctrl.translate("plugin_reload_desc")),
            reload_trailing,
            false,
            Some(Box::new(move || c.spawn_reload_plugins_with_catalog(true))),
        )
    };

    root.append(&setting_section_card(
        vec![folder_row, reload_row],
        DIVIDER_INSET_NORMAL,
    ));

    // Card 2: Installed plugins list
    root.append(&section_header(
        &ctrl.translate("installed_plugins"),
        16,
        None,
    ));
    let plugins = snapshot.map(|s| s.plugins).unwrap_or_default();
    if plugins.is_empty() {
        let empty_card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        empty_card.add_css_class("cp-setting-card");
        let lbl = gtk4::Label::new(Some(&ctrl.translate("no_plugins_found")));
        lbl.add_css_class("cp-plugins-empty-lbl");
        lbl.set_xalign(0.0);
        lbl.set_wrap(true);
        lbl.set_margin_top(16);
        lbl.set_margin_bottom(16);
        lbl.set_margin_start(16);
        lbl.set_margin_end(16);
        empty_card.append(&lbl);
        root.append(&empty_card);
    } else {
        let mut rows = Vec::with_capacity(plugins.len());
        for plugin in plugins {
            rows.push(build_plugin_row(ctrl, plugin));
        }
        root.append(&setting_section_card(rows, DIVIDER_INSET_NORMAL));
    }

    if let Some((header, card)) = build_crossmouse_official_plugin_section(ctrl) {
        root.append(&header);
        root.append(&card);
    }

    root.upcast()
}

fn build_service_action_button(
    icon: CrossPasteIcon,
    tooltip: &str,
    on_click: Box<dyn Fn()>,
) -> gtk4::Button {
    let btn = gtk4::Button::new();
    btn.add_css_class("cp-plugin-action-btn");
    btn.set_valign(gtk4::Align::Center);
    btn.set_tooltip_text(Some(tooltip));
    btn.update_property(&[gtk4::accessible::Property::Label(tooltip)]);
    let img = icon_image(icon, 16);
    btn.set_child(Some(&img));
    btn.connect_clicked(move |_| on_click());
    btn
}

fn build_plugin_row(ctrl: &Rc<MainWindowController>, plugin: PluginItemViewModel) -> gtk4::Widget {
    let palette = ctrl.palette.get();
    let toggleable = plugin.toggleable && plugin.id.is_some();
    let official = plugin
        .id
        .as_deref()
        .and_then(|id| ctrl.stores.plugins.borrow().official_plugin(id).cloned())
        .filter(|o| o.installed_directory.as_deref() == Some(plugin.directory_path.as_str()));
    let show_update_pill = official
        .as_ref()
        .is_some_and(|o| o.has_update && o.action == OfficialPluginAction::Update);
    let show_uninstall_btn = official.as_ref().is_some_and(|o| o.can_uninstall);
    let has_service_actions =
        plugin.has_settings_ui || plugin.can_restart || show_update_pill || show_uninstall_btn;

    let lead_inner = gtk4::Box::new(gtk4::Orientation::Horizontal, 14);
    lead_inner.set_hexpand(true);
    lead_inner.set_valign(gtk4::Align::Center);

    lead_inner.append(&icon_badge(
        CrossPasteIcon::Extension,
        palette.icon_colors.purple,
    ));

    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
    col.set_hexpand(true);
    col.set_valign(gtk4::Align::Center);

    let title = gtk4::Label::new(Some(&sanitize_for_gtk_label(&plugin.display_name)));
    title.add_css_class("cp-row-title");
    if !toggleable {
        title.add_css_class("cp-plugin-disabled-text");
    }
    title.set_xalign(0.0);
    title.set_single_line_mode(true);
    title.set_ellipsize(pango::EllipsizeMode::End);
    col.append(&title);

    let sub = gtk4::Label::new(Some(&sanitize_for_gtk_label(&plugin.status_text)));
    sub.add_css_class("cp-row-subtitle");
    if plugin.has_error_status {
        sub.add_css_class("cp-error-text");
    } else if !toggleable {
        sub.add_css_class("cp-plugin-disabled-text");
    }
    sub.set_xalign(0.0);
    sub.set_wrap(true);
    sub.set_wrap_mode(pango::WrapMode::WordChar);
    sub.set_lines(2);
    sub.set_ellipsize(pango::EllipsizeMode::End);
    col.append(&sub);
    lead_inner.append(&col);

    let sw = gtk4::Switch::new();
    sw.add_css_class("cp-setting-switch");
    sw.add_css_class("cp-setting-switch-small");
    sw.set_active(plugin.enabled);
    sw.set_sensitive(toggleable);
    sw.set_valign(gtk4::Align::Center);

    if has_service_actions {
        // Avoid nesting clickable action buttons inside a parent gtk4::Button while keeping
        // the leading area clickable via `.cp-plugin-row` for toggling/consent.
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        row.set_hexpand(true);
        row.add_css_class("cp-plugin-row-shell");

        if toggleable {
            let lead_btn = gtk4::Button::new();
            lead_btn.add_css_class("cp-setting-row");
            lead_btn.add_css_class("cp-plugin-row");
            lead_btn.set_hexpand(true);
            lead_btn.set_child(Some(&lead_inner));
            let c = ctrl.clone();
            let plg = plugin.clone();
            lead_btn.connect_clicked(move |_| {
                if plg.enabled {
                    c.spawn_set_plugin_enabled(plg.directory_path.clone(), false, None);
                } else {
                    c.open_app_modal(ActiveAppModal::EnablePlugin(plg.clone()));
                }
            });
            row.append(&lead_btn);
        } else {
            lead_inner.add_css_class("cp-setting-row");
            lead_inner.add_css_class("cp-plugin-row");
            row.append(&lead_inner);
        }

        if let Some(ref item) = official
            && show_update_pill
        {
            let update_btn = gtk4::Button::with_label(&ctrl.translate("plugin_official_update"));
            update_btn.add_css_class("cp-plugin-update-pill");
            update_btn.set_valign(gtk4::Align::Center);
            update_btn.set_tooltip_text(Some(&item.primary_action_label));
            let c = ctrl.clone();
            let pid = item.plugin_id.clone();
            update_btn.connect_clicked(move |_| {
                c.spawn_install_or_update_official_plugin(pid.clone());
            });
            row.append(&update_btn);
        }

        if plugin.has_settings_ui {
            let c = ctrl.clone();
            let dir = plugin.directory_path.clone();
            row.append(&build_service_action_button(
                CrossPasteIcon::Settings,
                &ctrl.translate("plugin_open_settings"),
                Box::new(move || c.spawn_open_service_plugin_settings(dir.clone())),
            ));
        }

        if plugin.can_restart {
            let c = ctrl.clone();
            let dir = plugin.directory_path.clone();
            row.append(&build_service_action_button(
                CrossPasteIcon::Refresh,
                &ctrl.translate("plugin_restart"),
                Box::new(move || c.spawn_restart_service_plugin(dir.clone())),
            ));
        }

        if let Some(item) = official
            && show_uninstall_btn
        {
            let c = ctrl.clone();
            row.append(&build_service_action_button(
                CrossPasteIcon::Delete,
                &ctrl.translate("plugin_official_uninstall"),
                Box::new(move || {
                    c.open_app_modal(ActiveAppModal::UninstallOfficialPlugin(item.clone()));
                }),
            ));
        }

        sw.set_margin_end(16);
        if toggleable {
            let c = ctrl.clone();
            let plg = plugin.clone();
            let suppress = Rc::new(std::cell::Cell::new(false));
            let suppress_c = suppress.clone();
            sw.connect_state_set(move |switch, active| {
                if suppress_c.get() {
                    return glib::Propagation::Proceed;
                }
                if active {
                    suppress_c.set(true);
                    switch.set_active(false);
                    suppress_c.set(false);
                    c.open_app_modal(ActiveAppModal::EnablePlugin(plg.clone()));
                    glib::Propagation::Stop
                } else {
                    c.spawn_set_plugin_enabled(plg.directory_path.clone(), false, None);
                    glib::Propagation::Proceed
                }
            });
        }
        row.append(&sw);
        row.upcast()
    } else {
        sw.set_can_target(false);
        sw.set_focusable(false);
        lead_inner.append(&sw);

        if toggleable {
            let btn = gtk4::Button::new();
            btn.add_css_class("cp-setting-row");
            btn.add_css_class("cp-plugin-row");
            btn.set_hexpand(true);
            btn.set_child(Some(&lead_inner));
            let c = ctrl.clone();
            let plg = plugin.clone();
            btn.connect_clicked(move |_| {
                if plg.enabled {
                    c.spawn_set_plugin_enabled(plg.directory_path.clone(), false, None);
                } else {
                    // Enabling a plugin requires explicit user consent matching Kotlin `PluginsContentView.kt`.
                    c.open_app_modal(ActiveAppModal::EnablePlugin(plg.clone()));
                }
            });
            btn.upcast()
        } else {
            lead_inner.add_css_class("cp-setting-row");
            lead_inner.add_css_class("cp-plugin-row");
            lead_inner.upcast()
        }
    }
}

/// Builds the centered in-window `EnablePluginDialog` matching Kotlin `PluginsContentView.kt`,
/// macOS `PluginsExtensionView.enablePluginDialog`, and Windows `PluginsModalOverlay` (360 px).
pub fn build_enable_plugin_consent_modal(
    ctrl: &Rc<MainWindowController>,
    plugin: &PluginItemViewModel,
) -> gtk4::Widget {
    let stack = gtk4::Box::new(gtk4::Orientation::Vertical, 16);

    let title = gtk4::Label::new(Some(&ctrl.translate_arg(
        "enable_plugin_title",
        "name",
        &plugin.display_name,
    )));
    title.add_css_class("cp-dialog-title-sm");
    title.set_xalign(0.0);
    title.set_wrap(true);
    stack.append(&title);

    let body_box = gtk4::Box::new(gtk4::Orientation::Vertical, 14);
    let warn_key = if plugin.is_service {
        "enable_service_plugin_warning"
    } else {
        "enable_plugin_warning"
    };
    let warn_lbl = gtk4::Label::new(Some(&ctrl.translate(warn_key)));
    warn_lbl.add_css_class("cp-dialog-desc");
    warn_lbl.set_xalign(0.0);
    warn_lbl.set_wrap(true);
    body_box.append(&warn_lbl);

    let meta_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(&format_plugin_metadata_line(
        plugin,
    ))));
    meta_lbl.add_css_class("cp-plugin-consent-detail");
    meta_lbl.set_xalign(0.0);
    meta_lbl.set_wrap(true);
    body_box.append(&meta_lbl);

    if plugin.is_service {
        if plugin.capability_labels.is_empty() {
            let no_caps =
                gtk4::Label::new(Some(&ctrl.translate("plugin_no_declared_capabilities")));
            no_caps.add_css_class("cp-plugin-consent-detail");
            no_caps.set_xalign(0.0);
            no_caps.set_wrap(true);
            body_box.append(&no_caps);
        } else {
            let caps_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
            let caps_title =
                gtk4::Label::new(Some(&ctrl.translate("plugin_declared_capabilities")));
            caps_title.add_css_class("cp-plugin-consent-detail");
            caps_title.add_css_class("cp-plugin-consent-heading");
            caps_title.set_xalign(0.0);
            caps_title.set_wrap(true);
            caps_box.append(&caps_title);
            for label in &plugin.capability_labels {
                let item_lbl =
                    gtk4::Label::new(Some(&sanitize_for_gtk_label(&format!("• {label}"))));
                item_lbl.add_css_class("cp-plugin-consent-detail");
                item_lbl.set_xalign(0.0);
                item_lbl.set_wrap(true);
                caps_box.append(&item_lbl);
            }
            body_box.append(&caps_box);
        }
    }

    let hosts_text = if plugin.hosts.is_empty() {
        ctrl.translate("plugin_no_declared_hosts")
    } else {
        ctrl.translate_arg("plugin_declared_hosts", "hosts", &plugin.hosts.join(", "))
    };
    let hosts_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(&hosts_text)));
    hosts_lbl.add_css_class("cp-plugin-consent-detail");
    hosts_lbl.set_xalign(0.0);
    hosts_lbl.set_wrap(true);
    body_box.append(&hosts_lbl);

    if let Some(ref notice) = plugin.license_notice
        && !notice.is_empty()
    {
        let notice_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(notice)));
        notice_lbl.add_css_class("cp-dialog-desc");
        notice_lbl.set_xalign(0.0);
        notice_lbl.set_wrap(true);
        body_box.append(&notice_lbl);
    }

    let scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .max_content_height(220)
        .propagate_natural_height(true)
        .build();
    scroll.set_child(Some(&body_box));
    stack.append(&scroll);

    let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    actions.set_halign(gtk4::Align::End);

    let cancel_btn = gtk4::Button::with_label(&ctrl.translate("cancel"));
    cancel_btn.add_css_class("cp-dialog-text-btn");
    {
        let c = ctrl.clone();
        cancel_btn.connect_clicked(move |_| c.close_app_modal());
    }

    let enable_btn = gtk4::Button::with_label(&ctrl.translate("enable"));
    enable_btn.add_css_class("cp-dialog-filled-btn");
    {
        let c = ctrl.clone();
        let directory_path = plugin.directory_path.clone();
        let approval = plugin
            .id
            .clone()
            .zip(plugin.version.clone())
            .map(|(id, version)| PluginEnableApproval {
                id,
                version,
                runtime: plugin.runtime.clone(),
                paste_types: plugin.paste_types.clone(),
                hosts: plugin.hosts.clone(),
                capabilities: plugin.capabilities.clone(),
            });
        enable_btn.connect_clicked(move |_| {
            c.close_app_modal();
            c.spawn_set_plugin_enabled(directory_path.clone(), true, approval.clone());
        });
    }

    actions.append(&cancel_btn);
    actions.append(&enable_btn);
    stack.append(&actions);

    let cancel_weak = cancel_btn.downgrade();
    glib::idle_add_local_once(move || {
        if let Some(b) = cancel_weak.upgrade() {
            b.grab_focus();
        }
    });

    wrap_centered_modal_card(stack.upcast_ref(), 360).upcast()
}

/// Confirmation modal before uninstalling an official plugin.
pub fn build_uninstall_official_plugin_modal(
    ctrl: &Rc<MainWindowController>,
    official: &OfficialPluginViewModel,
) -> gtk4::Widget {
    let stack = gtk4::Box::new(gtk4::Orientation::Vertical, 16);

    let title = gtk4::Label::new(Some(&ctrl.translate_arg(
        "plugin_official_uninstall_confirm_title",
        "name",
        &official.display_name,
    )));
    title.add_css_class("cp-dialog-title-sm");
    title.set_xalign(0.0);
    title.set_wrap(true);
    stack.append(&title);

    let desc = gtk4::Label::new(Some(
        &ctrl.translate("plugin_official_uninstall_confirm_desc"),
    ));
    desc.add_css_class("cp-dialog-desc");
    desc.set_xalign(0.0);
    desc.set_wrap(true);
    stack.append(&desc);

    let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    actions.set_halign(gtk4::Align::End);

    let cancel_btn = gtk4::Button::with_label(&ctrl.translate("cancel"));
    cancel_btn.add_css_class("cp-dialog-text-btn");
    {
        let c = ctrl.clone();
        cancel_btn.connect_clicked(move |_| c.close_app_modal());
    }

    let uninstall_btn = gtk4::Button::with_label(&ctrl.translate("plugin_official_uninstall"));
    uninstall_btn.add_css_class("cp-dialog-filled-btn");
    {
        let c = ctrl.clone();
        let pid = official.plugin_id.clone();
        let expected_dir = official.installed_directory.clone();
        uninstall_btn.connect_clicked(move |_| {
            c.close_app_modal();
            c.spawn_uninstall_official_plugin(pid.clone(), expected_dir.clone());
        });
    }

    actions.append(&cancel_btn);
    actions.append(&uninstall_btn);
    stack.append(&actions);

    let cancel_weak = cancel_btn.downgrade();
    glib::idle_add_local_once(move || {
        if let Some(b) = cancel_weak.upgrade() {
            b.grab_focus();
        }
    });

    wrap_centered_modal_card(stack.upcast_ref(), 360).upcast()
}

/// Non-blocking, manual-close lightweight CrossMouse notice card anchored at the top of the
/// Main Window (reusing toast-like compact rounded card styling while remaining isolated from
/// global notifications so Search and Paste panels are never affected).
pub fn build_crossmouse_top_notice(
    ctrl: &Rc<MainWindowController>,
    kind: CrossMousePromoKind,
    is_bundled: bool,
) -> gtk4::Widget {
    let is_owned = kind == CrossMousePromoKind::OwnedInstall;
    let palette = ctrl.palette.get();

    let title_key = if is_owned {
        "crossmouse_notice_owned_title"
    } else {
        "crossmouse_notice_trial_title"
    };
    let desc_key = if is_owned {
        if is_bundled {
            "crossmouse_notice_owned_bundled_desc"
        } else {
            "crossmouse_notice_owned_install_desc"
        }
    } else if is_bundled {
        "crossmouse_notice_trial_bundled_desc"
    } else {
        "crossmouse_notice_trial_install_desc"
    };
    let cta_key = if is_owned {
        if is_bundled {
            "crossmouse_owned_enable_cta"
        } else {
            "crossmouse_owned_install_cta"
        }
    } else if is_bundled {
        "crossmouse_notice_try_cta"
    } else {
        "crossmouse_owned_install_cta"
    };

    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    card.add_css_class("cp-crossmouse-notice");
    if is_owned {
        card.add_css_class("cp-owned");
    }
    card.set_size_request(340, -1);

    let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    top.set_valign(gtk4::Align::Start);

    let badge = crate::ui::main_window::widgets::icon_badge_sized(
        CrossPasteIcon::Extension,
        palette.icon_colors.purple,
        true,
    );
    badge.set_valign(gtk4::Align::Start);
    top.append(&badge);

    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
    col.set_hexpand(true);

    let title = gtk4::Label::new(Some(&ctrl.translate(title_key)));
    title.add_css_class("cp-crossmouse-notice-title");
    title.set_xalign(0.0);
    title.set_wrap(true);
    title.set_max_width_chars(38);
    col.append(&title);

    let desc = gtk4::Label::new(Some(&ctrl.translate(desc_key)));
    desc.add_css_class("cp-crossmouse-notice-desc");
    desc.set_xalign(0.0);
    desc.set_wrap(true);
    desc.set_max_width_chars(38);
    col.append(&desc);
    top.append(&col);

    let close_btn = gtk4::Button::new();
    close_btn.add_css_class("cp-crossmouse-notice-close");
    close_btn.set_valign(gtk4::Align::Start);
    let close_tip = ctrl.translate("close");
    close_btn.set_tooltip_text(Some(&close_tip));
    close_btn.update_property(&[gtk4::accessible::Property::Label(&close_tip)]);
    close_btn.set_child(Some(&icon_image(CrossPasteIcon::Close, 14)));
    {
        let c = ctrl.clone();
        close_btn.connect_clicked(move |_| c.spawn_dismiss_crossmouse_notice());
    }
    top.append(&close_btn);
    card.append(&top);

    let footer = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    footer.append(&spacer);

    let cta_btn = gtk4::Button::with_label(&ctrl.translate(cta_key));
    cta_btn.add_css_class("cp-crossmouse-notice-cta");
    {
        let c = ctrl.clone();
        cta_btn.connect_clicked(move |_| {
            c.spawn_complete_crossmouse_notice_action();
            c.navigate(MainWindowRoute::Plugins, None);
            c.activate_or_install_crossmouse();
        });
    }
    footer.append(&cta_btn);
    card.append(&footer);

    card.upcast()
}

/// Compact non-intrusive CrossMouse utility/discovery banner card for the Devices screen.
pub fn build_crossmouse_devices_banner(ctrl: &Rc<MainWindowController>) -> Option<gtk4::Widget> {
    let (promo, official) = {
        let store = ctrl.stores.plugins.borrow();
        (
            store.crossmouse_promo().clone(),
            store.crossmouse_official_plugin().cloned(),
        )
    };
    if promo.devices_banner_kind == CrossMousePromoKind::None {
        return None;
    }

    let is_owned = promo.devices_banner_kind == CrossMousePromoKind::OwnedInstall;
    let is_bundled = promo.crossmouse_bundled;
    let is_busy = official
        .as_ref()
        .is_some_and(|o| o.action == OfficialPluginAction::Busy);
    let is_retry = official
        .as_ref()
        .is_some_and(|o| o.action == OfficialPluginAction::Retry);
    let is_incompatible = official.as_ref().is_some_and(|o| {
        matches!(
            o.action,
            OfficialPluginAction::Incompatible
                | OfficialPluginAction::Installed
                | OfficialPluginAction::Starting
        )
    });
    let palette = ctrl.palette.get();

    let title_text = ctrl.translate(if is_owned {
        "crossmouse_owned_banner_title"
    } else {
        "crossmouse_discovery_card_title"
    });
    let desc_text = ctrl.translate(if is_owned {
        if is_bundled {
            "crossmouse_owned_bundled_desc"
        } else {
            "crossmouse_owned_banner_desc"
        }
    } else {
        "crossmouse_discovery_card_desc"
    });
    let cta_text = if is_retry {
        official
            .as_ref()
            .map(|o| o.primary_action_label.clone())
            .unwrap_or_else(|| ctrl.translate("plugin_official_retry"))
    } else if is_bundled {
        ctrl.translate(if is_owned {
            "crossmouse_owned_enable_cta"
        } else {
            "crossmouse_bundled_enable_trial_cta"
        })
    } else {
        ctrl.translate(if is_owned {
            "crossmouse_owned_install_cta"
        } else {
            "crossmouse_discovery_install_cta"
        })
    };

    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    card.add_css_class("cp-crossmouse-banner");
    if is_owned {
        card.add_css_class("cp-owned");
    }
    card.set_margin_top(8);

    let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    top.set_valign(gtk4::Align::Start);

    let badge = icon_badge(CrossPasteIcon::Extension, palette.icon_colors.purple);
    badge.set_valign(gtk4::Align::Start);
    top.append(&badge);

    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
    col.set_hexpand(true);

    let title = gtk4::Label::new(Some(&title_text));
    title.add_css_class("cp-crossmouse-banner-title");
    title.set_xalign(0.0);
    title.set_wrap(true);
    col.append(&title);

    let desc = gtk4::Label::new(Some(&desc_text));
    desc.add_css_class("cp-crossmouse-banner-desc");
    desc.set_xalign(0.0);
    desc.set_wrap(true);
    col.append(&desc);

    if is_busy && let Some(ref item) = official {
        col.append(&build_official_progress_box(item));
    } else if let Some(err_msg) = official.as_ref().and_then(|o| o.error_message.as_deref())
        && !err_msg.is_empty()
    {
        let err_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(err_msg)));
        err_lbl.add_css_class("cp-error-text");
        err_lbl.add_css_class("cp-official-plugin-progress-text");
        err_lbl.set_xalign(0.0);
        err_lbl.set_wrap(true);
        err_lbl.set_margin_top(4);
        col.append(&err_lbl);
    }
    top.append(&col);

    if !is_busy {
        let close_btn = gtk4::Button::new();
        close_btn.add_css_class("cp-crossmouse-dismiss-btn");
        close_btn.set_valign(gtk4::Align::Start);
        let close_tip = ctrl.translate("close");
        close_btn.set_tooltip_text(Some(&close_tip));
        close_btn.update_property(&[gtk4::accessible::Property::Label(&close_tip)]);
        close_btn.set_child(Some(&icon_image(CrossPasteIcon::Close, 15)));
        {
            let c = ctrl.clone();
            close_btn.connect_clicked(move |_| {
                if is_owned {
                    c.spawn_dismiss_crossmouse_owned_prompt();
                } else {
                    c.spawn_dismiss_crossmouse_notice();
                }
            });
        }
        top.append(&close_btn);
    }
    card.append(&top);

    let footer = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let footer_spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    footer_spacer.set_hexpand(true);
    footer.append(&footer_spacer);

    if is_busy && let Some(ref item) = official {
        if item.can_cancel {
            let cancel_btn = gtk4::Button::with_label(&ctrl.translate("cancel"));
            cancel_btn.add_css_class("cp-dialog-text-btn");
            let c = ctrl.clone();
            let pid = item.plugin_id.clone();
            cancel_btn
                .connect_clicked(move |_| c.spawn_cancel_official_plugin_install(pid.clone()));
            footer.append(&cancel_btn);
        }
    } else {
        let cta_btn = gtk4::Button::with_label(&cta_text);
        cta_btn.add_css_class("cp-primary-btn");
        cta_btn.set_sensitive(!is_incompatible);
        {
            let c = ctrl.clone();
            cta_btn.connect_clicked(move |_| {
                c.spawn_complete_crossmouse_notice_action();
                c.navigate(MainWindowRoute::Plugins, None);
                c.activate_or_install_crossmouse();
            });
        }
        footer.append(&cta_btn);
    }
    card.append(&footer);

    Some(card.upcast())
}

fn build_official_progress_box(item: &OfficialPluginViewModel) -> gtk4::Box {
    let box_v = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    box_v.set_margin_top(6);

    let bar = gtk4::ProgressBar::new();
    bar.add_css_class("cp-official-plugin-progress");
    bar.set_hexpand(true);
    if let Some(pct) = item.progress_percent {
        bar.set_fraction((f64::from(pct) / 100.0).clamp(0.0, 1.0));
    } else {
        bar.set_fraction(0.35);
    }
    box_v.append(&bar);

    if let Some(ref text) = item.progress_text {
        let lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(text)));
        lbl.add_css_class("cp-official-plugin-progress-text");
        lbl.set_xalign(0.0);
        lbl.set_wrap(true);
        box_v.append(&lbl);
    }
    box_v
}

fn build_crossmouse_official_plugin_section(
    ctrl: &Rc<MainWindowController>,
) -> Option<(gtk4::Widget, gtk4::Widget)> {
    let (promo_kind, official_list) = {
        let store = ctrl.stores.plugins.borrow();
        (
            store.crossmouse_promo().plugins_card_kind,
            store.official_plugins().plugins.clone(),
        )
    };

    let visible: Vec<OfficialPluginViewModel> = official_list
        .into_iter()
        .filter(|item| {
            !(item.plugin_id == CROSSMOUSE_PLUGIN_ID
                && !item.installed
                && item.install_phase == OfficialPluginInstallPhase::Idle
                && promo_kind == CrossMousePromoKind::None)
        })
        .collect();
    if visible.is_empty() {
        return None;
    }

    let palette = ctrl.palette.get();
    let header = section_header(
        &ctrl.translate("crossmouse_official_plugins_section"),
        16,
        None,
    );

    let rows: Vec<gtk4::Widget> = visible
        .into_iter()
        .map(|item| build_official_plugin_row(ctrl, palette.icon_colors.purple, item))
        .collect();

    let card = setting_section_card(rows, DIVIDER_INSET_NORMAL);
    Some((header.upcast(), card.upcast()))
}

fn build_official_plugin_row(
    ctrl: &Rc<MainWindowController>,
    purple: crosspaste_ui_core::IconColorPair,
    item: OfficialPluginViewModel,
) -> gtk4::Widget {
    let is_busy = item.action == OfficialPluginAction::Busy;
    let is_starting = item.action == OfficialPluginAction::Starting;
    let is_incompatible = item.action == OfficialPluginAction::Incompatible;
    let is_non_actionable = is_incompatible || item.action == OfficialPluginAction::Installed;

    let outer = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    outer.add_css_class("cp-setting-row");

    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 14);
    row.set_valign(gtk4::Align::Center);
    row.append(&icon_badge(CrossPasteIcon::Extension, purple));

    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
    col.set_hexpand(true);
    col.set_valign(gtk4::Align::Center);

    let title_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let title = gtk4::Label::new(Some(&sanitize_for_gtk_label(&item.display_name)));
    title.add_css_class("cp-row-title");
    title.set_xalign(0.0);
    title.set_wrap(true);
    title_row.append(&title);

    if let Some(ref status) = item.secondary_status_text
        && !status.is_empty()
    {
        let ver_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(status)));
        ver_lbl.add_css_class("cp-official-plugin-version");
        if item.has_update {
            ver_lbl.add_css_class("cp-update-accent");
        } else if is_incompatible {
            ver_lbl.add_css_class("cp-error-text");
        }
        ver_lbl.set_valign(gtk4::Align::Center);
        title_row.append(&ver_lbl);
    }
    col.append(&title_row);

    if !item.description.is_empty() {
        let sub = gtk4::Label::new(Some(&sanitize_for_gtk_label(&item.description)));
        sub.add_css_class("cp-row-subtitle");
        sub.set_xalign(0.0);
        sub.set_wrap(true);
        col.append(&sub);
    }
    row.append(&col);

    if is_busy {
        let trailing = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        trailing.set_valign(gtk4::Align::Center);
        let sp = gtk4::Spinner::new();
        sp.set_size_request(16, 16);
        sp.start();
        trailing.append(&sp);
        if item.can_cancel {
            let cancel_btn = gtk4::Button::with_label(&ctrl.translate("cancel"));
            cancel_btn.add_css_class("cp-dialog-text-btn");
            let c = ctrl.clone();
            let pid = item.plugin_id.clone();
            cancel_btn
                .connect_clicked(move |_| c.spawn_cancel_official_plugin_install(pid.clone()));
            trailing.append(&cancel_btn);
        }
        row.append(&trailing);
    } else if is_starting {
        let trailing = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        trailing.set_valign(gtk4::Align::Center);
        let sp = gtk4::Spinner::new();
        sp.set_size_request(16, 16);
        sp.start();
        trailing.append(&sp);
        let lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(&item.primary_action_label)));
        lbl.add_css_class("cp-official-plugin-progress-text");
        trailing.append(&lbl);
        row.append(&trailing);
    } else {
        let cta_btn = gtk4::Button::with_label(&item.primary_action_label);
        cta_btn.add_css_class("cp-primary-btn");
        cta_btn.set_valign(gtk4::Align::Center);
        cta_btn.set_sensitive(!is_non_actionable);
        {
            let c = ctrl.clone();
            let item_c = item.clone();
            cta_btn.connect_clicked(move |_| c.perform_official_plugin_primary_action(&item_c));
        }
        row.append(&cta_btn);
    }

    outer.append(&row);

    if is_busy {
        let prog = build_official_progress_box(&item);
        prog.set_margin_start(46);
        outer.append(&prog);
    } else if let Some(ref err_msg) = item.error_message
        && !err_msg.is_empty()
    {
        let err_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(err_msg)));
        err_lbl.add_css_class("cp-error-text");
        err_lbl.add_css_class("cp-official-plugin-progress-text");
        err_lbl.set_xalign(0.0);
        err_lbl.set_wrap(true);
        err_lbl.set_margin_start(46);
        outer.append(&err_lbl);
    }

    outer.upcast()
}
