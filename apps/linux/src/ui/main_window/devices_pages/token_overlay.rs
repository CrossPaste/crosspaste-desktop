//! Floating top-centered Acceptor TokenPopupOverlay stack.

use super::*;

// ============================================================================
// Floating Top-Centered Acceptor Token Card Stack (`TokenPopupOverlay` / `TokenView.kt` 1:1)
// ============================================================================

struct TokenCardBinding {
    session: PairingSessionViewModel,
    state_label: glib::WeakRef<gtk4::Label>,
    progress_fill: Option<glib::WeakRef<gtk4::Box>>,
    track_width: f64,
}

/// Active floating token popup stack so 250ms countdown & progress bar updates happen in place.
pub struct ActiveTokenPopupStack {
    pub signature: String,
    bindings: Vec<TokenCardBinding>,
}

impl ActiveTokenPopupStack {
    pub fn has_any_active_pin(&self) -> bool {
        self.bindings.iter().any(|b| {
            b.session.state == PairingSessionState::PinAvailable
                && b.session.pin.as_deref().is_some_and(|p| !p.is_empty())
        })
    }

    pub fn update_countdowns(&self, ctrl: &MainWindowController) {
        let now_ms = now_epoch_ms();
        for binding in &self.bindings {
            if binding.session.state != PairingSessionState::PinAvailable
                || binding.session.pin.as_deref().is_none_or(str::is_empty)
            {
                continue;
            }
            let secs = PairingTokenCardLogic::seconds_until(binding.session.pin_expires_at, now_ms);
            let progress = PairingTokenCardLogic::pin_progress(secs);
            if let Some(lbl) = binding.state_label.upgrade() {
                lbl.set_text(&ctrl.translate_arg(
                    "pairing_v3_expires_in",
                    "seconds",
                    &secs.to_string(),
                ));
            }
            if let Some(fill) = binding
                .progress_fill
                .as_ref()
                .and_then(glib::WeakRef::upgrade)
            {
                let w = (binding.track_width * progress).round().max(0.0) as i32;
                fill.set_size_request(w, TokenViewMetrics::PROGRESS_BAR_HEIGHT);
            }
        }
    }
}

pub fn token_popup_signature(sessions: &[PairingSessionViewModel], locale: &str) -> String {
    let mut out = String::from(locale);
    for s in sessions {
        use std::fmt::Write;
        let _ = write!(
            &mut out,
            "|{}:{:?}:{}:{:?}:{}:{}:{}",
            s.session_id,
            s.state,
            s.token_generation,
            s.pin,
            s.pin_expires_at,
            s.peer_display_name,
            s.peer_key_fingerprint_display
        );
    }
    out
}

/// Builds the top-centered floating stack of incoming Pairing v3 Acceptor PIN cards.
pub fn build_token_popup_stack(
    ctrl: &Rc<MainWindowController>,
    sessions: &[PairingSessionViewModel],
    signature: String,
) -> (gtk4::Widget, ActiveTokenPopupStack) {
    let stack = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    stack.set_halign(gtk4::Align::Center);
    stack.set_valign(gtk4::Align::Start);

    let mut bindings = Vec::with_capacity(sessions.len());
    for session in sessions {
        let (card, binding) = build_acceptor_token_card(ctrl, session);
        stack.append(&card);
        bindings.push(binding);
    }

    let root: gtk4::Widget = if sessions.len() == 1 {
        stack.upcast()
    } else {
        let scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .max_content_height(520)
            .propagate_natural_height(true)
            .propagate_natural_width(true)
            .build();
        scroll.add_css_class("cp-main-content-scroll");
        scroll.set_child(Some(&stack));
        scroll.upcast()
    };

    let active = ActiveTokenPopupStack {
        signature,
        bindings,
    };
    active.update_countdowns(ctrl);
    (root, active)
}

fn collapse_single_line(raw: &str) -> String {
    raw.split(['\r', '\n', '\u{0085}', '\u{2028}', '\u{2029}'])
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn build_acceptor_token_card(
    ctrl: &Rc<MainWindowController>,
    session: &PairingSessionViewModel,
) -> (gtk4::Box, TokenCardBinding) {
    let has_visible_pin = session.state == PairingSessionState::PinAvailable
        && session.pin.as_deref().is_some_and(|p| !p.is_empty());

    let display_name = {
        let raw = if session.peer_display_name.trim().is_empty() {
            session.peer_app_instance_id.as_str()
        } else {
            session.peer_display_name.as_str()
        };
        collapse_single_line(&sanitize_for_gtk_label(raw))
    };
    let close_tooltip = ctrl.translate(if session.state.is_terminal() {
        "pairing_v3_dismiss"
    } else {
        "pairing_v3_reject"
    });
    let state_css = match session.state {
        PairingSessionState::Trusted => "cp-token-popup-state-primary",
        PairingSessionState::Rejected
        | PairingSessionState::Cancelled
        | PairingSessionState::Expired
        | PairingSessionState::Failed => "cp-token-popup-state-error",
        _ => "cp-token-popup-meta",
    };

    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    card.add_css_class("cp-token-popup-card");
    card.set_size_request(TokenViewMetrics::CARD_WIDTH, -1);
    card.set_halign(gtk4::Align::Center);

    // Header row: centered `pairing_code` title + top-right close button (`TokenView.kt`)
    let header = gtk4::Overlay::new();
    header.set_margin_top(14);
    header.set_margin_start(12);
    header.set_margin_end(8);

    let title_lbl = gtk4::Label::new(Some(&ctrl.translate("pairing_code")));
    title_lbl.add_css_class("cp-token-popup-title");
    title_lbl.set_halign(gtk4::Align::Center);
    title_lbl.set_valign(gtk4::Align::Center);
    title_lbl.set_margin_start(36);
    title_lbl.set_margin_end(36);
    title_lbl.set_single_line_mode(true);
    title_lbl.set_ellipsize(pango::EllipsizeMode::End);
    header.set_child(Some(&title_lbl));

    let close_btn = gtk4::Button::new();
    close_btn.add_css_class("cp-dialog-close-btn");
    close_btn.set_size_request(32, 32);
    close_btn.set_halign(gtk4::Align::End);
    close_btn.set_valign(gtk4::Align::Center);
    close_btn.set_tooltip_text(Some(&close_tooltip));
    close_btn.set_child(Some(&icon_image(CrossPasteIcon::Close, 16)));
    {
        let c = ctrl.clone();
        let sid = session.session_id.clone();
        let is_terminal = session.state.is_terminal();
        close_btn.connect_clicked(move |_| {
            c.spawn_pairing_v3_dismiss_or_reject(sid.clone(), is_terminal);
        });
    }
    header.add_overlay(&close_btn);
    card.append(&header);

    // Requesting device label
    if !display_name.is_empty() {
        let isolated_device = format!("\u{2068}{display_name}\u{2069}");
        let requesting_text =
            ctrl.translate_arg("pairing_v3_requesting_device", "device", &isolated_device);
        let name_lbl = gtk4::Label::new(Some(&requesting_text));
        name_lbl.add_css_class("cp-token-popup-device");
        name_lbl.set_halign(gtk4::Align::Fill);
        name_lbl.set_xalign(0.5);
        name_lbl.set_justify(gtk4::Justification::Center);
        name_lbl.set_wrap(true);
        name_lbl.set_wrap_mode(pango::WrapMode::WordChar);
        name_lbl.set_lines(2);
        name_lbl.set_max_width_chars(32);
        name_lbl.set_ellipsize(pango::EllipsizeMode::End);
        name_lbl.set_margin_top(4);
        name_lbl.set_margin_start(12);
        name_lbl.set_margin_end(12);
        card.append(&name_lbl);
    }

    // Key fingerprint
    if !session.peer_key_fingerprint_display.is_empty() {
        let fp_lbl = gtk4::Label::new(Some(&ctrl.translate_arg(
            "pairing_v3_key_fingerprint",
            "fingerprint",
            &session.peer_key_fingerprint_display,
        )));
        fp_lbl.add_css_class("cp-token-popup-meta");
        fp_lbl.set_halign(gtk4::Align::Center);
        fp_lbl.set_justify(gtk4::Justification::Center);
        fp_lbl.set_wrap(true);
        fp_lbl.set_margin_top(2);
        fp_lbl.set_margin_start(12);
        fp_lbl.set_margin_end(12);
        card.append(&fp_lbl);
    }

    // State / countdown line
    let state_label = gtk4::Label::new(None);
    if !has_visible_pin {
        state_label.set_text(&ctrl.pairing_state_text(session.state));
    }
    state_label.add_css_class(state_css);
    state_label.set_halign(gtk4::Align::Center);
    state_label.set_justify(gtk4::Justification::Center);
    state_label.set_wrap(true);
    state_label.set_margin_top(2);
    state_label.set_margin_start(12);
    state_label.set_margin_end(12);
    if !has_visible_pin {
        state_label.set_margin_bottom(12);
    }
    card.append(&state_label);

    let mut progress_fill_weak = None;
    let mut track_width = 0.0;

    if has_visible_pin && let Some(pin) = &session.pin {
        // 6-digit OTPCodeBox (`36×48`, `12px` radius, `14px` spacing, always LTR)
        let digits_row = gtk4::Box::new(
            gtk4::Orientation::Horizontal,
            TokenViewMetrics::DIGIT_BOX_SPACING,
        );
        digits_row.set_direction(gtk4::TextDirection::Ltr);
        digits_row.set_halign(gtk4::Align::Center);
        digits_row.set_margin_top(12);
        digits_row.set_margin_bottom(14);
        digits_row.set_margin_start(12);
        digits_row.set_margin_end(12);

        for ch in pin.chars() {
            let box_w = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
            box_w.add_css_class("cp-pin-digit-box");
            box_w.add_css_class("cp-token-display");
            box_w.set_size_request(
                TokenViewMetrics::DIGIT_BOX_WIDTH,
                TokenViewMetrics::DIGIT_BOX_HEIGHT,
            );
            box_w.set_hexpand(false);
            box_w.set_vexpand(false);
            let mut buf = [0u8; 4];
            let lbl = gtk4::Label::new(Some(ch.encode_utf8(&mut buf)));
            lbl.add_css_class("cp-pin-digit-lbl");
            lbl.set_halign(gtk4::Align::Center);
            lbl.set_valign(gtk4::Align::Center);
            lbl.set_hexpand(true);
            lbl.set_vexpand(true);
            box_w.append(&lbl);
            digits_row.append(&box_w);
        }
        card.append(&digits_row);

        // Draining progress bar (`90%` of inner width, `6px` height, capsule)
        track_width = f64::from(TokenViewMetrics::CARD_WIDTH - 24)
            * TokenViewMetrics::PROGRESS_BAR_WIDTH_RATIO;
        let track_px = track_width.round() as i32;

        let track = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        track.add_css_class("cp-token-progress-track");
        track.set_size_request(track_px, TokenViewMetrics::PROGRESS_BAR_HEIGHT);
        track.set_halign(gtk4::Align::Center);
        track.set_margin_bottom(12);
        track.set_overflow(gtk4::Overflow::Hidden);

        let fill = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        fill.add_css_class("cp-token-progress-fill");
        fill.set_size_request(track_px, TokenViewMetrics::PROGRESS_BAR_HEIGHT);
        fill.set_halign(gtk4::Align::Start);
        track.append(&fill);
        card.append(&track);

        progress_fill_weak = Some(fill.downgrade());
    }

    let binding = TokenCardBinding {
        session: session.clone(),
        state_label: state_label.downgrade(),
        progress_fill: progress_fill_weak,
        track_width,
    };

    (card, binding)
}
