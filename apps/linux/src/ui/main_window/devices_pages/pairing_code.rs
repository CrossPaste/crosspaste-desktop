//! Pairing Code page (QR bitmap + Pairing v3 acceptance countdown).

use super::*;

// ============================================================================
// Pairing Code Page (`PairingCodeContentView.kt` 1:1)
// ============================================================================

/// Weak widget handles for the mounted `PairingCode` page so the countdown timer and QR payload
/// rotations update in place without rebuilding the page or losing switch focus.
#[derive(Clone)]
pub struct ActivePairingCodeView {
    locked_banner: glib::WeakRef<gtk4::Box>,
    qr_container: glib::WeakRef<gtk4::Box>,
    qr_expiry_label: glib::WeakRef<gtk4::Label>,
    rendered_payload: Rc<RefCell<Option<String>>>,
}

impl ActivePairingCodeView {
    fn sync_from_snapshot(
        &self,
        ctrl: &MainWindowController,
        snapshot: Option<&DevicesSnapshot>,
        now_ms: i64,
    ) -> bool {
        let (Some(locked_banner), Some(qr_container), Some(qr_lbl)) = (
            self.locked_banner.upgrade(),
            self.qr_container.upgrade(),
            self.qr_expiry_label.upgrade(),
        ) else {
            return false;
        };

        let is_locked = snapshot.is_some_and(|s| s.acceptance_locked);
        locked_banner.set_visible(is_locked);

        let next_payload = snapshot
            .and_then(|s| s.qr_code_payload.as_deref())
            .filter(|p| !p.is_empty())
            .map(ToOwned::to_owned);
        if *self.rendered_payload.borrow() != next_payload {
            *self.rendered_payload.borrow_mut() = next_payload.clone();
            populate_qr_box(&qr_container, next_payload.as_deref());
        }

        let expires_at = snapshot.map_or(0, |s| s.qr_code_expires_at);
        let secs = PairingCodeMetrics::qr_seconds_remaining(expires_at, now_ms);
        qr_lbl.set_text(&ctrl.translate_arg("qr_expiry_info", "seconds", &secs.to_string()));
        true
    }
}

/// Refreshes the mounted `PairingCode` countdown, lock banner, and QR bitmap in place.
pub fn refresh_pairing_code_countdown(ctrl: &MainWindowController) -> bool {
    let view = ctrl.active_pairing_code_view.borrow().clone();
    if let Some(view) = view {
        let store = ctrl.stores.devices.borrow();
        if view.sync_from_snapshot(ctrl, store.snapshot(), now_epoch_ms()) {
            return true;
        }
        drop(store);
        ctrl.active_pairing_code_view.borrow_mut().take();
    }
    false
}

fn populate_qr_box(qr_box: &gtk4::Box, payload: Option<&str>) {
    while let Some(child) = qr_box.first_child() {
        qr_box.remove(&child);
    }
    if let Some(text) = payload
        && let Some(qr_rgba) = render_qr_code_rgba(
            text,
            PairingCodeMetrics::QR_BITMAP_SIZE,
            PairingCodeMetrics::QR_QUIET_ZONE_MODULES,
        )
    {
        let mut argb = Vec::with_capacity(qr_rgba.rgba.len());
        for &[r, g, b, a] in qr_rgba.rgba.as_chunks::<4>().0 {
            let pixel =
                (u32::from(a) << 24) | (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b);
            argb.extend_from_slice(&pixel.to_ne_bytes());
        }
        let src_w = qr_rgba.width;
        let src_h = qr_rgba.height;
        if let Ok(stride) = gtk4::cairo::Format::ARgb32.stride_for_width(src_w as u32)
            && let Ok(surface) = gtk4::cairo::ImageSurface::create_for_data(
                argb,
                gtk4::cairo::Format::ARgb32,
                src_w,
                src_h,
                stride,
            )
        {
            // Use a fixed-size DrawingArea rather than GtkPicture: GtkPicture reports the
            // 512x512 texture's intrinsic width as its natural width, stretching the white
            // rounded card wider than tall and creating oversized left/right padding.
            let area = gtk4::DrawingArea::new();
            area.set_content_width(QR_DISPLAY_SIZE);
            area.set_content_height(QR_DISPLAY_SIZE);
            area.set_hexpand(false);
            area.set_vexpand(false);
            area.set_halign(gtk4::Align::Center);
            area.set_valign(gtk4::Align::Center);
            area.set_draw_func(move |_, cr, width, height| {
                if width <= 0 || height <= 0 {
                    return;
                }
                cr.set_source_rgb(1.0, 1.0, 1.0);
                let _ = cr.paint();

                let side = f64::from(width.min(height));
                let ox = (f64::from(width) - side) * 0.5;
                let oy = (f64::from(height) - side) * 0.5;
                cr.translate(ox, oy);
                cr.scale(side / f64::from(src_w), side / f64::from(src_h));
                let _ = cr.set_source_surface(&surface, 0.0, 0.0);
                cr.source().set_filter(gtk4::cairo::Filter::Good);
                let _ = cr.paint();
            });
            qr_box.append(&area);
            return;
        }
    }

    let spinner_ic = icon_image(CrossPasteIcon::Autorenew, 40);
    spinner_ic.add_css_class("cp-spinning");
    spinner_ic.set_halign(gtk4::Align::Center);
    spinner_ic.set_valign(gtk4::Align::Center);
    spinner_ic.set_hexpand(true);
    spinner_ic.set_vexpand(true);
    qr_box.append(&spinner_ic);
}

pub fn build_pairing_code_page(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    let snapshot = ctrl.stores.devices.borrow().snapshot().cloned();
    let now_ms = now_epoch_ms();

    let outer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    outer.add_css_class("cp-pairing-page-card");
    outer.set_hexpand(true);
    outer.set_vexpand(true);
    outer.set_overflow(gtk4::Overflow::Hidden);

    let inner = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    inner.set_margin_start(32);
    inner.set_margin_end(32);
    inner.set_margin_top(16);
    inner.set_margin_bottom(16);
    inner.set_valign(gtk4::Align::Center);
    inner.set_vexpand(true);
    inner.set_hexpand(true);

    // 1. Top QR scanner icon badge (48x48, 16px radius)
    let badge = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    badge.add_css_class("cp-pairing-scanner-badge");
    badge.set_size_request(48, 48);
    badge.set_hexpand(false);
    badge.set_vexpand(false);
    badge.set_halign(gtk4::Align::Center);
    let badge_ic = icon_image(CrossPasteIcon::QrCodeScanner, 32);
    badge_ic.set_halign(gtk4::Align::Center);
    badge_ic.set_valign(gtk4::Align::Center);
    badge_ic.set_hexpand(true);
    badge_ic.set_vexpand(true);
    badge.append(&badge_ic);
    inner.append(&badge);

    // 2. Conditional acceptance-window locked banner
    let locked_banner = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    locked_banner.add_css_class("cp-pairing-locked-banner");
    locked_banner.set_margin_top(16);
    let locked_lbl = gtk4::Label::new(Some(&ctrl.translate("pairing_v3_window_locked")));
    locked_lbl.set_wrap(true);
    locked_lbl.set_justify(gtk4::Justification::Center);
    locked_lbl.set_halign(gtk4::Align::Center);
    locked_banner.append(&locked_lbl);
    inner.append(&locked_banner);

    // 3. Title (`headlineSmall` 24px Bold) + Subtitle (`bodySmall` 12px)
    let title = gtk4::Label::new(Some(&ctrl.translate("qr_scan_title")));
    title.add_css_class("cp-pairing-title");
    title.set_margin_top(16);
    title.set_halign(gtk4::Align::Center);
    title.set_justify(gtk4::Justification::Center);
    title.set_wrap(true);
    inner.append(&title);

    let subtitle = gtk4::Label::new(Some(&ctrl.translate("qr_scan_instruction")));
    subtitle.add_css_class("cp-pairing-subtitle");
    subtitle.set_margin_top(8);
    subtitle.set_halign(gtk4::Align::Center);
    subtitle.set_justify(gtk4::Justification::Center);
    subtitle.set_wrap(true);
    inner.append(&subtitle);

    // 4. Elevated white QR card (240x240, 24px radius, clipped)
    let qr_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    qr_box.add_css_class("cp-pairing-qr-box");
    qr_box.set_size_request(QR_DISPLAY_SIZE, QR_DISPLAY_SIZE);
    qr_box.set_hexpand(false);
    qr_box.set_vexpand(false);
    qr_box.set_halign(gtk4::Align::Center);
    qr_box.set_valign(gtk4::Align::Center);
    qr_box.set_margin_top(16);
    qr_box.set_overflow(gtk4::Overflow::Hidden);
    let initial_payload = snapshot
        .as_ref()
        .and_then(|s| s.qr_code_payload.as_deref())
        .filter(|p| !p.is_empty())
        .map(ToOwned::to_owned);
    populate_qr_box(&qr_box, initial_payload.as_deref());
    inner.append(&qr_box);

    // 5. Security protection row (`VerifiedUser` 16px + 11px label)
    let sec_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    sec_row.set_halign(gtk4::Align::Center);
    sec_row.set_margin_top(16);
    let sec_ic = icon_image(CrossPasteIcon::VerifiedUser, 16);
    sec_ic.add_css_class("cp-pairing-security-icon");
    let sec_lbl = gtk4::Label::new(Some(&ctrl.translate("qr_security_protection")));
    sec_lbl.add_css_class("cp-pairing-security-text");
    sec_row.append(&sec_ic);
    sec_row.append(&sec_lbl);
    inner.append(&sec_row);

    // 6. Live 30s expiry countdown
    let qr_expiry_label = gtk4::Label::new(None);
    qr_expiry_label.add_css_class("cp-pairing-expiry-text");
    qr_expiry_label.set_halign(gtk4::Align::Center);
    qr_expiry_label.set_margin_top(8);
    inner.append(&qr_expiry_label);

    // 7. Inline transparent `allow_remote_show_pairing_code` switch row
    if let Some(settings) = ctrl.stores.settings.borrow().snapshot().cloned() {
        let toggle_row_inner = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
        toggle_row_inner.set_hexpand(true);
        toggle_row_inner.set_valign(gtk4::Align::Center);

        let toggle_lbl = gtk4::Label::new(Some(&ctrl.translate("allow_remote_show_pairing_code")));
        toggle_lbl.set_xalign(0.0);
        toggle_lbl.set_hexpand(true);
        toggle_lbl.set_single_line_mode(true);
        toggle_lbl.set_ellipsize(pango::EllipsizeMode::End);
        toggle_row_inner.append(&toggle_lbl);

        let sw = gtk4::Switch::new();
        sw.add_css_class("cp-setting-switch");
        sw.set_active(settings.enable_remote_show_pairing_code);
        sw.set_valign(gtk4::Align::Center);
        sw.set_can_target(false);
        sw.set_focusable(false);
        toggle_row_inner.append(&sw);

        let toggle_btn = gtk4::Button::new();
        toggle_btn.add_css_class("cp-pairing-remote-row");
        toggle_btn.set_margin_top(16);
        toggle_btn.set_margin_bottom(8);
        toggle_btn.set_hexpand(true);
        toggle_btn.set_child(Some(&toggle_row_inner));

        let state = Rc::new(Cell::new(settings.enable_remote_show_pairing_code));
        let sw_c = sw.clone();
        let c = ctrl.clone();
        toggle_btn.connect_clicked(move |_| {
            let next = !state.get();
            state.set(next);
            sw_c.set_active(next);
            c.update_settings_patch(SettingsPatch {
                enable_remote_show_pairing_code: Some(next),
                ..Default::default()
            });
        });
        inner.append(&toggle_btn);
    }

    let active_view = ActivePairingCodeView {
        locked_banner: locked_banner.downgrade(),
        qr_container: qr_box.downgrade(),
        qr_expiry_label: qr_expiry_label.downgrade(),
        rendered_payload: Rc::new(RefCell::new(initial_payload)),
    };
    active_view.sync_from_snapshot(ctrl, snapshot.as_ref(), now_ms);
    ctrl.register_pairing_code_view(active_view);

    outer.append(&inner);
    outer.upcast()
}
