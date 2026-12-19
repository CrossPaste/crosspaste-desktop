//! Changelog, About, and Share pages plus SharePlatform URL formatting.

use super::*;

// ============================================================================
// Change Log Page (`ChangeLogContentView.kt` / macOS `ChangeLogView`
// / Windows `ChangeLogPageView`)
// ============================================================================

pub fn build_changelog_page(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 16);
    root.set_margin_bottom(8);

    if let Some(eval) = ctrl.stores.update_check.borrow().latest_update().cloned()
        && eval.has_update
    {
        let banner = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
        banner.add_css_class("cp-changelog-update-banner");

        let title = gtk4::Label::new(Some(&format!(
            "{} v{}",
            ctrl.translate("update_available"),
            sanitize_for_gtk_label(&eval.latest_version)
        )));
        title.add_css_class("cp-changelog-update-title");
        title.set_xalign(0.0);
        title.set_wrap(true);
        banner.append(&title);

        let dl_btn = gtk4::Button::with_label(&ctrl.translate("update_download"));
        dl_btn.add_css_class("cp-dialog-filled-btn");
        dl_btn.set_halign(gtk4::Align::Start);
        let open_ext = ctrl.callbacks.on_open_external.clone();
        let url = eval.release_url;
        dl_btn.connect_clicked(move |_| open_ext(&url));
        banner.append(&dl_btn);

        root.append(&banner);
    }

    let entries = ctrl.load_changelog_entries();
    let current_ver = ctrl
        .stores
        .settings
        .borrow()
        .snapshot()
        .map(|s| s.app_version.clone())
        .unwrap_or_default();

    let selection = select_changelog_entries(&entries, &current_ver);
    let primary = selection.primary;
    let remaining = selection.remaining;
    if let Some(entry) = primary {
        root.append(&build_changelog_entry_section(ctrl, &entry));

        let expanded = ctrl.changelog_expanded.get();
        if expanded {
            for entry in &remaining {
                root.append(&row_divider(0));
                root.append(&build_changelog_entry_section(ctrl, entry));
            }
        }

        if !remaining.is_empty() {
            let toggle_key = if expanded {
                "changelog_show_less"
            } else {
                "changelog_view_full"
            };
            let toggle_btn = gtk4::Button::with_label(&ctrl.translate(toggle_key));
            toggle_btn.add_css_class("cp-changelog-toggle-btn");
            toggle_btn.set_halign(gtk4::Align::Start);
            {
                let c = ctrl.clone();
                toggle_btn.connect_clicked(move |_| {
                    c.changelog_expanded.set(!c.changelog_expanded.get());
                    c.render_content();
                });
            }
            root.append(&toggle_btn);
        }
    } else {
        let empty = gtk4::Label::new(Some(&ctrl.translate("change_log_desc")));
        empty.add_css_class("cp-muted");
        empty.set_halign(gtk4::Align::Center);
        empty.set_margin_top(48);
        empty.set_margin_bottom(48);
        root.append(&empty);
    }

    root.upcast()
}

fn build_changelog_entry_section(
    ctrl: &Rc<MainWindowController>,
    entry: &crosspaste_ui_core::ChangelogEntry,
) -> gtk4::Box {
    let section = gtk4::Box::new(gtk4::Orientation::Vertical, 8);

    let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let ver = gtk4::Label::new(Some(&format!(
        "v{}",
        sanitize_for_gtk_label(&entry.version)
    )));
    ver.add_css_class("cp-changelog-version");
    ver.set_xalign(0.0);
    ver.set_valign(gtk4::Align::Baseline);
    header.append(&ver);

    let date = gtk4::Label::new(Some(&sanitize_for_gtk_label(&entry.date)));
    date.add_css_class("cp-changelog-date");
    date.set_valign(gtk4::Align::Baseline);
    header.append(&date);
    section.append(&header);

    for line in &entry.body {
        match parse_changelog_line(line) {
            ChangelogLineKind::Blank => {
                let spacer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
                spacer.set_size_request(-1, 6);
                section.append(&spacer);
            }
            ChangelogLineKind::Heading { text: heading } => {
                let lbl = build_changelog_inline_label(ctrl, &heading, "cp-changelog-heading");
                section.append(&lbl);
            }
            ChangelogLineKind::Bullet { text: content } => {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                let dot = gtk4::Label::new(Some("•"));
                dot.add_css_class("cp-changelog-body");
                dot.set_valign(gtk4::Align::Start);
                row.append(&dot);

                let lbl = build_changelog_inline_label(ctrl, &content, "cp-changelog-body");
                lbl.set_hexpand(true);
                row.append(&lbl);
                section.append(&row);
            }
            ChangelogLineKind::Body { text } => {
                let lbl = build_changelog_inline_label(ctrl, &text, "cp-changelog-body");
                lbl.set_margin_start(10);
                section.append(&lbl);
            }
        }
    }

    section
}

fn build_changelog_inline_label(
    ctrl: &Rc<MainWindowController>,
    text: &str,
    css_class: &str,
) -> gtk4::Label {
    let markup = build_changelog_pango_markup(text);
    let lbl = gtk4::Label::new(None);
    lbl.add_css_class(css_class);
    lbl.set_markup(&markup);
    lbl.set_xalign(0.0);
    lbl.set_wrap(true);
    lbl.set_wrap_mode(pango::WrapMode::WordChar);
    let open_ext = ctrl.callbacks.on_open_external.clone();
    lbl.connect_activate_link(move |_, uri| {
        open_ext(uri);
        glib::Propagation::Stop
    });
    lbl
}

fn build_changelog_pango_markup(line: &str) -> String {
    let mut out = String::new();
    for seg in parse_changelog_inline(line) {
        match seg {
            ChangelogInlineSegment::Text { value: t } => {
                out.push_str(&glib::markup_escape_text(&sanitize_for_gtk_label(&t)));
            }
            ChangelogInlineSegment::Bold { value: b } => {
                out.push_str("<b>");
                out.push_str(&glib::markup_escape_text(&sanitize_for_gtk_label(&b)));
                out.push_str("</b>");
            }
            ChangelogInlineSegment::Link { url, display } => {
                let u = glib::markup_escape_text(&url);
                let d = glib::markup_escape_text(&sanitize_for_gtk_label(&display));
                out.push_str(&format!("<a href=\"{u}\">{d}</a>"));
            }
        }
    }
    out
}

// ============================================================================
// About Page (1:1 Kotlin AboutContentView.kt / macOS / Windows parity)
// ============================================================================

pub fn build_about_page(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    // Mirror macOS `AboutSettingsView` (`VStack(spacing: 0)`) and Windows `BuildAboutView`
    // compact spacing so all sections (brand, resources, support, footer) fit cleanly inside
    // the default 636 px content pane without vertical scrolling, while retaining the outer
    // `PolicyType::Automatic` ScrolledWindow fallback for clamped short screens.
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    let palette = ctrl.palette.get();
    let settings = ctrl.stores.settings.borrow().snapshot().cloned();
    let debug_mode = settings.as_ref().is_some_and(|s| s.enable_debug_mode);
    let version = settings
        .as_ref()
        .map(|s| s.app_version.clone())
        .or_else(|| ctrl.app_version())
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned());

    // Brand section
    let brand = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    brand.set_halign(gtk4::Align::Center);
    brand.set_margin_top(6);
    brand.set_margin_bottom(12);

    let on_debug_toggle: Rc<dyn Fn()> = {
        let c = ctrl.clone();
        Rc::new(move || {
            let next_debug = !c
                .stores
                .settings
                .borrow()
                .snapshot()
                .is_some_and(|s| s.enable_debug_mode);
            c.update_settings_patch(SettingsPatch {
                enable_debug_mode: Some(next_debug),
                ..Default::default()
            });
        })
    };
    let logo = build_animated_crosspaste_logo(palette.brand_gradient, 64, Some(on_debug_toggle));
    brand.append(&logo);

    let name_lbl = gtk4::Label::new(Some(if debug_mode {
        "CrossPaste [Debug]"
    } else {
        "CrossPaste"
    }));
    name_lbl.add_css_class("cp-about-title");
    name_lbl.set_margin_top(8);
    brand.append(&name_lbl);

    let ver_lbl = gtk4::Label::new(Some(&format!("Version {version}")));
    ver_lbl.add_css_class("cp-about-version");
    ver_lbl.set_margin_top(2);
    brand.append(&ver_lbl);

    // Social circles (GitHub, X, Website) — sized & styled to match macOS/Windows.
    let social_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 14);
    social_row.set_halign(gtk4::Align::Center);
    social_row.set_margin_top(10);

    let web_url = CrossPasteWebUrl::web_url(ctrl.stores.locale.borrow().locale_code(), "");
    let official_website_label = ctrl.translate("official_website");
    let socials = [
        (
            CrossPasteIcon::BrandGithub,
            18,
            "GitHub".to_owned(),
            CrossPasteWebUrl::GITHUB_URL.to_owned(),
        ),
        (
            CrossPasteIcon::BrandX,
            14,
            "X".to_owned(),
            CrossPasteWebUrl::TWITTER_URL.to_owned(),
        ),
        (
            CrossPasteIcon::Language,
            18,
            official_website_label.clone(),
            web_url.clone(),
        ),
    ];
    for (ic, icon_px, label, url) in socials {
        let btn = gtk4::Button::new();
        btn.add_css_class("cp-social-circle");
        btn.set_size_request(36, 36);
        btn.set_halign(gtk4::Align::Center);
        btn.set_valign(gtk4::Align::Center);
        btn.set_tooltip_text(Some(&label));
        btn.update_property(&[gtk4::accessible::Property::Label(&label)]);
        let img = icon_image(ic, icon_px);
        img.set_halign(gtk4::Align::Center);
        img.set_valign(gtk4::Align::Center);
        btn.set_child(Some(&img));
        let open_ext = ctrl.callbacks.on_open_external.clone();
        btn.connect_clicked(move |_| open_ext(&url));
        social_row.append(&btn);
    }
    brand.append(&social_row);
    root.append(&brand);

    // Resources section
    let res_header = section_header(&ctrl.translate("resources"), 0, None);
    res_header.set_margin_bottom(6);
    root.append(&res_header);

    let open_web = ctrl.callbacks.on_open_external.clone();
    let web_url_c = web_url;
    let open_tut = ctrl.callbacks.on_open_external.clone();
    let tut_url = CrossPasteWebUrl::tutorial_url(ctrl.stores.locale.borrow().locale_code());
    let c_cl = ctrl.clone();
    let res_rows = vec![
        about_nav_row(
            CrossPasteIcon::Language,
            palette.icon_colors.blue,
            &official_website_label,
            &ctrl.translate("official_website_desc"),
            Box::new(move || open_web(&web_url_c)),
        ),
        about_nav_row(
            CrossPasteIcon::School,
            palette.icon_colors.green,
            &ctrl.translate("getting_started"),
            &ctrl.translate("getting_started_desc"),
            Box::new(move || open_tut(&tut_url)),
        ),
        about_nav_row(
            CrossPasteIcon::AutoAwesome,
            palette.icon_colors.purple,
            &ctrl.translate("change_log"),
            &ctrl.translate("change_log_desc"),
            Box::new(move || c_cl.navigate_and_clear_stack(MainWindowRoute::ChangeLog, None)),
        ),
    ];
    root.append(&setting_section_card(res_rows, DIVIDER_INSET_NORMAL));

    // Support section
    let sup_header = section_header(&ctrl.translate("support"), 12, None);
    sup_header.set_margin_bottom(6);
    root.append(&sup_header);

    let open_issue = ctrl.callbacks.on_open_external.clone();
    let open_mail = ctrl.callbacks.on_open_external.clone();
    let sup_rows = vec![
        about_nav_row(
            CrossPasteIcon::Feedback,
            palette.icon_colors.amber,
            &ctrl.translate("feedback"),
            &ctrl.translate("feedback_desc"),
            Box::new(move || open_issue(CrossPasteWebUrl::ISSUE_TRACKER_URL)),
        ),
        about_nav_row(
            CrossPasteIcon::Mail,
            palette.icon_colors.cyan,
            &ctrl.translate("contact_us"),
            &ctrl.translate("contact_us_desc"),
            Box::new(move || open_mail(&CrossPasteWebUrl::support_mailto_url())),
        ),
    ];
    root.append(&setting_section_card(sup_rows, DIVIDER_INSET_NORMAL));

    // Footer
    let footer = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    footer.set_halign(gtk4::Align::Center);
    footer.set_margin_top(12);
    footer.set_margin_bottom(0);

    let made_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 5);
    made_row.set_halign(gtk4::Align::Center);
    made_row.set_valign(gtk4::Align::Center);

    let made_prefix = gtk4::Label::new(Some("Made with"));
    made_prefix.add_css_class("cp-about-footer-text");
    let heart_icon = icon_image(CrossPasteIcon::Favorite, 12);
    heart_icon.add_css_class("cp-about-heart");
    heart_icon.set_valign(gtk4::Align::Center);
    let made_suffix = gtk4::Label::new(Some("by CrossPaste Team"));
    made_suffix.add_css_class("cp-about-footer-text");

    made_row.append(&made_prefix);
    made_row.append(&heart_icon);
    made_row.append(&made_suffix);
    footer.append(&made_row);

    let copy = gtk4::Label::new(Some("© 2024 Compile Future"));
    copy.add_css_class("cp-about-footer-text");
    footer.append(&copy);
    root.append(&footer);

    root.upcast()
}

fn about_nav_row(
    icon: CrossPasteIcon,
    icon_color: crosspaste_ui_core::IconColorPair,
    title: &str,
    subtitle: &str,
    on_click: Box<dyn Fn()>,
) -> gtk4::Widget {
    let row = setting_list_item_with_options(
        Some((icon, icon_color)),
        title,
        Some(subtitle),
        None,
        true,
        SettingRowOptions::single_line_subtitle(),
        Some(on_click),
    );
    row.add_css_class("cp-about-row");
    row
}

// ============================================================================
// Share Page (1:1 Kotlin `ShareContentView.kt` / macOS `ShareRouteView`
// / Windows `BuildShareView`)
// ============================================================================

pub fn build_share_page(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 32);
    root.set_valign(gtk4::Align::Start);
    root.set_vexpand(false);
    // Outer `content_container` already provides 16px horizontal and 16px bottom margins
    // (0px top). Add 16px horizontal, 32px top, and 16px bottom to reach exact 32px
    // (`xxLarge`) outer padding on all sides matching Kotlin `ShareScreen`, macOS
    // `ShareRouteView`, and Windows `BuildShareView`.
    root.set_margin_start(16);
    root.set_margin_end(16);
    root.set_margin_top(32);
    root.set_margin_bottom(16);

    let palette = ctrl.palette.get();
    let locale = ctrl.stores.locale.borrow().locale_code().to_owned();
    let download_url = CrossPasteWebUrl::download_url(&locale);
    let share_title = ctrl.translate("share_title");
    let share_content = ctrl.translate("share_content");
    let share_text = format!("{share_content}\n{download_url}");

    // 1. Share text preview card (`SettingSectionCard` + `padding(16)` + top-trailing 24px primary Share icon)
    let text_card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    text_card.add_css_class("cp-setting-card");
    text_card.set_overflow(gtk4::Overflow::Hidden);
    text_card.set_valign(gtk4::Align::Start);
    text_card.set_vexpand(false);

    let preview_overlay = gtk4::Overlay::new();
    preview_overlay.set_margin_top(16);
    preview_overlay.set_margin_bottom(16);
    preview_overlay.set_margin_start(16);
    preview_overlay.set_margin_end(16);

    let sanitized_share_text = sanitize_for_gtk_label(&share_text);
    let text_lbl = gtk4::Label::new(Some(&sanitized_share_text));
    text_lbl.add_css_class("cp-share-preview-text");
    text_lbl.set_xalign(0.0);
    text_lbl.set_yalign(0.0);
    text_lbl.set_wrap(true);
    text_lbl.set_wrap_mode(pango::WrapMode::WordChar);
    text_lbl.set_selectable(true);
    // Clear any initial selection while keeping the label focusable so dragging to select text
    // focuses the label and allows Ctrl+C copying (initial route focus is placed on the sidebar).
    text_lbl.select_region(0, 0);
    text_lbl.set_hexpand(true);
    text_lbl.set_margin_end(32);
    preview_overlay.set_child(Some(&text_lbl));

    let share_ic = icon_image(CrossPasteIcon::Share, 24);
    let primary_css = format_css_u32(palette.scheme.primary);
    apply_inline_css(&share_ic, &format!("image {{ color: {primary_css}; }}"));
    share_ic.set_halign(gtk4::Align::End);
    share_ic.set_valign(gtk4::Align::Start);
    share_ic.set_can_target(false);
    preview_overlay.add_overlay(&share_ic);

    text_card.append(&preview_overlay);
    root.append(&text_card);

    // 2. 4x2 Share platforms grid card (`60×60` 16px rounded pastel tiles, 32px icons,
    //    24px row spacing, 16px column spacing matching Kotlin/macOS/Windows 1:1)
    let grid_card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    grid_card.add_css_class("cp-setting-card");
    grid_card.set_overflow(gtk4::Overflow::Hidden);
    grid_card.set_valign(gtk4::Align::Start);
    grid_card.set_vexpand(false);

    let grid = gtk4::Grid::new();
    grid.set_row_spacing(24);
    grid.set_column_spacing(16);
    grid.set_column_homogeneous(true);
    grid.set_valign(gtk4::Align::Start);
    grid.set_vexpand(false);
    grid.set_margin_top(16);
    grid.set_margin_bottom(16);
    grid.set_margin_start(16);
    grid.set_margin_end(16);

    for (idx, platform) in SharePlatform::ALL.iter().enumerate() {
        let col = (idx % 4) as i32;
        let row = (idx / 4) as i32;
        let bg_argb = platform.badge_background_argb();
        let tint_argb = platform.icon_tint_argb();

        let btn = gtk4::Button::new();
        btn.add_css_class("cp-share-tile-btn");
        btn.set_hexpand(true);
        btn.set_vexpand(false);
        btn.set_valign(gtk4::Align::Start);
        btn.set_cursor_from_name(Some("pointer"));
        btn.update_property(&[gtk4::accessible::Property::Label(platform.name())]);

        let tile = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        tile.set_halign(gtk4::Align::Center);
        tile.set_valign(gtk4::Align::Center);
        tile.set_vexpand(false);

        let icon_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        icon_box.add_css_class("cp-share-tile-badge");
        icon_box.set_size_request(60, 60);
        icon_box.set_halign(gtk4::Align::Center);
        icon_box.set_valign(gtk4::Align::Center);
        icon_box.set_hexpand(false);
        icon_box.set_vexpand(false);
        let bg_css = format_css_u32(bg_argb);
        let tile_css = if let Some(fg_argb) = tint_argb {
            let fg_css = format_css_u32(fg_argb);
            format!(
                "box {{ background-color: {bg_css}; color: {fg_css}; min-width: 60px; min-height: 60px; border-radius: 16px; }}"
            )
        } else {
            format!(
                "box {{ background-color: {bg_css}; min-width: 60px; min-height: 60px; border-radius: 16px; }}"
            )
        };
        apply_inline_css(&icon_box, &tile_css);

        let img = icon_image(share_platform_icon(*platform), 32);
        if let Some(fg_argb) = tint_argb {
            let fg_css = format_css_u32(fg_argb);
            apply_inline_css(&img, &format!("image {{ color: {fg_css}; }}"));
        }
        img.set_halign(gtk4::Align::Center);
        img.set_valign(gtk4::Align::Center);
        img.set_hexpand(true);
        img.set_vexpand(false);
        icon_box.append(&img);
        tile.append(&icon_box);

        let lbl = gtk4::Label::new(Some(platform.name()));
        lbl.add_css_class("cp-share-tile-label");
        lbl.set_halign(gtk4::Align::Center);
        lbl.set_single_line_mode(true);
        lbl.set_ellipsize(pango::EllipsizeMode::End);
        tile.append(&lbl);

        btn.set_child(Some(&tile));
        {
            let c = ctrl.clone();
            let plat = *platform;
            let title_c = share_title.clone();
            let content_c = share_content.clone();
            let url_c = download_url.clone();
            btn.connect_clicked(move |_| {
                c.trigger_share_platform(plat, title_c.clone(), content_c.clone(), url_c.clone());
            });
        }
        grid.attach(&btn, col, row, 1, 1);
    }

    grid_card.append(&grid);
    root.append(&grid_card);

    root.upcast()
}

pub use crosspaste_ui_core::{SHARE_COPY_BEFORE_OPEN_DELAY_MS, SharePlatform};

fn share_platform_icon(platform: SharePlatform) -> CrossPasteIcon {
    match platform {
        SharePlatform::X => CrossPasteIcon::BrandX,
        SharePlatform::Weibo => CrossPasteIcon::BrandWeibo,
        SharePlatform::Facebook => CrossPasteIcon::BrandFacebook,
        SharePlatform::Reddit => CrossPasteIcon::BrandReddit,
        SharePlatform::LinkedIn => CrossPasteIcon::BrandLinkedin,
        SharePlatform::Telegram => CrossPasteIcon::BrandTelegram,
        SharePlatform::Mail => CrossPasteIcon::CustomMail,
        SharePlatform::Clipboard => CrossPasteIcon::ContentPaste,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crosspaste_ui_core::SharePayload;

    #[test]
    fn changelog_inline_parser_handles_bold_and_links() {
        let segs =
            parse_changelog_inline("Added **MCP server** (see https://crosspaste.com/en/FAQ).");
        assert_eq!(
            segs,
            vec![
                ChangelogInlineSegment::Text {
                    value: "Added ".into(),
                },
                ChangelogInlineSegment::Bold {
                    value: "MCP server".into(),
                },
                ChangelogInlineSegment::Text {
                    value: " (see ".into(),
                },
                ChangelogInlineSegment::Link {
                    url: "https://crosspaste.com/en/FAQ".into(),
                    display: "https://crosspaste.com/en/FAQ".into(),
                },
                ChangelogInlineSegment::Text { value: ").".into() },
            ]
        );
    }

    #[test]
    fn share_platforms_match_kotlin_eight_entries() {
        assert_eq!(SharePlatform::ALL.len(), 8);
        let payload = SharePayload::new(
            "Try CrossPaste".into(),
            "Hello world".into(),
            "https://crosspaste.com/en/download".into(),
        );
        let url = SharePlatform::X.build_url(&payload).unwrap();
        assert_eq!(
            url,
            "https://x.com/intent/post?text=Hello%20world%0Ahttps%3A%2F%2Fcrosspaste.com%2Fen%2Fdownload"
        );
        let tg = SharePlatform::Telegram.build_url(&payload).unwrap();
        assert_eq!(
            tg,
            "https://t.me/share/url?url=https%3A%2F%2Fcrosspaste.com%2Fen%2Fdownload&text=Hello%20world"
        );
        let short = SharePayload::new("t".into(), "x".into(), "u".into());
        assert_eq!(
            SharePlatform::Mail.build_url(&short).as_deref(),
            Some("mailto:")
        );
        assert!(SharePlatform::Clipboard.build_url(&short).is_none());

        assert!(SharePlatform::Facebook.copies_before_opening());
        assert!(SharePlatform::LinkedIn.copies_before_opening());
        assert!(SharePlatform::Mail.copies_before_opening());
        assert!(SharePlatform::Clipboard.copies_before_opening());
        assert!(!SharePlatform::X.copies_before_opening());
        assert!(!SharePlatform::Weibo.copies_before_opening());
        assert!(!SharePlatform::Reddit.copies_before_opening());
        assert!(!SharePlatform::Telegram.copies_before_opening());

        // Multicolor brand SVGs preserve original colors; symbolic icons receive explicit tints.
        assert!(SharePlatform::Weibo.icon_tint_argb().is_none());
        assert!(SharePlatform::Facebook.icon_tint_argb().is_none());
        assert!(SharePlatform::Reddit.icon_tint_argb().is_none());
        assert!(SharePlatform::LinkedIn.icon_tint_argb().is_none());
        assert!(SharePlatform::Telegram.icon_tint_argb().is_none());
        assert_eq!(SharePlatform::X.icon_tint_argb(), Some(0xFF00_0000));
        assert_eq!(SharePlatform::Mail.icon_tint_argb(), Some(0xFF42_85F4));
        assert_eq!(SharePlatform::Clipboard.icon_tint_argb(), Some(0xFF5F_6368));

        // Open-failure toast parity: Mail uses `failed_to_open_email_client` without URL body;
        // browser targets use `failed_to_open_link` with the target URL as body.
        assert_eq!(
            SharePlatform::Mail.open_failure_notification("mailto:"),
            ("failed_to_open_email_client", None)
        );
        assert_eq!(
            SharePlatform::X.open_failure_notification("https://x.com/intent/post?text=hi"),
            (
                "failed_to_open_link",
                Some("https://x.com/intent/post?text=hi".to_owned())
            )
        );
    }

    #[test]
    fn changelog_line_parser_classifies_headings_bullets_blanks_and_body() {
        assert_eq!(parse_changelog_line("   "), ChangelogLineKind::Blank);
        assert_eq!(
            parse_changelog_line("## New Features "),
            ChangelogLineKind::Heading {
                text: "New Features".into(),
            }
        );
        assert_eq!(
            parse_changelog_line("  - Added **MCP** support"),
            ChangelogLineKind::Bullet {
                text: "Added **MCP** support".into(),
            }
        );
        assert_eq!(
            parse_changelog_line("Additional details"),
            ChangelogLineKind::Body {
                text: "Additional details".into(),
            }
        );
    }
}
