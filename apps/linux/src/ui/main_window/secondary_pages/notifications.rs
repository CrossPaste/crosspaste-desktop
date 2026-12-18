//! Notification Center page and clear-notifications confirmation modal.

use super::*;

// ============================================================================
// Notification Center Page (`NotificationCenterContentView.kt` / macOS
// `NotificationCenterView` / Windows `NotificationCenterPageView`)
// ============================================================================

#[derive(Clone)]
struct RenderedNotificationEntry {
    id: String,
    title: String,
    message: Option<String>,
    message_type: NotificationMessageType,
    time_label: glib::WeakRef<gtk4::Label>,
}

/// Weak handles to mounted Notification Center relative-time labels so 1s / 30s timer ticks
/// update timestamps in place without rebuilding the page or dropping keyboard focus, while
/// content/locale changes fall back to a full rebuild.
#[derive(Clone)]
pub struct ActiveNotificationCenterHandle {
    entries: Vec<RenderedNotificationEntry>,
}

impl ActiveNotificationCenterHandle {
    pub fn update_relative_times(&self, entries: &[SavedNotificationViewModel]) -> bool {
        if entries.len() != self.entries.len() {
            return false;
        }
        for (rendered, entry) in self.entries.iter().zip(entries.iter()) {
            if rendered.id != entry.id
                || rendered.title != entry.title
                || rendered.message != entry.message
                || rendered.message_type != entry.message_type
            {
                return false;
            }
            let Some(lbl) = rendered.time_label.upgrade() else {
                return false;
            };
            let next_text = sanitize_for_gtk_label(&entry.relative_time);
            if lbl.text().as_str() != next_text {
                lbl.set_text(&next_text);
            }
        }
        true
    }
}

pub fn build_notification_center_page(
    ctrl: &Rc<MainWindowController>,
) -> (gtk4::Widget, Option<ActiveNotificationCenterHandle>) {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    let palette = ctrl.palette.get();
    let (snap, loaded, load_failed, clear_failed, is_clearing) = {
        let store = ctrl.stores.notifications.borrow();
        let snap = store.saved_notifications().cloned();
        let loaded = store.is_loaded() || snap.as_ref().is_some_and(|s| s.loaded);
        (
            snap,
            loaded,
            store.has_load_failed(),
            store.has_clear_failed(),
            store.is_clearing(),
        )
    };
    let entries = snap.as_ref().map(|s| s.entries.clone()).unwrap_or_default();
    let has_entries = !entries.is_empty();

    let clear_btn = gtk4::Button::with_label(&ctrl.translate("notification_center_clear_all"));
    clear_btn.add_css_class("cp-notif-header-btn");
    clear_btn.set_sensitive(has_entries && !is_clearing);
    {
        let c = ctrl.clone();
        clear_btn.connect_clicked(move |_| {
            c.open_app_modal(ActiveAppModal::ClearSavedNotifications);
        });
    }
    root.append(&section_header(
        &ctrl.translate("notification_center"),
        4,
        Some(clear_btn.upcast_ref()),
    ));

    if !loaded && load_failed {
        root.append(&build_inline_alert_card(
            &ctrl.translate("notification_center_load_failed"),
            None,
            NotificationMessageType::Error,
            None,
        ));
        let retry_btn = gtk4::Button::with_label(&ctrl.translate("retry"));
        retry_btn.add_css_class("cp-notif-header-btn");
        retry_btn.set_halign(gtk4::Align::Start);
        let c = ctrl.clone();
        retry_btn.connect_clicked(move |_| c.spawn_load_saved_notifications());
        root.append(&retry_btn);
    }

    if clear_failed {
        root.append(&build_inline_alert_card(
            &ctrl.translate("notification_center_clear_failed"),
            None,
            NotificationMessageType::Error,
            None,
        ));
    }

    let mut handle = None;
    if !loaded && !load_failed {
        let bar = gtk4::ProgressBar::new();
        bar.add_css_class("cp-transfer-progress");
        bar.set_margin_top(12);
        bar.set_margin_bottom(12);
        bar.set_fraction(0.35);
        let bar_weak = bar.downgrade();
        glib::timeout_add_local(std::time::Duration::from_millis(120), move || {
            let Some(b) = bar_weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            b.pulse();
            glib::ControlFlow::Continue
        });
        root.append(&bar);
    } else if entries.is_empty() {
        let lbl = gtk4::Label::new(Some(&ctrl.translate("notification_center_empty")));
        lbl.add_css_class("cp-notif-empty-lbl");
        lbl.set_xalign(0.0);
        lbl.set_margin_top(8);
        lbl.set_margin_start(8);
        root.append(&lbl);
    } else {
        let list = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
        let mut rendered_entries = Vec::with_capacity(entries.len());
        for entry in entries {
            let item_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);

            let rel = gtk4::Label::new(Some(&sanitize_for_gtk_label(&entry.relative_time)));
            rel.add_css_class("cp-notif-time-lbl");
            rel.set_xalign(0.0);
            rel.set_margin_start(8);
            rel.set_margin_end(8);
            rendered_entries.push(RenderedNotificationEntry {
                id: entry.id.clone(),
                title: entry.title.clone(),
                message: entry.message.clone(),
                message_type: entry.message_type,
                time_label: rel.downgrade(),
            });
            item_box.append(&rel);

            let (icon, icon_argb) = match entry.message_type {
                NotificationMessageType::Info => (CrossPasteIcon::InfoFilled, palette.info.color),
                NotificationMessageType::Success => {
                    (CrossPasteIcon::CheckCircleFilled, palette.success.color)
                }
                NotificationMessageType::Warning => {
                    (CrossPasteIcon::WarningFilled, palette.warning.color)
                }
                NotificationMessageType::Error => {
                    (CrossPasteIcon::ErrorFilled, palette.scheme.error)
                }
            };
            let has_message = entry.message.as_deref().is_some_and(|m| !m.is_empty());

            let card = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
            card.add_css_class("cp-setting-card");
            card.add_css_class("cp-notif-entry-card");

            let ic = icon_image(icon, 18);
            let ic_css = format_css_u32(icon_argb);
            apply_inline_css(&ic, &format!("image {{ color: {ic_css}; }}"));
            ic.set_valign(if has_message {
                gtk4::Align::Start
            } else {
                gtk4::Align::Center
            });
            if has_message {
                ic.set_margin_top(2);
            }
            card.append(&ic);

            let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
            text_col.set_hexpand(true);

            let t = gtk4::Label::new(Some(&sanitize_for_gtk_label(&entry.title)));
            t.add_css_class("cp-notif-entry-title");
            t.set_xalign(0.0);
            t.set_wrap(true);
            t.set_wrap_mode(pango::WrapMode::WordChar);
            text_col.append(&t);

            if let Some(msg) = &entry.message
                && !msg.is_empty()
            {
                let m = gtk4::Label::new(Some(&sanitize_for_gtk_label(msg)));
                m.add_css_class("cp-notif-entry-msg");
                m.set_xalign(0.0);
                m.set_wrap(true);
                m.set_wrap_mode(pango::WrapMode::WordChar);
                text_col.append(&m);
            }

            card.append(&text_col);
            item_box.append(&card);
            list.append(&item_box);
        }
        root.append(&list);
        handle = Some(ActiveNotificationCenterHandle {
            entries: rendered_entries,
        });
    }

    (root.upcast(), handle)
}

/// Builds the centered in-window confirmation modal for clearing all saved notifications
/// (matching macOS `NotificationCenterView.clearConfirmOverlay` & Windows `UpdateAndNotificationModalOverlay`).
pub fn build_clear_notifications_modal(ctrl: &Rc<MainWindowController>) -> gtk4::Widget {
    let stack = gtk4::Box::new(gtk4::Orientation::Vertical, 16);

    let title = gtk4::Label::new(Some(&ctrl.translate("notification_center_clear_all")));
    title.add_css_class("cp-dialog-title-sm");
    title.set_xalign(0.0);
    stack.append(&title);

    let body = gtk4::Label::new(Some(&ctrl.translate("notification_center_clear_confirm")));
    body.add_css_class("cp-dialog-desc");
    body.set_xalign(0.0);
    body.set_wrap(true);
    stack.append(&body);

    let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    actions.set_halign(gtk4::Align::End);

    let cancel_btn = gtk4::Button::with_label(&ctrl.translate("cancel"));
    cancel_btn.add_css_class("cp-dialog-text-btn");
    {
        let c = ctrl.clone();
        cancel_btn.connect_clicked(move |_| c.close_app_modal());
    }

    let clear_btn = gtk4::Button::with_label(&ctrl.translate("notification_center_clear_all"));
    clear_btn.add_css_class("cp-dialog-error-btn");
    {
        let c = ctrl.clone();
        clear_btn.connect_clicked(move |_| {
            c.close_app_modal();
            c.spawn_clear_saved_notifications();
        });
    }

    actions.append(&cancel_btn);
    actions.append(&clear_btn);
    stack.append(&actions);

    let cancel_weak = cancel_btn.downgrade();
    glib::idle_add_local_once(move || {
        if let Some(b) = cancel_weak.upgrade() {
            b.grab_focus();
        }
    });

    wrap_centered_modal_card(stack.upcast_ref(), 340).upcast()
}
