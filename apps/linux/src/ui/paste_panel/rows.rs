//! Quick Paste Panel row rendering, source-app icon LRU caching, click-to-paste dispatch,
//! and embedded toast overlay.

use std::collections::{HashSet, VecDeque};
use std::rc::Rc;
use std::time::{Duration, Instant};

use crosspaste_ui_core::{
    NotificationMessageType, PasteCardViewModel, PasteKind, PasteWriteMode, ThemePalette,
};
use gtk4::gdk;
use gtk4::gdk_pixbuf;
use gtk4::glib;
use gtk4::pango;
use gtk4::prelude::*;

use crate::color::ArgbColor;
use crate::controllers::paste_action::PasteExecutionPlan;
use crate::controllers::session::DisplayServer;
use crate::icons::CrossPasteIcon;
use crate::stores::paste_panel_store::{PANEL_ROW_HEIGHT, format_paste_panel_row_title};
use crate::ui::icons::icon_image;
use crate::ui::search::paste_card::{
    MAX_GTK_LABEL_DISPLAY_CHARS, sanitize_bounded_gtk_label, sanitize_for_gtk_label,
};
use crate::ui::search::top_bar::apply_inline_css;

use super::{
    MAX_PASTE_PANEL_ICON_CACHE, PASTE_PANEL_ICON_DECODE_PX, PanelAsyncEvent, PastePanelController,
    drain_paste_panel_events_on_main_thread,
};

impl PastePanelController {
    pub(super) fn render_panel_rows(self: &Rc<Self>) {
        let Some(list_box) = self.panel_list_box.borrow().clone() else {
            return;
        };
        while let Some(child) = list_box.first_child() {
            list_box.remove(&child);
        }
        self.rendered_rows.borrow_mut().clear();

        let items = self.store.borrow().items().to_vec();
        if let Some(empty_lbl) = self.panel_empty_label.borrow().as_ref() {
            empty_lbl.set_visible(items.is_empty());
        }

        let palette = self.palette.get();
        let highlighted_id = self.highlighted_id.get();
        let mut active_icon_paths = HashSet::new();

        for card in items {
            if let Some(path) = card.source_icon_path.as_deref() {
                active_icon_paths.insert(path.to_owned());
            }
            let is_highlighted = highlighted_id == Some(card.id);
            let row_btn = gtk4::Button::new();
            row_btn.add_css_class("cp-paste-panel-row");
            if is_highlighted {
                row_btn.add_css_class("highlighted");
            }
            row_btn.set_focusable(false);
            row_btn.set_size_request(-1, PANEL_ROW_HEIGHT);

            let row_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
            row_box.set_margin_start(16);
            row_box.set_margin_end(16);
            row_box.set_valign(gtk4::Align::Center);

            // Left 24×24 source app icon or typed fallback icon.
            let icon_widget = self.build_row_icon(&card, palette);
            row_box.append(&icon_widget);

            // Right single-line ellipsized title.
            let type_name = (self.callbacks.translate)(paste_kind_type_key(card.kind));
            let title = format_paste_panel_row_title(&card, &type_name);
            let lbl = gtk4::Label::new(Some(
                sanitize_bounded_gtk_label(&title, MAX_GTK_LABEL_DISPLAY_CHARS).as_ref(),
            ));
            lbl.add_css_class("cp-paste-panel-row-label");
            lbl.set_xalign(0.0);
            lbl.set_hexpand(true);
            lbl.set_ellipsize(pango::EllipsizeMode::End);
            lbl.set_single_line_mode(true);
            row_box.append(&lbl);

            row_btn.set_child(Some(&row_box));

            let ctrl_weak = Rc::downgrade(self);
            let paste_id = card.id;
            row_btn.connect_clicked(move |_| {
                if let Some(ctrl) = ctrl_weak.upgrade() {
                    ctrl.on_row_clicked(paste_id);
                }
            });

            self.rendered_rows
                .borrow_mut()
                .push((paste_id, row_btn.clone()));
            list_box.append(&row_btn);
        }
        self.trim_inactive_source_icons(&active_icon_paths);
    }

    fn sync_row_highlight(&self) {
        let highlighted_id = self.highlighted_id.get();
        for (paste_id, row_btn) in self.rendered_rows.borrow().iter() {
            if highlighted_id == Some(*paste_id) {
                row_btn.add_css_class("highlighted");
            } else {
                row_btn.remove_css_class("highlighted");
            }
        }
    }

    fn trim_inactive_source_icons(&self, active_paths: &HashSet<String>) {
        let mut cache = self.source_icon_cache.borrow_mut();
        let mut order = self.source_icon_order.borrow_mut();
        let mut inactive = cache
            .keys()
            .filter(|k| !active_paths.contains(k.as_str()))
            .count();
        if inactive <= MAX_PASTE_PANEL_ICON_CACHE {
            return;
        }
        let mut retained = VecDeque::with_capacity(order.len());
        while let Some(key) = order.pop_front() {
            if inactive > MAX_PASTE_PANEL_ICON_CACHE && !active_paths.contains(key.as_str()) {
                if cache.remove(&key).is_some() {
                    inactive -= 1;
                }
            } else if cache.contains_key(&key) {
                retained.push_back(key);
            }
        }
        *order = retained;
    }

    fn build_row_icon(&self, card: &PasteCardViewModel, palette: ThemePalette) -> gtk4::Widget {
        if let Some(path) = card.source_icon_path.as_deref()
            && let Some(tex) = self.load_cached_source_icon(path)
        {
            let pic = gtk4::Picture::for_paintable(&tex);
            pic.set_size_request(24, 24);
            pic.set_can_shrink(true);
            #[allow(deprecated)]
            pic.set_keep_aspect_ratio(true);
            return pic.upcast();
        }

        let icon = paste_kind_icon(card.kind);
        let pair = palette.type_icon_for_kind(card.kind);
        let img = icon_image(icon, 20);
        img.set_size_request(24, 24);
        apply_inline_css(
            &img,
            &format!(
                "image {{ color: {}; }}",
                ArgbColor::from_u32(pair.color).to_css_rgba()
            ),
        );
        img.upcast()
    }

    fn load_cached_source_icon(&self, path: &str) -> Option<gdk::Texture> {
        if let Some(cached) = self.source_icon_cache.borrow().get(path) {
            return cached.clone();
        }
        let loaded = gdk_pixbuf::Pixbuf::from_file_at_scale(
            path,
            PASTE_PANEL_ICON_DECODE_PX,
            PASTE_PANEL_ICON_DECODE_PX,
            true,
        )
        .ok()
        .map(|pixbuf| gdk::Texture::for_pixbuf(&pixbuf))
        .or_else(|| gdk::Texture::from_filename(path).ok());

        let mut cache = self.source_icon_cache.borrow_mut();
        let mut order = self.source_icon_order.borrow_mut();
        if !cache.contains_key(path) {
            order.push_back(path.to_owned());
        }
        cache.insert(path.to_owned(), loaded.clone());
        loaded
    }

    fn on_row_clicked(self: &Rc<Self>, paste_id: i64) {
        if !self
            .store
            .borrow_mut()
            .allow_paste(paste_id, Instant::now())
        {
            return;
        }
        self.highlighted_id.set(Some(paste_id));
        self.sync_row_highlight();

        if !self.callbacks.shell.is_host_running() {
            return;
        }
        let (paste_keycodes, paste_shortcut_label) = (self.callbacks.get_paste_shortcut)();
        let plan = PasteExecutionPlan {
            is_search_window: false,
            target_window: None,
            is_wayland_session: self.display_server == DisplayServer::Wayland,
            paste_keycodes,
            paste_shortcut_label,
            wait_release_keycodes: Vec::new(),
        };
        let queue = self.queue.clone();
        let started = self.paste_controller.perform_paste_with_plan(
            self.callbacks.shell.clone(),
            vec![paste_id],
            PasteWriteMode::Default,
            plan,
            || {},
            move |res| {
                queue.push(PanelAsyncEvent::PasteFinished(res));
                glib::MainContext::default().invoke(drain_paste_panel_events_on_main_thread);
            },
        );
        if !started {
            let msg = (self.callbacks.translate_with_arg)("paste_in_progress", "count", "1");
            self.show_panel_toast(&msg, None, NotificationMessageType::Info, 1_500);
        }
    }

    pub(super) fn show_panel_toast(
        &self,
        title: &str,
        message: Option<&str>,
        kind: NotificationMessageType,
        duration_ms: u64,
    ) {
        let Some(stack) = self.panel_toast_stack.borrow().clone() else {
            return;
        };
        let toast = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        let css_class = match kind {
            NotificationMessageType::Success => "cp-toast-success",
            NotificationMessageType::Warning => "cp-toast-warn",
            NotificationMessageType::Error => "cp-toast-error",
            NotificationMessageType::Info => "cp-toast-info",
        };
        toast.add_css_class(css_class);

        let title_lbl = gtk4::Label::new(Some(sanitize_for_gtk_label(title).as_ref()));
        title_lbl.set_xalign(0.0);
        title_lbl.set_wrap(true);
        title_lbl.set_max_width_chars(30);
        toast.append(&title_lbl);

        if let Some(msg) = message.filter(|m| !m.trim().is_empty()) {
            let msg_lbl = gtk4::Label::new(Some(sanitize_for_gtk_label(msg).as_ref()));
            msg_lbl.set_xalign(0.0);
            msg_lbl.set_wrap(true);
            msg_lbl.set_max_width_chars(30);
            msg_lbl.set_opacity(0.85);
            toast.append(&msg_lbl);
        }

        stack.append(&toast);
        let stack_weak = stack.downgrade();
        let toast_weak = toast.downgrade();
        glib::timeout_add_local_once(Duration::from_millis(duration_ms.max(800)), move || {
            if let (Some(s), Some(node)) = (stack_weak.upgrade(), toast_weak.upgrade()) {
                s.remove(&node);
            }
        });
    }
}

fn paste_kind_icon(kind: PasteKind) -> CrossPasteIcon {
    match kind {
        PasteKind::Text => CrossPasteIcon::Title,
        PasteKind::Url => CrossPasteIcon::Link,
        PasteKind::Html => CrossPasteIcon::Code,
        PasteKind::Rtf => CrossPasteIcon::Article,
        PasteKind::Image => CrossPasteIcon::Image,
        PasteKind::File => CrossPasteIcon::Docs,
        PasteKind::Color => CrossPasteIcon::Palette,
        PasteKind::Unknown => CrossPasteIcon::Category,
    }
}

fn paste_kind_type_key(kind: PasteKind) -> &'static str {
    match kind {
        PasteKind::Text => "text",
        PasteKind::Url => "url",
        PasteKind::Html => "html",
        PasteKind::Rtf => "rtf",
        PasteKind::Image => "image",
        PasteKind::File => "file",
        PasteKind::Color => "color",
        PasteKind::Unknown => "text",
    }
}
