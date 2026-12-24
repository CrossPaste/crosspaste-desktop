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
            Some(Box::new(move || c.spawn_reload_plugins())),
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
    let has_service_actions = plugin.has_settings_ui || plugin.can_restart;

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
