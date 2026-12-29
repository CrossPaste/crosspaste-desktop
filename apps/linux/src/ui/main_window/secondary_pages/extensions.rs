//! Extensions hub (Proxy), MCP settings, OCR settings, and CLI tool subpages.

use super::*;

// ============================================================================
// Extension Overview (Proxy + MCP / OCR / CLI / Plugins)
// ============================================================================

fn build_proxy_radio_row(label: &str, selected: bool) -> (gtk4::Button, gtk4::Box) {
    let ring = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    ring.add_css_class("cp-proxy-radio-ring");
    if selected {
        ring.add_css_class("cp-selected");
    }
    ring.set_hexpand(false);
    ring.set_vexpand(false);
    ring.set_halign(gtk4::Align::Center);
    ring.set_valign(gtk4::Align::Center);

    let dot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    dot.add_css_class("cp-proxy-radio-dot");
    dot.set_hexpand(true);
    dot.set_vexpand(true);
    dot.set_halign(gtk4::Align::Center);
    dot.set_valign(gtk4::Align::Center);
    ring.append(&dot);

    let text = gtk4::Label::new(Some(&sanitize_for_gtk_label(label)));
    text.add_css_class("cp-proxy-radio-label");
    text.set_xalign(0.0);
    text.set_hexpand(true);
    text.set_valign(gtk4::Align::Center);

    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    row.set_hexpand(true);
    row.set_valign(gtk4::Align::Center);
    row.append(&ring);
    row.append(&text);

    let btn = gtk4::Button::new();
    btn.add_css_class("cp-proxy-radio-row");
    btn.set_hexpand(true);
    btn.set_child(Some(&row));

    (btn, ring)
}

fn build_proxy_labeled_entry(
    label: &str,
    placeholder: &str,
    initial_text: &str,
    width_chars: i32,
    fixed_width: Option<i32>,
) -> (gtk4::Box, gtk4::Entry) {
    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    if let Some(w) = fixed_width {
        col.set_size_request(w, -1);
        col.set_hexpand(false);
    } else {
        col.set_hexpand(true);
    }

    let lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(label)));
    lbl.add_css_class("cp-dialog-field-label");
    lbl.set_xalign(0.0);
    col.append(&lbl);

    let entry = gtk4::Entry::new();
    entry.add_css_class("cp-dialog-entry");
    entry.add_css_class("cp-mono");
    entry.set_placeholder_text(Some(placeholder));
    entry.set_text(initial_text);
    entry.set_width_chars(width_chars);
    if fixed_width.is_some() {
        entry.set_max_width_chars(width_chars);
        entry.set_hexpand(false);
    } else {
        entry.set_hexpand(true);
    }
    col.append(&entry);

    (col, entry)
}

pub fn build_extension_overview_page(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    let palette = ctrl.palette.get();
    let settings = ctrl.stores.settings.borrow().snapshot().cloned();

    // Collapsible Proxy section card (`ProxySection.kt` / macOS `ProxySectionCard` / Windows `BuildProxySectionCard`)
    if let Some(s) = settings {
        let expanded = ctrl.proxy_expanded.get();

        let proxy_card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        proxy_card.add_css_class("cp-setting-card");
        proxy_card.add_css_class("cp-proxy-card");
        proxy_card.set_overflow(gtk4::Overflow::Hidden);

        let chevron = icon_image(CrossPasteIcon::ExpandMore, 20);
        chevron.add_css_class("cp-muted");
        chevron.add_css_class("cp-proxy-chevron");
        if expanded {
            chevron.add_css_class("cp-expanded");
        }

        let revealer = gtk4::Revealer::new();
        revealer.set_transition_type(gtk4::RevealerTransitionType::SlideDown);
        revealer.set_transition_duration(0);
        revealer.set_reveal_child(expanded);
        revealer.set_transition_duration(200);

        let header_row = {
            let c = ctrl.clone();
            let rev = revealer.clone();
            let chev = chevron.clone();
            setting_list_item(
                Some((CrossPasteIcon::DeviceHub, palette.icon_colors.cyan)),
                &ctrl.translate("proxy"),
                Some(&ctrl.translate("proxy_extension_network_requests")),
                Some(chevron.upcast()),
                false,
                Some(Box::new(move || {
                    let next = !c.proxy_expanded.get();
                    c.proxy_expanded.set(next);
                    rev.set_reveal_child(next);
                    if next {
                        chev.add_css_class("cp-expanded");
                    } else {
                        chev.remove_css_class("cp-expanded");
                    }
                })),
            )
        };
        proxy_card.append(&header_row);

        let expanded_box = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
        expanded_box.set_margin_start(16);
        expanded_box.set_margin_end(16);
        expanded_box.set_margin_bottom(16);

        expanded_box.append(&row_divider(0));

        let manual_ref = Rc::new(std::cell::Cell::new(s.use_manual_proxy));
        let proto_ref = Rc::new(RefCell::new(normalize_proxy_type(&s.proxy_type).to_owned()));

        let manual_fields = gtk4::Box::new(gtk4::Orientation::Vertical, 14);
        manual_fields.set_margin_start(8);
        manual_fields.set_visible(s.use_manual_proxy);

        // Mode radio rows (`No proxy` / `Manual proxy`)
        let radio_stack = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        let (no_proxy_btn, no_proxy_ring) =
            build_proxy_radio_row(&ctrl.translate("no_proxy"), !s.use_manual_proxy);
        let (manual_btn, manual_ring) = build_proxy_radio_row(
            &ctrl.translate("manual_proxy_configuration"),
            s.use_manual_proxy,
        );

        {
            let mf = manual_fields.clone();
            let mref = manual_ref.clone();
            let n_ring = no_proxy_ring.clone();
            let m_ring = manual_ring.clone();
            let c = ctrl.clone();
            no_proxy_btn.connect_clicked(move |_| {
                mref.set(false);
                n_ring.add_css_class("cp-selected");
                m_ring.remove_css_class("cp-selected");
                mf.set_visible(false);
                c.update_settings_patch(SettingsPatch {
                    use_manual_proxy: Some(false),
                    ..Default::default()
                });
            });
        }
        {
            let mf = manual_fields.clone();
            let mref = manual_ref.clone();
            let n_ring = no_proxy_ring.clone();
            let m_ring = manual_ring.clone();
            manual_btn.connect_clicked(move |_| {
                if !mref.get() {
                    mref.set(true);
                    n_ring.remove_css_class("cp-selected");
                    m_ring.add_css_class("cp-selected");
                    mf.set_visible(true);
                }
            });
        }

        radio_stack.append(&no_proxy_btn);
        radio_stack.append(&manual_btn);
        expanded_box.append(&radio_stack);

        // Protocol AnimatedSegmentedControl (`HTTP` | `SOCKS`) with spring-animated sliding thumb
        let proto_labels = vec!["HTTP".to_owned(), "SOCKS".to_owned()];
        let proto_idx = usize::from(proto_ref.borrow().eq_ignore_ascii_case("SOCKS"));
        let proto_track = {
            let pref = proto_ref.clone();
            animated_segmented_control(
                &proto_labels,
                proto_idx,
                palette,
                Rc::new(move |idx| {
                    *pref.borrow_mut() = if idx == 1 { "SOCKS" } else { "HTTP" }.to_owned();
                }),
            )
        };
        manual_fields.append(&proto_track);

        // Host & Port labeled inputs (2:1 / Host flexible + Port 110px)
        let hp_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let (host_col, host_entry) =
            build_proxy_labeled_entry("Host", "127.0.0.1", &s.proxy_host, 10, None);
        let (port_col, port_entry) =
            build_proxy_labeled_entry("Port", "7890", &s.proxy_port, 6, Some(110));
        hp_row.append(&host_col);
        hp_row.append(&port_col);
        manual_fields.append(&hp_row);

        // Full-width pill primary save button
        let save_action: Rc<dyn Fn()> = {
            let c = ctrl.clone();
            let he = host_entry.downgrade();
            let pe = port_entry.downgrade();
            let pref = proto_ref.clone();
            Rc::new(move || {
                let (Some(he), Some(pe)) = (he.upgrade(), pe.upgrade()) else {
                    return;
                };
                let Some((host, port)) =
                    ProxySettingsHelper::validate_manual_proxy(&he.text(), &pe.text())
                else {
                    c.show_toast(
                        &c.translate("add_device_check_address"),
                        None,
                        NotificationMessageType::Error,
                        3_000,
                    );
                    return;
                };
                let proto = normalize_proxy_type(&pref.borrow()).to_owned();
                c.update_settings_patch(SettingsPatch {
                    use_manual_proxy: Some(true),
                    proxy_type: Some(proto.clone()),
                    proxy_host: Some(host.clone()),
                    proxy_port: Some(port.clone()),
                    ..Default::default()
                });
                c.show_toast(
                    &c.translate("save_proxy_settings"),
                    Some(&format!("{proto} {host}:{port}")),
                    NotificationMessageType::Success,
                    2_500,
                );
            })
        };

        {
            let save = save_action.clone();
            host_entry.connect_activate(move |_| save());
        }
        {
            let save = save_action.clone();
            port_entry.connect_activate(move |_| save());
        }

        let save_btn = gtk4::Button::with_label(&ctrl.translate("save_proxy_settings"));
        save_btn.add_css_class("cp-proxy-save-btn");
        save_btn.set_hexpand(true);
        save_btn.set_halign(gtk4::Align::Fill);
        {
            let save = save_action.clone();
            save_btn.connect_clicked(move |_| save());
        }
        manual_fields.append(&save_btn);

        expanded_box.append(&manual_fields);
        revealer.set_child(Some(&expanded_box));
        proxy_card.append(&revealer);

        root.append(&proxy_card);
    }

    // Extension entries card (MCP, OCR, Command line, Plugins)
    root.append(&section_header(&ctrl.translate("extension"), 16, None));
    let c_mcp = ctrl.clone();
    let c_ocr = ctrl.clone();
    let c_cli = ctrl.clone();
    let c_plg = ctrl.clone();
    let show_plugins_badge = ctrl
        .stores
        .plugins
        .borrow()
        .crossmouse_promo()
        .show_extensions_badge;
    let plugins_badge = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    plugins_badge.add_css_class("cp-badge-dot");
    plugins_badge.set_valign(gtk4::Align::Center);
    plugins_badge.set_visible(show_plugins_badge);
    *ctrl.extension_plugins_badge.borrow_mut() = Some(plugins_badge.clone());
    let plugins_trailing: Option<gtk4::Widget> = Some(plugins_badge.upcast());
    let ext_rows = vec![
        setting_list_item(
            Some((CrossPasteIcon::Code, palette.icon_colors.indigo)),
            &ctrl.translate("mcp_settings"),
            Some(&ctrl.translate("mcp_settings_desc")),
            None,
            true,
            Some(Box::new(move || {
                c_mcp.navigate(MainWindowRoute::McpSettings, None)
            })),
        ),
        setting_list_item(
            Some((CrossPasteIcon::DocumentScanner, palette.icon_colors.violet)),
            &ctrl.translate("ocr_settings"),
            Some(&ctrl.translate("language_module_settings")),
            None,
            true,
            Some(Box::new(move || {
                c_ocr.navigate(MainWindowRoute::OcrSettings, None)
            })),
        ),
        setting_list_item(
            Some((CrossPasteIcon::Terminal, palette.icon_colors.green)),
            &ctrl.translate("command_line"),
            Some(&ctrl.translate("install_cli_tool_desc")),
            None,
            true,
            Some(Box::new(move || {
                c_cli.navigate(MainWindowRoute::CliTool, None)
            })),
        ),
        setting_list_item(
            Some((CrossPasteIcon::Extension, palette.icon_colors.purple)),
            &ctrl.translate("plugins"),
            Some(&ctrl.translate("plugins_desc")),
            plugins_trailing,
            true,
            Some(Box::new(move || {
                c_plg.navigate(MainWindowRoute::Plugins, None)
            })),
        ),
    ];
    root.append(&setting_section_card(ext_rows, DIVIDER_INSET_NORMAL));

    root.upcast()
}

// ============================================================================
// MCP Settings (`McpContentView.kt` / macOS `McpExtensionView` / Windows `McpExtensionPageView`)
// ============================================================================

/// Weak widget handles for the mounted `McpSettings` page so port focus-leave saves and async
/// snapshot echoes update controls in place without tearing down sibling buttons mid-click.
#[derive(Clone)]
pub struct ActiveMcpPageHandle {
    switch_widget: glib::WeakRef<gtk4::Switch>,
    switch_state: Rc<std::cell::Cell<bool>>,
    port_counter: SettingCounterHandle,
    command_label: glib::WeakRef<gtk4::Label>,
    current_port: Rc<std::cell::Cell<u16>>,
}

impl ActiveMcpPageHandle {
    pub fn sync(
        &self,
        settings: &SettingsSnapshot,
        effective_enabled: bool,
        updating: bool,
        force_port: bool,
    ) -> bool {
        let (Some(sw), Some(cmd_lbl)) =
            (self.switch_widget.upgrade(), self.command_label.upgrade())
        else {
            return false;
        };
        let port = McpExtensionConfig::resolve_port(settings.mcp_server_port);
        self.current_port.set(port);
        self.switch_state.set(effective_enabled);
        if sw.is_active() != effective_enabled {
            sw.set_active(effective_enabled);
        }
        let port_ok = if force_port {
            self.port_counter.force_sync_value(i64::from(port))
        } else {
            self.port_counter.sync_value(i64::from(port))
        };
        if !port_ok || !self.port_counter.set_enabled(!updating) {
            return false;
        }
        let cmd = McpExtensionConfig::claude_command(port);
        if cmd_lbl.text().as_str() != cmd {
            cmd_lbl.set_text(&cmd);
        }
        true
    }
}

pub fn build_mcp_settings_page(
    ctrl: &Rc<MainWindowController>,
) -> (gtk4::Widget, Option<ActiveMcpPageHandle>) {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    let palette = ctrl.palette.get();
    let Some(settings) = ctrl.stores.settings.borrow().snapshot().cloned() else {
        return (root.upcast(), None);
    };
    let port = McpExtensionConfig::resolve_port(settings.mcp_server_port);
    let current_port = Rc::new(std::cell::Cell::new(port));
    let updating = ctrl.stores.settings.borrow().is_mcp_updating();

    // Card 1: MCP server toggle + Server port counter (1024..65535)
    let (port_counter, port_handle) = {
        let c = ctrl.clone();
        let cur_port = current_port.clone();
        setting_counter_control(
            i64::from(port),
            i64::from(McpExtensionConfig::MIN_PORT),
            Some(i64::from(McpExtensionConfig::MAX_PORT)),
            1,
            "",
            !updating,
            Rc::new(move |val| {
                let next_port = val.clamp(
                    i64::from(McpExtensionConfig::MIN_PORT),
                    i64::from(McpExtensionConfig::MAX_PORT),
                ) as u16;
                if next_port != cur_port.get() {
                    c.spawn_update_mcp_settings(SettingsPatch {
                        mcp_server_port: Some(next_port),
                        ..Default::default()
                    });
                }
            }),
        )
    };

    // Keep the switch row interactive during port focus-leave saves so clicking the toggle right
    // after editing the port is never swallowed; `request_toggle_mcp_server` queues it cleanly.
    let effective_enabled = ctrl.effective_mcp_server_enabled(settings.enable_mcp_server);
    let sw = gtk4::Switch::new();
    sw.add_css_class("cp-setting-switch");
    sw.set_active(effective_enabled);
    sw.set_valign(gtk4::Align::Center);
    sw.set_can_target(false);
    sw.set_focusable(false);

    let switch_state = Rc::new(std::cell::Cell::new(effective_enabled));
    let switch_row = {
        let c = ctrl.clone();
        let st = switch_state.clone();
        let sw_weak = sw.downgrade();
        setting_list_item(
            Some((CrossPasteIcon::Code, palette.icon_colors.indigo)),
            &ctrl.translate("mcp_server"),
            None,
            Some(sw.clone().upcast()),
            false,
            Some(Box::new(move || {
                let next = !st.get();
                st.set(next);
                if let Some(s) = sw_weak.upgrade() {
                    s.set_active(next);
                }
                c.request_toggle_mcp_server(next);
            })),
        )
    };

    let rows = vec![
        switch_row,
        setting_list_item(
            Some((CrossPasteIcon::Code, palette.icon_colors.indigo)),
            &ctrl.translate("mcp_server_port"),
            None,
            Some(port_counter.upcast()),
            false,
            None,
        ),
    ];
    root.append(&setting_section_card(rows, DIVIDER_INSET_NORMAL));

    // Section 2: Claude Code CLI command
    root.append(&section_header(
        &ctrl.translate("mcp_claude_config_hint"),
        16,
        None,
    ));

    let cmd_card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    cmd_card.add_css_class("cp-setting-card");
    cmd_card.set_overflow(gtk4::Overflow::Hidden);

    let inner = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    inner.set_margin_top(16);
    inner.set_margin_bottom(16);
    inner.set_margin_start(16);
    inner.set_margin_end(16);

    let claude_cmd = McpExtensionConfig::claude_command(port);
    let cmd_lbl = gtk4::Label::new(Some(&claude_cmd));
    cmd_lbl.add_css_class("cp-code-text");
    cmd_lbl.set_xalign(0.0);
    cmd_lbl.set_wrap(true);
    cmd_lbl.set_wrap_mode(pango::WrapMode::WordChar);
    cmd_lbl.set_selectable(true);
    inner.append(&cmd_lbl);

    let copy_btn = gtk4::Button::with_label(&ctrl.translate("mcp_copy_config"));
    copy_btn.add_css_class("cp-dialog-filled-btn");
    copy_btn.set_halign(gtk4::Align::Start);
    {
        let c = ctrl.clone();
        copy_btn.connect_clicked(move |_| {
            c.request_copy_mcp_config();
        });
    }
    inner.append(&copy_btn);
    cmd_card.append(&inner);
    root.append(&cmd_card);

    let handle = ActiveMcpPageHandle {
        switch_widget: sw.downgrade(),
        switch_state,
        port_counter: port_handle,
        command_label: cmd_lbl.downgrade(),
        current_port,
    };

    (root.upcast(), Some(handle))
}

// ============================================================================
// OCR Settings (Kotlin `OCRContentView.kt` + macOS `OCRSettingsView` parity,
// backed by system Tesseract on Linux)
// ============================================================================

pub fn build_ocr_settings_page(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    use crate::platform::ocr::{KNOWN_OCR_LANGUAGES, split_ocr_languages};

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    let palette = ctrl.palette.get();
    let current_lang = ctrl.effective_ocr_language();
    let active_langs = split_ocr_languages(&current_lang);
    let ocr_env = ctrl.ocr_env.borrow().clone();

    // 1. Engine availability card + refresh row (matches Windows system OCR refresh pattern)
    let (engine_sub, status_text, status_css) = match ocr_env.as_ref() {
        None => (
            Some("…".to_owned()),
            ctrl.translate("loading"),
            "cp-cli-status-muted",
        ),
        Some(env) if env.is_available() => {
            let ver = env
                .version_line
                .clone()
                .unwrap_or_else(|| "tesseract".to_owned());
            (
                Some(ver),
                ctrl.translate("available"),
                "cp-cli-status-available",
            )
        }
        Some(_) => (
            Some("tesseract-ocr".to_owned()),
            ctrl.translate("unavailable"),
            "cp-cli-status-unavailable",
        ),
    };

    let status_lbl = gtk4::Label::new(Some(&status_text));
    status_lbl.add_css_class(status_css);
    status_lbl.set_valign(gtk4::Align::Center);

    let c_ref = ctrl.clone();
    let engine_rows = vec![
        setting_list_item(
            Some((CrossPasteIcon::DocumentScanner, palette.icon_colors.violet)),
            "Tesseract OCR",
            engine_sub.as_deref(),
            Some(status_lbl.upcast()),
            false,
            None,
        ),
        setting_list_item(
            Some((CrossPasteIcon::Refresh, palette.icon_colors.blue)),
            &ctrl.translate("refresh"),
            None,
            None,
            false,
            Some(Box::new(move || c_ref.spawn_probe_ocr())),
        ),
    ];
    root.append(&setting_section_card(engine_rows, DIVIDER_INSET_NORMAL));

    // Inline alert banners matching Kotlin `OCRContentView.kt` & macOS `OCRSettingsView`
    if active_langs.is_empty() {
        root.append(&build_inline_alert_card(
            &ctrl.translate("ocr_no_language_loaded"),
            None,
            NotificationMessageType::Warning,
            None,
        ));
    } else {
        root.append(&build_inline_alert_card(
            &ctrl.translate("ocr_language_module_order_notice"),
            None,
            NotificationMessageType::Info,
            None,
        ));
    }

    // 2. Loaded / Preferred languages in priority order (index + reorder arrows + red Remove pill)
    if !active_langs.is_empty() {
        root.append(&section_header(
            &ctrl.translate("ocr_preferred_languages"),
            16,
            None,
        ));
        let total = active_langs.len();
        let mut preferred_rows = Vec::with_capacity(total);
        for (idx, code) in active_langs.iter().enumerate() {
            let display_name = KNOWN_OCR_LANGUAGES
                .iter()
                .find(|l| l.tess_code == code)
                .map(|l| l.display_name)
                .unwrap_or(code.as_str());
            let installed = ocr_env.as_ref().is_none_or(|env| env.has_language(code));

            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
            row.add_css_class("cp-ocr-lang-row");
            row.set_valign(gtk4::Align::Center);

            let num = gtk4::Label::new(Some(&(idx + 1).to_string()));
            num.add_css_class("cp-ocr-index-lbl");
            num.set_xalign(0.0);
            num.set_size_request(18, -1);
            row.append(&num);

            let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
            text_col.set_hexpand(true);
            text_col.set_valign(gtk4::Align::Center);

            let name_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(display_name)));
            name_lbl.add_css_class("cp-ocr-lang-name-selected");
            name_lbl.set_xalign(0.0);
            name_lbl.set_single_line_mode(true);
            name_lbl.set_ellipsize(pango::EllipsizeMode::End);
            text_col.append(&name_lbl);

            let code_text = if installed {
                code.clone()
            } else {
                format!("{code} · {}", ctrl.translate("unavailable"))
            };
            let code_lbl = gtk4::Label::new(Some(&code_text));
            code_lbl.add_css_class("cp-ocr-lang-code");
            if !installed {
                code_lbl.add_css_class("cp-error-text");
            }
            code_lbl.set_xalign(0.0);
            code_lbl.set_single_line_mode(true);
            text_col.append(&code_lbl);
            row.append(&text_col);

            if total > 1 {
                let arrows = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
                arrows.set_valign(gtk4::Align::Center);

                let up_btn = gtk4::Button::new();
                up_btn.add_css_class("cp-ocr-move-btn");
                up_btn.set_child(Some(&icon_image(CrossPasteIcon::KeyboardArrowUp, 16)));
                up_btn.set_sensitive(idx > 0);
                if idx > 0 {
                    let c = ctrl.clone();
                    let code_c = code.clone();
                    up_btn.connect_clicked(move |_| {
                        c.mutate_ocr_languages(|langs| {
                            if let Some(pos) = langs.iter().position(|x| x == &code_c)
                                && pos > 0
                            {
                                move_ocr_language(langs, pos, pos - 1)
                            } else {
                                langs.to_vec()
                            }
                        });
                    });
                }
                arrows.append(&up_btn);

                let down_btn = gtk4::Button::new();
                down_btn.add_css_class("cp-ocr-move-btn");
                down_btn.set_child(Some(&icon_image(CrossPasteIcon::KeyboardArrowDown, 16)));
                down_btn.set_sensitive(idx + 1 < total);
                if idx + 1 < total {
                    let c = ctrl.clone();
                    let code_c = code.clone();
                    down_btn.connect_clicked(move |_| {
                        c.mutate_ocr_languages(|langs| {
                            if let Some(pos) = langs.iter().position(|x| x == &code_c)
                                && pos + 1 < langs.len()
                            {
                                move_ocr_language(langs, pos, pos + 1)
                            } else {
                                langs.to_vec()
                            }
                        });
                    });
                }
                arrows.append(&down_btn);
                row.append(&arrows);
            }

            let rm_btn = gtk4::Button::with_label(&ctrl.translate("remove"));
            rm_btn.add_css_class("cp-ocr-pill-remove");
            rm_btn.set_valign(gtk4::Align::Center);
            {
                let c = ctrl.clone();
                let code_c = code.clone();
                rm_btn.connect_clicked(move |_| {
                    c.mutate_ocr_languages(|langs| remove_ocr_language(langs, &code_c));
                });
            }
            row.append(&rm_btn);
            preferred_rows.push(row.upcast());
        }
        root.append(&setting_section_card(preferred_rows, 16));
    }

    // 3. Available languages (unselected packs from the 10 Kotlin-supported packs + any extra installed)
    let mut available_entries: Vec<(String, String, bool)> = Vec::new();
    for lang in KNOWN_OCR_LANGUAGES {
        if active_langs.iter().any(|c| c == lang.tess_code) {
            continue;
        }
        let installed = ocr_env
            .as_ref()
            .is_some_and(|env| env.has_language(lang.tess_code));
        available_entries.push((
            lang.tess_code.to_owned(),
            lang.display_name.to_owned(),
            installed,
        ));
    }
    if let Some(ref env) = ocr_env {
        for code in &env.installed_languages {
            if !active_langs.iter().any(|c| c == code)
                && !KNOWN_OCR_LANGUAGES.iter().any(|l| l.tess_code == code)
            {
                available_entries.push((code.clone(), code.clone(), true));
            }
        }
    }
    // Sort installed packs first while preserving canonical order within each group.
    available_entries.sort_by_key(|(_, _, installed)| !installed);

    if !available_entries.is_empty() {
        root.append(&section_header(
            &ctrl.translate("ocr_available_languages"),
            16,
            None,
        ));
        let mut avail_rows = Vec::with_capacity(available_entries.len());
        for (code, display_name, installed) in available_entries {
            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
            row.add_css_class("cp-ocr-lang-row");
            if !installed {
                row.add_css_class("cp-row-disabled");
            }
            row.set_valign(gtk4::Align::Center);

            let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
            text_col.set_hexpand(true);
            text_col.set_valign(gtk4::Align::Center);

            let name_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(&display_name)));
            name_lbl.add_css_class("cp-row-title");
            name_lbl.set_xalign(0.0);
            name_lbl.set_single_line_mode(true);
            name_lbl.set_ellipsize(pango::EllipsizeMode::End);
            text_col.append(&name_lbl);

            let code_lbl = gtk4::Label::new(Some(&code));
            code_lbl.add_css_class("cp-ocr-lang-code");
            code_lbl.set_xalign(0.0);
            code_lbl.set_single_line_mode(true);
            text_col.append(&code_lbl);
            row.append(&text_col);

            if installed {
                let add_btn = gtk4::Button::with_label(&ctrl.translate("add"));
                add_btn.add_css_class("cp-ocr-pill-add");
                add_btn.set_valign(gtk4::Align::Center);
                let c = ctrl.clone();
                let code_c = code.clone();
                add_btn.connect_clicked(move |_| {
                    c.mutate_ocr_languages(|langs| add_ocr_language(langs, &code_c));
                });
                row.append(&add_btn);
            } else {
                let unavail = gtk4::Label::new(Some(&ctrl.translate("unavailable")));
                unavail.add_css_class("cp-cli-status-muted");
                unavail.set_valign(gtk4::Align::Center);
                row.append(&unavail);
            }

            avail_rows.push(row.upcast());
        }
        root.append(&setting_section_card(avail_rows, 16));
    }

    root.upcast()
}

// ============================================================================
// CLI Tool Sub-Page (`CliToolContentView.kt` / macOS `CliToolView` / Windows `CliToolPageView`)
// ============================================================================

pub fn build_cli_tool_page(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    let palette = ctrl.palette.get();
    let status = ctrl.cli_status.borrow().clone();
    let state = status
        .as_ref()
        .map(|s| s.state)
        .unwrap_or(CliSymlinkState::Probing);
    let is_installing = ctrl.cli_installing.get();
    let is_debug = cfg!(debug_assertions);

    // Card 1: Status / inline action row
    let trailing: Option<gtk4::Widget> = match state {
        CliSymlinkState::Installed => {
            let lbl = gtk4::Label::new(Some(&ctrl.translate("cli_tool_installed")));
            lbl.add_css_class("cp-cli-status-muted");
            lbl.set_valign(gtk4::Align::Center);
            Some(lbl.upcast())
        }
        s if CliToolPresentation::is_actionable(s) => {
            let action_key = if is_installing {
                "installing"
            } else {
                CliToolPresentation::action_key(s)
            };
            let btn = gtk4::Button::with_label(&ctrl.translate(action_key));
            btn.add_css_class("cp-cli-action-btn");
            btn.set_sensitive(!is_installing);
            btn.set_valign(gtk4::Align::Center);
            let c = ctrl.clone();
            btn.connect_clicked(move |_| c.spawn_install_cli_tool());
            Some(btn.upcast())
        }
        CliSymlinkState::BinaryMissing => {
            let lbl = gtk4::Label::new(Some(&ctrl.translate("cli_binary_missing")));
            lbl.add_css_class("cp-cli-status-unavailable");
            lbl.set_valign(gtk4::Align::Center);
            Some(lbl.upcast())
        }
        _ => None,
    };

    let status_opts = SettingRowOptions {
        is_small: false,
        title_max_lines: 1,
        title_ellipsize: pango::EllipsizeMode::End,
        subtitle_max_lines: 4,
        subtitle_ellipsize: pango::EllipsizeMode::None,
    };
    root.append(&setting_section_card(
        vec![setting_list_item_with_options(
            Some((CrossPasteIcon::Terminal, palette.icon_colors.green)),
            &ctrl.translate(CliToolPresentation::title_key(state)),
            Some(&ctrl.translate(CliToolPresentation::subtitle_key(state, is_debug))),
            trailing,
            false,
            status_opts,
            None,
        )],
        DIVIDER_INSET_NORMAL,
    ));

    // Card 2: Executable path
    root.append(&section_header(
        &ctrl.translate("executable_path"),
        16,
        None,
    ));
    let path_card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    path_card.add_css_class("cp-setting-card");
    path_card.set_overflow(gtk4::Overflow::Hidden);
    let path_inner = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    path_inner.set_margin_top(16);
    path_inner.set_margin_bottom(16);
    path_inner.set_margin_start(16);
    path_inner.set_margin_end(16);

    let bin_path = status
        .as_ref()
        .and_then(|s| s.binary_path.as_deref())
        .filter(|p| !p.is_empty());
    if let Some(path) = bin_path {
        let lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(path)));
        lbl.add_css_class("cp-code-text");
        lbl.set_xalign(0.0);
        lbl.set_wrap(true);
        lbl.set_wrap_mode(pango::WrapMode::WordChar);
        lbl.set_selectable(true);
        path_inner.append(&lbl);
    } else if state == CliSymlinkState::Probing {
        let lbl = gtk4::Label::new(Some("…"));
        lbl.add_css_class("cp-code-text");
        lbl.set_xalign(0.0);
        path_inner.append(&lbl);
    } else {
        let lbl = gtk4::Label::new(Some(&ctrl.translate("cli_binary_missing")));
        lbl.add_css_class("cp-cli-status-unavailable");
        lbl.set_xalign(0.0);
        lbl.set_wrap(true);
        path_inner.append(&lbl);
    }
    path_card.append(&path_inner);
    root.append(&path_card);

    // Card 3: Shell availability
    root.append(&section_header(
        &ctrl.translate("shell_availability"),
        16,
        None,
    ));
    let shells = status.map(|s| s.shells).unwrap_or_default();
    let mut sh_rows: Vec<gtk4::Widget> = Vec::new();
    if shells.is_empty() && state == CliSymlinkState::Probing {
        sh_rows.push(build_cli_shell_row("…", None, false, ""));
    } else {
        for sh in shells {
            let status_txt = ctrl.translate(if sh.available {
                "available"
            } else {
                "unavailable"
            });
            sh_rows.push(build_cli_shell_row(
                &sh.shell,
                sh.resolved_path.as_deref(),
                sh.available,
                &status_txt,
            ));
        }
    }
    if !sh_rows.is_empty() {
        root.append(&setting_section_card(sh_rows, 16));
    }

    root.upcast()
}

fn build_cli_shell_row(
    shell: &str,
    resolved_path: Option<&str>,
    available: bool,
    status_text: &str,
) -> gtk4::Widget {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    row.add_css_class("cp-cli-shell-row");
    row.set_valign(gtk4::Align::Center);

    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    col.set_hexpand(true);
    col.set_valign(gtk4::Align::Center);

    let sh_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(shell)));
    sh_lbl.add_css_class("cp-cli-shell-name");
    sh_lbl.set_xalign(0.0);
    sh_lbl.set_single_line_mode(true);
    col.append(&sh_lbl);

    if let Some(path) = resolved_path
        && !path.is_empty()
    {
        let p_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(path)));
        p_lbl.add_css_class("cp-cli-shell-path");
        p_lbl.set_xalign(0.0);
        p_lbl.set_single_line_mode(true);
        p_lbl.set_ellipsize(pango::EllipsizeMode::Middle);
        col.append(&p_lbl);
    }
    row.append(&col);

    if !status_text.is_empty() {
        let st_lbl = gtk4::Label::new(Some(status_text));
        st_lbl.add_css_class(if available {
            "cp-cli-status-available"
        } else {
            "cp-cli-status-unavailable"
        });
        st_lbl.set_valign(gtk4::Align::Center);
        row.append(&st_lbl);
    }

    row.upcast()
}
