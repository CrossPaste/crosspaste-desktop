//! 1:1 GTK4 port of Kotlin `BubbleWindow.kt`, `PasteTextEditContentView.kt`,
//! `PasteHtmlEditContentView.kt`, and `EditContentCommon.kt`.
//!
//! Renders an undecorated `480 × 372` (`480 × 360` body + `24 × 12` downward triangular tail)
//! speech-bubble window anchored above the edited card in the Search Window, featuring:
//! - Cairo-drawn rounded bubble outline with dynamically tracking tail & 2× `90 ms` attention flash
//! - Native `GtkTextView` plain-text editor (bounded 50-entry undo/redo + floating pill toolbar + Save FAB)
//! - WebView-free `GtkTextView` + `RichTextDocument` HTML rich-text editor (Bold / Italic /
//!   Underline / Strikethrough toggles, 300 ms debounced 50-entry undo/redo, theme-adaptive canvas)
//! - CAS optimistic-concurrency persistence via `AppHost::update_paste_{text,rich_text}_content`.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use crosspaste_ui_core::{
    PasteEditSession, PasteKind, RichTextDocument, RichTextStyle, ThemePalette,
};
use gtk4::cairo;
use gtk4::gdk;
use gtk4::glib;
use gtk4::pango;
use gtk4::prelude::*;
use gtk4::subclass::prelude::*;

use crate::card_helpers::{merge_rich_text_styles, rich_text_from_styled_segments};
use crate::color::ArgbColor;
use crate::controllers::session::DisplayServer;
use crate::icons::CrossPasteIcon;
use crate::layout_metrics::{TOP_BAR_HEIGHT, WindowBounds};
use crate::platform::wayland_layer_shell;
use crate::platform::x11_window;
use crate::stores::bubble_editor_store::{
    ATTENTION_FLASH_MS, BUBBLE_BODY_WIDTH, BUBBLE_CORNER_RADIUS, BUBBLE_TAIL_HEIGHT,
    BUBBLE_TAIL_WIDTH, BUBBLE_WINDOW_HEIGHT, BUBBLE_WINDOW_TITLE, EditHistory,
    HTML_UNDO_DEBOUNCE_MS, RichTextFormatToggle, bubble_layer_placement,
    bubble_tail_clamped_center_x, bubble_window_bounds, resolve_html_editor_colors,
    text_edit_has_changes,
};
use crate::ui::icons::icon_image;
use crate::ui::search::paste_card::sanitize_for_gtk_label;
use crate::ui::search::top_bar::apply_inline_css;

const TAG_BOLD: &str = "cp_rt_bold";
const TAG_ITALIC: &str = "cp_rt_italic";
const TAG_UNDERLINE: &str = "cp_rt_underline";
const TAG_STRIKE: &str = "cp_rt_strike";
const TAG_FG_PREFIX: &str = "cp_rt_fg_";
const TAG_BG_PREFIX: &str = "cp_rt_bg_";
const BUBBLE_FOCUS_GRACE_MS: u64 = 1_000;

/// Callbacks connecting the Bubble Editor back to [`ShellController`].
pub struct BubbleEditorCallbacks {
    pub on_save_text: Rc<dyn Fn(u64, i64, String, String)>,
    pub on_save_rich_text: Rc<dyn Fn(u64, i64, RichTextDocument, String)>,
    pub on_closed: Rc<dyn Fn(u64)>,
    pub on_focus_lost_to_external: Rc<dyn Fn(u64)>,
    pub translate: Rc<dyn Fn(&str) -> String>,
}

/// Positioning context for anchoring the Bubble Editor above the Search Window.
#[derive(Debug, Clone, Copy)]
pub struct BubbleEditorAnchor {
    pub search_bounds: WindowBounds,
    pub scale_factor: i32,
    pub item_center_x: Option<i32>,
    pub usable_top: Option<i32>,
}

struct EditorHandles {
    text_view: EditorTextView,
    save: Rc<dyn Fn()>,
    cleanup: Box<dyn FnOnce()>,
}

/// Live handle to an open Bubble Editor window.
pub struct BubbleEditorWindow {
    pub dialog_id: u64,
    pub paste_id: i64,
    pub window: gtk4::Window,
    text_view: glib::WeakRef<EditorTextView>,
    display_server: DisplayServer,
    scale_factor: i32,
    layer_usable_height: Option<i32>,
    tail_fraction: Rc<Cell<f64>>,
    flash_alpha: Rc<Cell<f64>>,
    palette: Rc<Cell<ThemePalette>>,
    canvas: gtk4::DrawingArea,
    flash_source: RefCell<Option<glib::SourceId>>,
    debounce_source: Rc<RefCell<Option<glib::SourceId>>>,
    scroll_hide_source: RefCell<Option<glib::SourceId>>,
    focus_grace_source: RefCell<Option<glib::SourceId>>,
    editor_cleanup: RefCell<Option<Box<dyn FnOnce()>>>,
    closed: Rc<Cell<bool>>,
}

impl BubbleEditorWindow {
    pub fn open(
        parent: &gtk4::ApplicationWindow,
        dialog_id: u64,
        session: PasteEditSession,
        palette: ThemePalette,
        display_server: DisplayServer,
        anchor: BubbleEditorAnchor,
        callbacks: BubbleEditorCallbacks,
    ) -> Rc<Self> {
        let (initial_bounds, initial_tail) = bubble_window_bounds(
            anchor.search_bounds,
            TOP_BAR_HEIGHT,
            anchor.item_center_x,
            anchor.usable_top,
        );
        let scale_factor = anchor.scale_factor;

        let window = gtk4::Window::builder()
            .transient_for(parent)
            .modal(false)
            .decorated(false)
            .resizable(false)
            .title(BUBBLE_WINDOW_TITLE)
            .default_width(BUBBLE_BODY_WIDTH)
            .default_height(BUBBLE_WINDOW_HEIGHT)
            .build();
        window.add_css_class("cp-bubble-window");
        window.set_size_request(BUBBLE_BODY_WIDTH, BUBBLE_WINDOW_HEIGHT);
        let parent_monitor = parent
            .surface()
            .and_then(|s| gdk::Display::default()?.monitor_at_surface(&s));
        let layer_usable_height = if display_server == DisplayServer::Wayland {
            wayland_layer_shell::query_usable_size(parent_monitor.as_ref()).map(|(_, h)| h)
        } else {
            None
        };
        let effective_usable_height = layer_usable_height.unwrap_or_else(|| {
            (anchor.search_bounds.y + anchor.search_bounds.height - anchor.usable_top.unwrap_or(0))
                .max(anchor.search_bounds.height)
        });
        let initial_placement = bubble_layer_placement(
            anchor.search_bounds,
            TOP_BAR_HEIGHT,
            anchor.item_center_x,
            effective_usable_height,
        );
        wayland_layer_shell::configure_bubble_layer_window(
            &window,
            display_server,
            wayland_layer_shell::Layer::Overlay,
            "crosspaste-bubble-editor",
            wayland_layer_shell::interactive_keyboard_mode(),
            parent_monitor.as_ref(),
            initial_placement,
        );

        let tail_fraction = Rc::new(Cell::new(initial_tail));
        let flash_alpha = Rc::new(Cell::new(0.0));
        let palette_cell = Rc::new(Cell::new(palette));
        let debounce_source: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
        let closed = Rc::new(Cell::new(false));

        let overlay = gtk4::Overlay::new();
        overlay.set_size_request(BUBBLE_BODY_WIDTH, BUBBLE_WINDOW_HEIGHT);

        // Background speech-bubble shape & attention flash outline.
        let canvas = gtk4::DrawingArea::new();
        canvas.set_content_width(BUBBLE_BODY_WIDTH);
        canvas.set_content_height(BUBBLE_WINDOW_HEIGHT);
        canvas.set_hexpand(true);
        canvas.set_vexpand(true);
        canvas.set_can_target(false);
        {
            let tail_ref = tail_fraction.clone();
            let flash_ref = flash_alpha.clone();
            let pal_ref = palette_cell.clone();
            canvas.set_draw_func(move |_, cr, width, height| {
                draw_bubble_background(
                    cr,
                    f64::from(width),
                    f64::from(height),
                    tail_ref.get(),
                    flash_ref.get(),
                    pal_ref.get(),
                );
            });
        }
        overlay.set_child(Some(&canvas));

        // Inner editor content padded above the 12px bottom tail (`padding(bottom = 12) + padding(8)`).
        let content_host = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        content_host.set_margin_top(8);
        content_host.set_margin_start(8);
        content_host.set_margin_end(8);
        content_host.set_margin_bottom(BUBBLE_TAIL_HEIGHT + 8);
        content_host.set_hexpand(true);
        content_host.set_vexpand(true);

        let close_window_cb: Rc<dyn Fn()> = {
            let win_weak = window.downgrade();
            Rc::new(move || {
                if let Some(w) = win_weak.upgrade() {
                    w.close();
                }
            })
        };

        let paste_id = session.paste_id;
        let EditorHandles {
            text_view,
            save: save_trigger,
            cleanup: editor_cleanup,
        } = match session.kind {
            PasteKind::Html => build_html_editor_content(
                &content_host,
                dialog_id,
                session,
                palette,
                &debounce_source,
                callbacks.on_save_rich_text.clone(),
                close_window_cb.clone(),
                callbacks.translate.clone(),
            ),
            _ => build_text_editor_content(
                &content_host,
                dialog_id,
                session,
                &debounce_source,
                callbacks.on_save_text.clone(),
                close_window_cb.clone(),
                callbacks.translate.clone(),
            ),
        };

        overlay.add_overlay(&content_host);
        window.set_child(Some(&overlay));
        // Set the window focus widget only after `content_host` and `overlay` are attached to
        // `window` (`grab_focus()` before attachment is a GTK4 no-op because `root()` is `None`).
        GtkWindowExt::set_focus(&window, Some(&text_view));

        // Window-level keyboard shortcuts: Esc closes, Ctrl+S saves.
        {
            let close_cb = close_window_cb.clone();
            let save_cb = save_trigger.clone();
            let key_ctrl = gtk4::EventControllerKey::new();
            key_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);
            key_ctrl.connect_key_pressed(move |_, key, _, mods| {
                if key == gdk::Key::Escape {
                    close_cb();
                    return glib::Propagation::Stop;
                }
                if mods.contains(gdk::ModifierType::CONTROL_MASK)
                    && matches!(key, gdk::Key::s | gdk::Key::S)
                {
                    save_cb();
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
            window.add_controller(key_ctrl);
        }

        let handle = Rc::new(Self {
            dialog_id,
            paste_id,
            window: window.clone(),
            text_view: text_view.downgrade(),
            display_server,
            scale_factor: scale_factor.max(1),
            layer_usable_height,
            tail_fraction,
            flash_alpha,
            palette: palette_cell,
            canvas,
            flash_source: RefCell::new(None),
            debounce_source,
            scroll_hide_source: RefCell::new(None),
            focus_grace_source: RefCell::new(None),
            editor_cleanup: RefCell::new(Some(editor_cleanup)),
            closed: closed.clone(),
        });

        // External focus-loss dismissal (matches Kotlin `BubbleWindow.kt` & macOS
        // `BubbleWindowController.swift`): when the user clicks an external app or desktop while
        // the modal bubble holds focus, dismiss both the bubble and the Search Window.
        let ignore_focus_loss = Rc::new(Cell::new(true));
        let focus_check_scheduled = Rc::new(Cell::new(false));
        {
            let h_weak = Rc::downgrade(&handle);
            let parent_weak = parent.downgrade();
            let ignore = ignore_focus_loss.clone();
            let scheduled = focus_check_scheduled.clone();
            let on_external = callbacks.on_focus_lost_to_external.clone();
            window.connect_is_active_notify(move |w| {
                let Some(h) = h_weak.upgrade() else {
                    return;
                };
                if h.closed.get() {
                    return;
                }
                if w.is_active() {
                    ignore.set(false);
                    if let Some(src) = h.focus_grace_source.borrow_mut().take() {
                        src.remove();
                    }
                    if let Some(tv) = h.text_view.upgrade()
                        && !tv.has_focus()
                    {
                        tv.grab_focus();
                    }
                    return;
                }
                if ignore.get() || scheduled.replace(true) {
                    return;
                }
                let h_idle = Rc::downgrade(&h);
                let parent_idle = parent_weak.clone();
                let scheduled_idle = scheduled.clone();
                let on_external_idle = on_external.clone();
                glib::idle_add_local_once(move || {
                    scheduled_idle.set(false);
                    let Some(h) = h_idle.upgrade() else {
                        return;
                    };
                    if h.closed.get() || !h.window.is_visible() || h.window.is_active() {
                        return;
                    }
                    if parent_idle.upgrade().is_some_and(|p| p.is_active()) {
                        return;
                    }
                    on_external_idle(dialog_id);
                });
            });
        }
        {
            let h_weak = Rc::downgrade(&handle);
            let ignore = ignore_focus_loss;
            let src = glib::timeout_add_local_once(
                Duration::from_millis(BUBBLE_FOCUS_GRACE_MS),
                move || {
                    ignore.set(false);
                    if let Some(h) = h_weak.upgrade() {
                        h.focus_grace_source.borrow_mut().take();
                    }
                },
            );
            *handle.focus_grace_source.borrow_mut() = Some(src);
        }

        // Ensure editor caret/IME focus and X11 floating position are applied once mapped.
        {
            let h_weak = Rc::downgrade(&handle);
            window.connect_map(move |_| {
                if let Some(h) = h_weak.upgrade() {
                    h.focus_editor();
                    h.apply_x11_bounds(initial_bounds);
                }
            });
        }

        // Cleanup timers and notify shell on close.
        {
            let h_weak = Rc::downgrade(&handle);
            let on_closed = callbacks.on_closed.clone();
            window.connect_close_request(move |_| {
                if !closed.replace(true) {
                    if let Some(h) = h_weak.upgrade() {
                        h.cancel_timers();
                    }
                    on_closed(dialog_id);
                }
                glib::Propagation::Proceed
            });
        }

        window.present();
        handle.focus_editor();
        handle.apply_x11_bounds(initial_bounds);
        handle
    }

    /// Moves keyboard & IME focus into the embedded [`EditorTextView`].
    fn focus_editor(&self) {
        if let Some(tv) = self.text_view.upgrade() {
            tv.grab_focus();
        }
    }

    /// Updates theme palette when the user switches Light/Dark mode while the bubble is open.
    pub fn update_palette(&self, palette: ThemePalette) {
        self.palette.set(palette);
        self.canvas.queue_draw();
    }

    /// Repositions the bubble horizontally when the Search Window strip scrolls, or schedules
    /// the 100 ms auto-hide when the edited card scrolls completely out of view.
    pub fn update_anchor(
        self: &Rc<Self>,
        search_bounds: WindowBounds,
        item_center_x: Option<i32>,
        usable_top: Option<i32>,
    ) {
        if self.closed.get() {
            return;
        }
        if item_center_x.is_none() {
            if self.scroll_hide_source.borrow().is_none() {
                let weak = Rc::downgrade(self);
                let src = glib::timeout_add_local_once(
                    Duration::from_millis(
                        crate::stores::bubble_editor_store::SCROLL_OUT_HIDE_DELAY_MS,
                    ),
                    move || {
                        if let Some(h) = weak.upgrade() {
                            h.scroll_hide_source.borrow_mut().take();
                            h.close();
                        }
                    },
                );
                *self.scroll_hide_source.borrow_mut() = Some(src);
            }
            return;
        }

        if let Some(src) = self.scroll_hide_source.borrow_mut().take() {
            src.remove();
        }
        let (bounds, frac) =
            bubble_window_bounds(search_bounds, TOP_BAR_HEIGHT, item_center_x, usable_top);
        if (self.tail_fraction.get() - frac).abs() > 0.001 {
            self.tail_fraction.set(frac);
            self.canvas.queue_draw();
        }
        let effective_usable_height = self.layer_usable_height.unwrap_or_else(|| {
            (search_bounds.y + search_bounds.height - usable_top.unwrap_or(0))
                .max(search_bounds.height)
        });
        let placement = bubble_layer_placement(
            search_bounds,
            TOP_BAR_HEIGHT,
            item_center_x,
            effective_usable_height,
        );
        let parent_monitor = self
            .window
            .transient_for()
            .and_then(|p| p.surface())
            .and_then(|s| gdk::Display::default()?.monitor_at_surface(&s));
        wayland_layer_shell::position_bubble_layer_window(
            &self.window,
            parent_monitor.as_ref(),
            placement,
        );
        self.apply_x11_bounds(bounds);
    }

    /// Triggers Kotlin's modal attention sequence: system beep, raise/focus bubble, and a
    /// 2× `90 ms` primary-color outline flash.
    pub fn request_attention(self: &Rc<Self>) {
        if self.closed.get() {
            return;
        }
        if let Some(display) = gdk::Display::default() {
            display.beep();
        }
        self.window.present();
        self.focus_editor();
        if self.display_server == DisplayServer::X11 {
            x11_window::raise_x11_window(BUBBLE_WINDOW_TITLE, std::process::id(), true);
        }

        if let Some(prev) = self.flash_source.borrow_mut().take() {
            prev.remove();
        }

        // 4 phases: on (90ms) -> off (90ms) -> on (90ms) -> off (done)
        let phase = Rc::new(Cell::new(0u8));
        self.flash_alpha.set(1.0);
        self.canvas.queue_draw();

        let weak = Rc::downgrade(self);
        let src = glib::timeout_add_local(Duration::from_millis(ATTENTION_FLASH_MS), move || {
            let Some(h) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if h.closed.get() {
                h.flash_source.borrow_mut().take();
                return glib::ControlFlow::Break;
            }
            let next_phase = phase.get() + 1;
            phase.set(next_phase);
            match next_phase {
                1 => {
                    h.flash_alpha.set(0.0);
                    h.canvas.queue_draw();
                    glib::ControlFlow::Continue
                }
                2 => {
                    h.flash_alpha.set(1.0);
                    h.canvas.queue_draw();
                    glib::ControlFlow::Continue
                }
                _ => {
                    h.flash_alpha.set(0.0);
                    h.canvas.queue_draw();
                    h.flash_source.borrow_mut().take();
                    glib::ControlFlow::Break
                }
            }
        });
        *self.flash_source.borrow_mut() = Some(src);
    }

    pub fn close(&self) {
        self.cancel_timers();
        self.window.close();
    }

    fn cancel_timers(&self) {
        if let Some(src) = self.flash_source.borrow_mut().take() {
            src.remove();
        }
        if let Some(src) = self.debounce_source.borrow_mut().take() {
            src.remove();
        }
        if let Some(src) = self.scroll_hide_source.borrow_mut().take() {
            src.remove();
        }
        if let Some(src) = self.focus_grace_source.borrow_mut().take() {
            src.remove();
        }
        if let Some(cleanup) = self.editor_cleanup.borrow_mut().take() {
            cleanup();
        }
    }

    fn apply_x11_bounds(&self, logical_bounds: WindowBounds) {
        if self.display_server != DisplayServer::X11 {
            return;
        }
        let pid = std::process::id();
        let phys = logical_bounds.scaled(self.scale_factor);
        let apply = move || {
            x11_window::configure_x11_floating_window(BUBBLE_WINDOW_TITLE, pid, phys, false);
        };
        apply();
        glib::idle_add_local_once(apply);
        glib::timeout_add_local_once(Duration::from_millis(30), apply);
    }
}

/// Draws the Kotlin `BubbleShape` (rounded rect + bottom downward triangular tail) plus optional
/// `attention_flash` stroke.
fn draw_bubble_background(
    cr: &cairo::Context,
    width: f64,
    height: f64,
    tail_fraction: f64,
    flash_alpha: f64,
    palette: ThemePalette,
) {
    let cr_rad = BUBBLE_CORNER_RADIUS;
    let th = f64::from(BUBBLE_TAIL_HEIGHT);
    let body_bottom = (height - th).max(cr_rad * 2.0);
    let half_tail = BUBBLE_TAIL_WIDTH / 2.0;
    let cx = bubble_tail_clamped_center_x(width, cr_rad, BUBBLE_TAIL_WIDTH, tail_fraction);

    let trace_path = |ctx: &cairo::Context, inset: f64| {
        let x0 = inset;
        let y0 = inset;
        let x1 = (width - inset).max(x0 + 2.0);
        let y_bot = (body_bottom - inset).max(y0 + 2.0);
        let y_tip = (height - inset).max(y_bot);
        let r = (cr_rad - inset).max(1.0);
        let pi = std::f64::consts::PI;

        ctx.new_sub_path();
        ctx.move_to(x0 + r, y0);
        ctx.line_to(x1 - r, y0);
        ctx.arc(x1 - r, y0 + r, r, -pi / 2.0, 0.0);
        ctx.line_to(x1, y_bot - r);
        ctx.arc(x1 - r, y_bot - r, r, 0.0, pi / 2.0);
        ctx.line_to(cx + half_tail, y_bot);
        ctx.line_to(cx, y_tip);
        ctx.line_to(cx - half_tail, y_bot);
        ctx.line_to(x0 + r, y_bot);
        ctx.arc(x0 + r, y_bot - r, r, pi / 2.0, pi);
        ctx.line_to(x0, y0 + r);
        ctx.arc(x0 + r, y0 + r, r, pi, 1.5 * pi);
        ctx.close_path();
    };

    // Clear transparent backdrop
    cr.set_operator(cairo::Operator::Source);
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.0);
    let _ = cr.paint();
    cr.set_operator(cairo::Operator::Over);

    // Fill surface color
    let surface = ArgbColor::from_u32(palette.scheme.surface);
    trace_path(cr, 0.5);
    cr.set_source_rgba(
        f64::from(surface.r) / 255.0,
        f64::from(surface.g) / 255.0,
        f64::from(surface.b) / 255.0,
        1.0,
    );
    let _ = cr.fill_preserve();

    // Subtle outline matching theme border
    let border = ArgbColor::from_u32(palette.ui.section_card_border);
    cr.set_source_rgba(
        f64::from(border.r) / 255.0,
        f64::from(border.g) / 255.0,
        f64::from(border.b) / 255.0,
        f64::from(border.a) / 255.0,
    );
    cr.set_line_width(1.0);
    let _ = cr.stroke();

    // Attention flash outline in Material 3 primary color
    if flash_alpha > 0.01 {
        let primary = ArgbColor::from_u32(palette.scheme.primary);
        trace_path(cr, 2.0);
        cr.set_source_rgba(
            f64::from(primary.r) / 255.0,
            f64::from(primary.g) / 255.0,
            f64::from(primary.b) / 255.0,
            flash_alpha.clamp(0.0, 1.0),
        );
        cr.set_line_width(4.0);
        let _ = cr.stroke();
    }
}

// ============================================================================
// Plain-Text Editor (`PasteTextEditContentView.kt`)
// ============================================================================

#[allow(clippy::too_many_arguments)]
fn build_text_editor_content(
    container: &gtk4::Box,
    dialog_id: u64,
    session: PasteEditSession,
    debounce_source: &Rc<RefCell<Option<glib::SourceId>>>,
    on_save: Rc<dyn Fn(u64, i64, String, String)>,
    on_close: Rc<dyn Fn()>,
    translate: Rc<dyn Fn(&str) -> String>,
) -> EditorHandles {
    let original_text = sanitize_for_gtk_label(session.text.as_deref().unwrap_or("")).into_owned();
    let history = Rc::new(RefCell::new(EditHistory::new(original_text.clone())));
    let suppress_change = Rc::new(Cell::new(false));

    let overlay = gtk4::Overlay::new();
    overlay.set_hexpand(true);
    overlay.set_vexpand(true);

    // Editor canvas container (`padding(horizontal = 12, top = 12, bottom = 74)`).
    let editor_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    editor_box.add_css_class("cp-bubble-editor-box");
    editor_box.set_margin_start(12);
    editor_box.set_margin_end(12);
    editor_box.set_margin_top(12);
    editor_box.set_margin_bottom(76);
    editor_box.set_hexpand(true);
    editor_box.set_vexpand(true);

    let text_view = EditorTextView::new();
    text_view.add_css_class("cp-bubble-text-view");
    text_view.set_editable(true);
    text_view.set_wrap_mode(gtk4::WrapMode::WordChar);
    text_view.set_top_margin(10);
    text_view.set_bottom_margin(10);
    text_view.set_left_margin(12);
    text_view.set_right_margin(12);

    let buf = text_view.buffer();
    buf.set_enable_undo(false);
    text_view.attach_undo_action_sync(&buf);
    buf.begin_irreversible_action();
    buf.set_text(&original_text);
    buf.end_irreversible_action();

    let scrolled = gtk4::ScrolledWindow::builder()
        .hexpand(true)
        .vexpand(true)
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .child(&text_view)
        .build();
    editor_box.append(&scrolled);
    overlay.set_child(Some(&editor_box));

    // Floating bottom toolbar pill + Save FAB (`TextEditFloatingToolbar`).
    let toolbar_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    toolbar_row.set_halign(gtk4::Align::Center);
    toolbar_row.set_valign(gtk4::Align::End);
    toolbar_row.set_margin_bottom(12);

    let pill = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    pill.add_css_class("cp-bubble-toolbar");

    let undo_btn = make_toolbar_icon_button(CrossPasteIcon::Undo, &translate("undo"));
    let redo_btn = make_toolbar_icon_button(CrossPasteIcon::Redo, &translate("redo"));
    let close_btn = make_toolbar_icon_button(CrossPasteIcon::Close, &translate("cancel"));
    pill.append(&undo_btn);
    pill.append(&redo_btn);
    pill.append(&close_btn);

    let save_fab = gtk4::Button::new();
    save_fab.add_css_class("cp-bubble-save-fab");
    save_fab.set_focusable(false);
    save_fab.set_child(Some(&icon_image(CrossPasteIcon::Save, 20)));
    save_fab.set_tooltip_text(Some(&translate("save")));

    toolbar_row.append(&pill);
    toolbar_row.append(&save_fab);
    overlay.add_overlay(&toolbar_row);
    container.append(&overlay);

    // Keep only weak GObject references inside signal closures so closing the editor drops the
    // `TextBuffer` and its bounded undo/redo history immediately without reference cycles.
    // Syncs `GtkTextView`'s built-in `text.undo` / `text.redo` class actions so the context menu,
    // keyboard shortcuts, and floating toolbar all share one unified `EditHistory`.
    let refresh_controls = {
        let history = history.clone();
        let orig = original_text.clone();
        let tv_weak = text_view.downgrade();
        let undo_weak = undo_btn.downgrade();
        let redo_weak = redo_btn.downgrade();
        let save_weak = save_fab.downgrade();
        Rc::new(move |b: &gtk4::TextBuffer| {
            let cur = b.text(&b.start_iter(), &b.end_iter(), false).to_string();
            let h = history.borrow();
            let can_undo = h.can_undo() || cur != *h.current();
            let can_redo = h.can_redo();
            if let Some(btn) = undo_weak.upgrade() {
                btn.set_sensitive(can_undo);
            }
            if let Some(btn) = redo_weak.upgrade() {
                btn.set_sensitive(can_redo);
            }
            if let Some(tv) = tv_weak.upgrade() {
                tv.set_undo_redo_enabled(can_undo, can_redo);
            }
            let has_changes = text_edit_has_changes(&orig, &cur);
            if let Some(fab) = save_weak.upgrade() {
                fab.set_sensitive(has_changes);
                if has_changes {
                    fab.add_css_class("active");
                } else {
                    fab.remove_css_class("active");
                }
            }
        })
    };
    refresh_controls(&buf);

    // Observe buffer changes with bounded 50-entry history.
    let changed_handler_id = {
        let history = history.clone();
        let suppress = suppress_change.clone();
        let debounce = debounce_source.clone();
        let refresh = refresh_controls.clone();
        buf.connect_changed(move |b| {
            if suppress.get() {
                return;
            }
            refresh(b);
            if let Some(prev) = debounce.borrow_mut().take() {
                prev.remove();
            }
            let b_weak = b.downgrade();
            let h_ref = history.clone();
            let deb_ref = debounce.clone();
            let refresh_ref = refresh.clone();
            let src = glib::timeout_add_local_once(
                Duration::from_millis(HTML_UNDO_DEBOUNCE_MS),
                move || {
                    deb_ref.borrow_mut().take();
                    if let Some(buf_now) = b_weak.upgrade() {
                        let txt = buf_now
                            .text(&buf_now.start_iter(), &buf_now.end_iter(), false)
                            .to_string();
                        h_ref.borrow_mut().push(txt);
                        refresh_ref(&buf_now);
                    }
                },
            );
            *debounce.borrow_mut() = Some(src);
        })
    };

    // Undo / Redo actions
    let do_undo = {
        let history = history.clone();
        let buf_weak = buf.downgrade();
        let suppress = suppress_change.clone();
        let debounce = debounce_source.clone();
        let refresh = refresh_controls.clone();
        Rc::new(move || {
            let Some(buf_now) = buf_weak.upgrade() else {
                return;
            };
            if let Some(prev) = debounce.borrow_mut().take() {
                prev.remove();
                let txt = buf_now
                    .text(&buf_now.start_iter(), &buf_now.end_iter(), false)
                    .to_string();
                history.borrow_mut().push(txt);
            }
            let restored = history.borrow_mut().undo().cloned();
            if let Some(txt) = restored {
                suppress.set(true);
                buf_now.set_text(&txt);
                suppress.set(false);
            }
            refresh(&buf_now);
        })
    };

    let do_redo = {
        let history = history.clone();
        let buf_weak = buf.downgrade();
        let suppress = suppress_change.clone();
        let debounce = debounce_source.clone();
        let refresh = refresh_controls.clone();
        Rc::new(move || {
            let Some(buf_now) = buf_weak.upgrade() else {
                return;
            };
            if let Some(prev) = debounce.borrow_mut().take() {
                prev.remove();
            }
            let restored = history.borrow_mut().redo().cloned();
            if let Some(txt) = restored {
                suppress.set(true);
                buf_now.set_text(&txt);
                suppress.set(false);
            }
            refresh(&buf_now);
        })
    };

    {
        let u = do_undo.clone();
        undo_btn.connect_clicked(move |_| u());
    }
    text_view.set_on_undo(do_undo.clone());
    {
        let r = do_redo.clone();
        redo_btn.connect_clicked(move |_| r());
    }
    text_view.set_on_redo(do_redo.clone());
    {
        let c = on_close.clone();
        close_btn.connect_clicked(move |_| c());
    }

    // Ctrl+Z / Ctrl+Shift+Z / Ctrl+Y inside text view
    {
        let u = do_undo.clone();
        let r = do_redo.clone();
        let key_ctrl = gtk4::EventControllerKey::new();
        key_ctrl.connect_key_pressed(move |_, key, _, mods| {
            if mods.contains(gdk::ModifierType::CONTROL_MASK) {
                match key {
                    gdk::Key::z | gdk::Key::Z if mods.contains(gdk::ModifierType::SHIFT_MASK) => {
                        r();
                        return glib::Propagation::Stop;
                    }
                    gdk::Key::z | gdk::Key::Z => {
                        u();
                        return glib::Propagation::Stop;
                    }
                    gdk::Key::y | gdk::Key::Y => {
                        r();
                        return glib::Propagation::Stop;
                    }
                    _ => {}
                }
            }
            glib::Propagation::Proceed
        });
        text_view.add_controller(key_ctrl);
    }

    let paste_id = session.paste_id;
    let orig_hash = session.original_content_hash;
    let do_save: Rc<dyn Fn()> = {
        let buf_weak = buf.downgrade();
        let orig = original_text;
        Rc::new(move || {
            let Some(buf_now) = buf_weak.upgrade() else {
                return;
            };
            let current = buf_now
                .text(&buf_now.start_iter(), &buf_now.end_iter(), false)
                .to_string();
            if !text_edit_has_changes(&orig, &current) {
                return;
            }
            on_save(dialog_id, paste_id, current, orig_hash.clone());
        })
    };
    {
        let s = do_save.clone();
        save_fab.connect_clicked(move |_| s());
    }

    let cleanup: Box<dyn FnOnce()> = {
        let tv_weak = text_view.downgrade();
        let buf_weak = buf.downgrade();
        let history = history.clone();
        Box::new(move || {
            history.borrow_mut().reset(String::new());
            if let Some(tv) = tv_weak.upgrade() {
                tv.clear_undo_callbacks(buf_weak.upgrade().as_ref());
            }
            if let Some(b) = buf_weak.upgrade() {
                b.disconnect(changed_handler_id);
                if b.has_selection() {
                    b.place_cursor(&b.start_iter());
                }
            }
        })
    };

    EditorHandles {
        text_view,
        save: do_save,
        cleanup,
    }
}

// ============================================================================
// HTML Rich-Text Editor (`PasteHtmlEditContentView.kt`)
// ============================================================================

#[allow(clippy::too_many_arguments)]
fn build_html_editor_content(
    container: &gtk4::Box,
    dialog_id: u64,
    session: PasteEditSession,
    palette: ThemePalette,
    debounce_source: &Rc<RefCell<Option<glib::SourceId>>>,
    on_save: Rc<dyn Fn(u64, i64, RichTextDocument, String)>,
    on_close: Rc<dyn Fn()>,
    translate: Rc<dyn Fn(&str) -> String>,
) -> EditorHandles {
    let initial_doc = session
        .rich_document
        .as_ref()
        .map(RichTextDocument::normalized)
        .unwrap_or_default();

    let (eff_bg, eff_fg) = resolve_html_editor_colors(
        session.html_background_argb,
        ArgbColor::from_u32(palette.scheme.background),
        ArgbColor::from_u32(palette.scheme.on_background),
        palette.is_dark,
    );

    let history = Rc::new(RefCell::new(EditHistory::new(initial_doc.clone())));
    let suppress_change = Rc::new(Cell::new(false));
    let color_tags: Rc<RefCell<HashMap<String, RichTextStyle>>> =
        Rc::new(RefCell::new(HashMap::new()));
    let active_typing_style = Rc::new(Cell::new(RichTextStyle::default()));

    let overlay = gtk4::Overlay::new();
    overlay.set_hexpand(true);
    overlay.set_vexpand(true);

    let editor_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    editor_box.add_css_class("cp-bubble-editor-box");
    apply_inline_css(
        &editor_box,
        &format!(
            "box.cp-bubble-editor-box {{ background-color: {}; color: {}; }}",
            eff_bg.to_css_rgba(),
            eff_fg.to_css_rgba()
        ),
    );
    editor_box.set_margin_start(12);
    editor_box.set_margin_end(12);
    editor_box.set_margin_top(12);
    editor_box.set_margin_bottom(76);
    editor_box.set_hexpand(true);
    editor_box.set_vexpand(true);

    let text_view = EditorTextView::new();
    text_view.add_css_class("cp-bubble-text-view");
    apply_inline_css(
        &text_view,
        &format!(
            "textview.cp-bubble-text-view, textview.cp-bubble-text-view text {{ background-color: transparent; color: {}; }}",
            eff_fg.to_css_rgba()
        ),
    );
    text_view.set_editable(true);
    text_view.set_wrap_mode(gtk4::WrapMode::WordChar);
    text_view.set_top_margin(10);
    text_view.set_bottom_margin(10);
    text_view.set_left_margin(12);
    text_view.set_right_margin(12);

    let buf = text_view.buffer();
    buf.set_enable_undo(false);
    text_view.attach_undo_action_sync(&buf);
    ensure_base_rich_tags(&buf);
    populate_rich_buffer(&buf, &initial_doc, &mut color_tags.borrow_mut());
    // Place cursor at start matching Kotlin `richTextState.selection = TextRange.Zero`.
    buf.place_cursor(&buf.start_iter());

    let scrolled = gtk4::ScrolledWindow::builder()
        .hexpand(true)
        .vexpand(true)
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .child(&text_view)
        .build();
    editor_box.append(&scrolled);
    overlay.set_child(Some(&editor_box));

    // Floating bottom pill toolbar (`HtmlEditFloatingToolbar`):
    // Bold, Italic, Underline, Strikethrough, Undo, Redo, Close + Save FAB.
    let toolbar_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    toolbar_row.set_halign(gtk4::Align::Center);
    toolbar_row.set_valign(gtk4::Align::End);
    toolbar_row.set_margin_bottom(12);

    let pill = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
    pill.add_css_class("cp-bubble-toolbar");

    let bold_btn = make_toolbar_icon_button(CrossPasteIcon::FormatBold, &translate("format_bold"));
    let italic_btn =
        make_toolbar_icon_button(CrossPasteIcon::FormatItalic, &translate("format_italic"));
    let underline_btn = make_toolbar_icon_button(
        CrossPasteIcon::FormatUnderlined,
        &translate("format_underline"),
    );
    let strike_btn = make_toolbar_icon_button(
        CrossPasteIcon::FormatStrikethrough,
        &translate("format_strikethrough"),
    );
    let undo_btn = make_toolbar_icon_button(CrossPasteIcon::Undo, &translate("undo"));
    let redo_btn = make_toolbar_icon_button(CrossPasteIcon::Redo, &translate("redo"));
    let close_btn = make_toolbar_icon_button(CrossPasteIcon::Close, &translate("cancel"));

    for btn in [
        &bold_btn,
        &italic_btn,
        &underline_btn,
        &strike_btn,
        &undo_btn,
        &redo_btn,
        &close_btn,
    ] {
        pill.append(btn);
    }

    let save_fab = gtk4::Button::new();
    save_fab.add_css_class("cp-bubble-save-fab");
    save_fab.set_focusable(false);
    save_fab.set_child(Some(&icon_image(CrossPasteIcon::Save, 20)));
    save_fab.set_tooltip_text(Some(&translate("save")));

    toolbar_row.append(&pill);
    toolbar_row.append(&save_fab);
    overlay.add_overlay(&toolbar_row);
    container.append(&overlay);

    // Keep only weak GObject references inside signal closures so closing the editor drops the
    // `TextBuffer` and its bounded undo/redo history immediately without reference cycles.
    let update_format_buttons = {
        let active_style = active_typing_style.clone();
        let bold_weak = bold_btn.downgrade();
        let italic_weak = italic_btn.downgrade();
        let underline_weak = underline_btn.downgrade();
        let strike_weak = strike_btn.downgrade();
        Rc::new(move |b: &gtk4::TextBuffer| {
            let st = active_style_at_selection(b, active_style.get());
            if let Some(btn) = bold_weak.upgrade() {
                set_active_class(&btn, st.bold);
            }
            if let Some(btn) = italic_weak.upgrade() {
                set_active_class(&btn, st.italic);
            }
            if let Some(btn) = underline_weak.upgrade() {
                set_active_class(&btn, st.underline);
            }
            if let Some(btn) = strike_weak.upgrade() {
                set_active_class(&btn, st.strikethrough);
            }
        })
    };

    let refresh_controls = {
        let history = history.clone();
        let color_tags = color_tags.clone();
        let orig = initial_doc.clone();
        let tv_weak = text_view.downgrade();
        let undo_weak = undo_btn.downgrade();
        let redo_weak = redo_btn.downgrade();
        let save_weak = save_fab.downgrade();
        let update_fmt = update_format_buttons.clone();
        Rc::new(move |b: &gtk4::TextBuffer| {
            let current_doc = extract_rich_buffer(b, &color_tags.borrow());
            let has_changes = current_doc != orig;
            let h = history.borrow();
            let can_undo = h.can_undo() || current_doc != *h.current();
            let can_redo = h.can_redo();
            if let Some(btn) = undo_weak.upgrade() {
                btn.set_sensitive(can_undo);
            }
            if let Some(btn) = redo_weak.upgrade() {
                btn.set_sensitive(can_redo);
            }
            if let Some(tv) = tv_weak.upgrade() {
                tv.set_undo_redo_enabled(can_undo, can_redo);
            }
            if let Some(fab) = save_weak.upgrade() {
                fab.set_sensitive(has_changes);
                if has_changes {
                    fab.add_css_class("active");
                } else {
                    fab.remove_css_class("active");
                }
            }
            update_fmt(b);
        })
    };
    refresh_controls(&buf);

    // Sync pending typing style when user moves the cursor.
    let mark_set_handler_id = {
        let active_style = active_typing_style.clone();
        let update_fmt = update_format_buttons.clone();
        let suppress = suppress_change.clone();
        buf.connect_mark_set(move |b, iter, mark| {
            if suppress.get() {
                return;
            }
            if mark.name().as_deref() == Some("insert") {
                active_style.set(style_at_iter(b, iter));
                update_fmt(b);
            }
        })
    };

    // Record inserted char range before GTK mutates the buffer, then apply `active_typing_style`
    // in `connect_changed` once the text is committed (avoids mutating inside `insert-text`).
    let pending_insert_range: Rc<Cell<Option<(i32, i32)>>> = Rc::new(Cell::new(None));
    let insert_text_handler_id = {
        let pending_range = pending_insert_range.clone();
        let suppress = suppress_change.clone();
        buf.connect_insert_text(move |_, iter, text| {
            if suppress.get() || text.is_empty() {
                return;
            }
            let char_len = text.chars().count() as i32;
            if char_len > 0 {
                pending_range.set(Some((iter.offset(), char_len)));
            }
        })
    };

    // Debounced 300ms snapshot recording for undo/redo + apply pending typing style.
    let changed_handler_id = {
        let history = history.clone();
        let color_tags = color_tags.clone();
        let suppress = suppress_change.clone();
        let debounce = debounce_source.clone();
        let refresh = refresh_controls.clone();
        let active_style = active_typing_style.clone();
        let pending_range = pending_insert_range;
        buf.connect_changed(move |b| {
            if suppress.get() {
                pending_range.set(None);
                return;
            }
            if let Some((start_off, char_len)) = pending_range.take() {
                let start_iter = b.iter_at_offset(start_off);
                let end_iter = b.iter_at_offset(start_off.saturating_add(char_len));
                let desired = active_style.get();
                suppress.set(true);
                apply_or_remove_flag(b, TAG_BOLD, desired.bold, &start_iter, &end_iter);
                apply_or_remove_flag(b, TAG_ITALIC, desired.italic, &start_iter, &end_iter);
                apply_or_remove_flag(b, TAG_UNDERLINE, desired.underline, &start_iter, &end_iter);
                apply_or_remove_flag(b, TAG_STRIKE, desired.strikethrough, &start_iter, &end_iter);
                suppress.set(false);
            }
            refresh(b);
            if let Some(prev) = debounce.borrow_mut().take() {
                prev.remove();
            }
            let b_weak = b.downgrade();
            let h_ref = history.clone();
            let tags_ref = color_tags.clone();
            let deb_ref = debounce.clone();
            let refresh_ref = refresh.clone();
            let src = glib::timeout_add_local_once(
                Duration::from_millis(HTML_UNDO_DEBOUNCE_MS),
                move || {
                    deb_ref.borrow_mut().take();
                    if let Some(buf_now) = b_weak.upgrade() {
                        let doc = extract_rich_buffer(&buf_now, &tags_ref.borrow());
                        h_ref.borrow_mut().push(doc);
                        refresh_ref(&buf_now);
                    }
                },
            );
            *debounce.borrow_mut() = Some(src);
        })
    };

    let toggle_format = {
        let buf_weak = buf.downgrade();
        let history = history.clone();
        let color_tags = color_tags.clone();
        let active_style = active_typing_style.clone();
        let debounce = debounce_source.clone();
        let refresh = refresh_controls.clone();
        Rc::new(move |toggle: RichTextFormatToggle| {
            let Some(buf_now) = buf_weak.upgrade() else {
                return;
            };
            if let Some((start, end)) = buf_now.selection_bounds() {
                // Flush any pending debounced typing snapshot BEFORE mutating formatting tags
                // so a single Undo reverts only the format toggle and preserves newly typed text.
                if let Some(prev) = debounce.borrow_mut().take() {
                    prev.remove();
                    let pre_format_doc = extract_rich_buffer(&buf_now, &color_tags.borrow());
                    history.borrow_mut().push(pre_format_doc);
                }
                let tag_name = format_tag_name(toggle);
                let already_all = range_has_tag(&buf_now, tag_name, &start, &end);
                if already_all {
                    buf_now.remove_tag_by_name(tag_name, &start, &end);
                } else {
                    buf_now.apply_tag_by_name(tag_name, &start, &end);
                }
                let doc = extract_rich_buffer(&buf_now, &color_tags.borrow());
                history.borrow_mut().push(doc);
            } else {
                let mut st = active_style.get();
                match toggle {
                    RichTextFormatToggle::Bold => st.bold = !st.bold,
                    RichTextFormatToggle::Italic => st.italic = !st.italic,
                    RichTextFormatToggle::Underline => st.underline = !st.underline,
                    RichTextFormatToggle::Strikethrough => st.strikethrough = !st.strikethrough,
                }
                active_style.set(st);
            }
            refresh(&buf_now);
        })
    };

    for (btn, kind) in [
        (&bold_btn, RichTextFormatToggle::Bold),
        (&italic_btn, RichTextFormatToggle::Italic),
        (&underline_btn, RichTextFormatToggle::Underline),
        (&strike_btn, RichTextFormatToggle::Strikethrough),
    ] {
        let tf = toggle_format.clone();
        btn.connect_clicked(move |_| tf(kind));
    }

    let do_undo = {
        let history = history.clone();
        let buf_weak = buf.downgrade();
        let color_tags = color_tags.clone();
        let suppress = suppress_change.clone();
        let debounce = debounce_source.clone();
        let refresh = refresh_controls.clone();
        Rc::new(move || {
            let Some(buf_now) = buf_weak.upgrade() else {
                return;
            };
            if let Some(prev) = debounce.borrow_mut().take() {
                prev.remove();
                let doc = extract_rich_buffer(&buf_now, &color_tags.borrow());
                history.borrow_mut().push(doc);
            }
            let restored = history.borrow_mut().undo().cloned();
            if let Some(doc) = restored {
                suppress.set(true);
                populate_rich_buffer(&buf_now, &doc, &mut color_tags.borrow_mut());
                suppress.set(false);
            }
            refresh(&buf_now);
        })
    };

    let do_redo = {
        let history = history.clone();
        let buf_weak = buf.downgrade();
        let color_tags = color_tags.clone();
        let suppress = suppress_change.clone();
        let debounce = debounce_source.clone();
        let refresh = refresh_controls.clone();
        Rc::new(move || {
            let Some(buf_now) = buf_weak.upgrade() else {
                return;
            };
            if let Some(prev) = debounce.borrow_mut().take() {
                prev.remove();
            }
            let restored = history.borrow_mut().redo().cloned();
            if let Some(doc) = restored {
                suppress.set(true);
                populate_rich_buffer(&buf_now, &doc, &mut color_tags.borrow_mut());
                suppress.set(false);
            }
            refresh(&buf_now);
        })
    };

    {
        let u = do_undo.clone();
        undo_btn.connect_clicked(move |_| u());
    }
    text_view.set_on_undo(do_undo.clone());
    {
        let r = do_redo.clone();
        redo_btn.connect_clicked(move |_| r());
    }
    text_view.set_on_redo(do_redo.clone());
    {
        let c = on_close.clone();
        close_btn.connect_clicked(move |_| c());
    }

    // Formatting & undo/redo keyboard shortcuts inside the rich text editor.
    {
        let tf = toggle_format.clone();
        let u = do_undo.clone();
        let r = do_redo.clone();
        let key_ctrl = gtk4::EventControllerKey::new();
        key_ctrl.connect_key_pressed(move |_, key, _, mods| {
            if mods.contains(gdk::ModifierType::CONTROL_MASK) {
                match key {
                    gdk::Key::b | gdk::Key::B => {
                        tf(RichTextFormatToggle::Bold);
                        return glib::Propagation::Stop;
                    }
                    gdk::Key::i | gdk::Key::I => {
                        tf(RichTextFormatToggle::Italic);
                        return glib::Propagation::Stop;
                    }
                    gdk::Key::u | gdk::Key::U => {
                        tf(RichTextFormatToggle::Underline);
                        return glib::Propagation::Stop;
                    }
                    gdk::Key::z | gdk::Key::Z if mods.contains(gdk::ModifierType::SHIFT_MASK) => {
                        r();
                        return glib::Propagation::Stop;
                    }
                    gdk::Key::z | gdk::Key::Z => {
                        u();
                        return glib::Propagation::Stop;
                    }
                    gdk::Key::y | gdk::Key::Y => {
                        r();
                        return glib::Propagation::Stop;
                    }
                    _ => {}
                }
            }
            glib::Propagation::Proceed
        });
        text_view.add_controller(key_ctrl);
    }

    let paste_id = session.paste_id;
    let orig_hash = session.original_content_hash;
    let do_save: Rc<dyn Fn()> = {
        let buf_weak = buf.downgrade();
        let color_tags = color_tags.clone();
        let orig = initial_doc;
        Rc::new(move || {
            let Some(buf_now) = buf_weak.upgrade() else {
                return;
            };
            let doc = extract_rich_buffer(&buf_now, &color_tags.borrow());
            if doc == orig {
                return;
            }
            on_save(dialog_id, paste_id, doc, orig_hash.clone());
        })
    };
    {
        let s = do_save.clone();
        save_fab.connect_clicked(move |_| s());
    }

    let cleanup: Box<dyn FnOnce()> = {
        let tv_weak = text_view.downgrade();
        let buf_weak = buf.downgrade();
        let history = history.clone();
        let color_tags = color_tags.clone();
        Box::new(move || {
            history.borrow_mut().reset(RichTextDocument::default());
            color_tags.borrow_mut().clear();
            if let Some(tv) = tv_weak.upgrade() {
                tv.clear_undo_callbacks(buf_weak.upgrade().as_ref());
            }
            if let Some(b) = buf_weak.upgrade() {
                b.disconnect(mark_set_handler_id);
                b.disconnect(insert_text_handler_id);
                b.disconnect(changed_handler_id);
                if b.has_selection() {
                    b.place_cursor(&b.start_iter());
                }
            }
        })
    };

    EditorHandles {
        text_view,
        save: do_save,
        cleanup,
    }
}

// ============================================================================
// GTK TextBuffer <-> RichTextDocument Orthogonal Tag Adapter
// ============================================================================

fn ensure_base_rich_tags(buf: &gtk4::TextBuffer) {
    let table = buf.tag_table();
    if table.lookup(TAG_BOLD).is_none() {
        let t = gtk4::TextTag::builder().name(TAG_BOLD).weight(700).build();
        table.add(&t);
    }
    if table.lookup(TAG_ITALIC).is_none() {
        let t = gtk4::TextTag::builder()
            .name(TAG_ITALIC)
            .style(pango::Style::Italic)
            .build();
        table.add(&t);
    }
    if table.lookup(TAG_UNDERLINE).is_none() {
        let t = gtk4::TextTag::builder()
            .name(TAG_UNDERLINE)
            .underline(pango::Underline::Single)
            .build();
        table.add(&t);
    }
    if table.lookup(TAG_STRIKE).is_none() {
        let t = gtk4::TextTag::builder()
            .name(TAG_STRIKE)
            .strikethrough(true)
            .build();
        table.add(&t);
    }
}

fn ensure_color_tag(
    buf: &gtk4::TextBuffer,
    color_tags: &mut HashMap<String, RichTextStyle>,
    argb: i32,
    is_bg: bool,
) -> String {
    let name = if is_bg {
        format!("{TAG_BG_PREFIX}{:08X}", argb as u32)
    } else {
        format!("{TAG_FG_PREFIX}{:08X}", argb as u32)
    };
    let table = buf.tag_table();
    if table.lookup(&name).is_none() {
        let tag = gtk4::TextTag::builder().name(&name).build();
        let rgba = argb_to_gdk_rgba(argb);
        if is_bg {
            tag.set_background_rgba(Some(&rgba));
        } else {
            tag.set_foreground_rgba(Some(&rgba));
        }
        table.add(&tag);
    }
    let mut st = RichTextStyle::default();
    if is_bg {
        st.background_argb = Some(argb);
    } else {
        st.foreground_argb = Some(argb);
    }
    color_tags.insert(name.clone(), st);
    name
}

fn populate_rich_buffer(
    buf: &gtk4::TextBuffer,
    doc: &RichTextDocument,
    color_tags: &mut HashMap<String, RichTextStyle>,
) {
    ensure_base_rich_tags(buf);
    buf.begin_irreversible_action();
    buf.set_text("");

    for (p_idx, para) in doc.paragraphs.iter().enumerate() {
        if p_idx > 0 {
            let mut end = buf.end_iter();
            buf.insert(&mut end, "\n");
        }
        for run in &para.runs {
            if run.text.is_empty() {
                continue;
            }
            let sanitized = sanitize_for_gtk_label(&run.text);
            let start_offset = buf.char_count();
            let mut end = buf.end_iter();
            buf.insert(&mut end, sanitized.as_ref());

            if !run.style.is_plain() {
                let start_iter = buf.iter_at_offset(start_offset);
                let end_iter = buf.end_iter();
                if run.style.bold {
                    buf.apply_tag_by_name(TAG_BOLD, &start_iter, &end_iter);
                }
                if run.style.italic {
                    buf.apply_tag_by_name(TAG_ITALIC, &start_iter, &end_iter);
                }
                if run.style.underline {
                    buf.apply_tag_by_name(TAG_UNDERLINE, &start_iter, &end_iter);
                }
                if run.style.strikethrough {
                    buf.apply_tag_by_name(TAG_STRIKE, &start_iter, &end_iter);
                }
                if let Some(fg) = run.style.foreground_argb {
                    let name = ensure_color_tag(buf, color_tags, fg, false);
                    buf.apply_tag_by_name(&name, &start_iter, &end_iter);
                }
                if let Some(bg) = run.style.background_argb {
                    let name = ensure_color_tag(buf, color_tags, bg, true);
                    buf.apply_tag_by_name(&name, &start_iter, &end_iter);
                }
            }
        }
    }

    buf.end_irreversible_action();
}

fn extract_rich_buffer(
    buf: &gtk4::TextBuffer,
    color_tags: &HashMap<String, RichTextStyle>,
) -> RichTextDocument {
    let mut cur = buf.start_iter();
    let end = buf.end_iter();
    let mut segments: Vec<(String, RichTextStyle)> = Vec::new();

    while cur < end {
        let mut active_styles = Vec::new();
        for tag in cur.tags() {
            if let Some(name) = tag.name() {
                let n = name.as_str();
                match n {
                    TAG_BOLD => active_styles.push(RichTextStyle {
                        bold: true,
                        ..Default::default()
                    }),
                    TAG_ITALIC => active_styles.push(RichTextStyle {
                        italic: true,
                        ..Default::default()
                    }),
                    TAG_UNDERLINE => active_styles.push(RichTextStyle {
                        underline: true,
                        ..Default::default()
                    }),
                    TAG_STRIKE => active_styles.push(RichTextStyle {
                        strikethrough: true,
                        ..Default::default()
                    }),
                    other => {
                        if let Some(st) = color_tags.get(other).copied() {
                            active_styles.push(st);
                        }
                    }
                }
            }
        }
        let style = merge_rich_text_styles(&active_styles);

        let mut next = cur;
        if !next.forward_to_tag_toggle(None::<&gtk4::TextTag>) {
            next = end;
        }
        if next <= cur {
            break;
        }
        let text = buf.text(&cur, &next, false).to_string();
        if !text.is_empty() {
            segments.push((text, style));
        }
        cur = next;
    }

    rich_text_from_styled_segments(segments.iter().map(|(t, s)| (t.as_str(), *s)))
}

fn format_tag_name(toggle: RichTextFormatToggle) -> &'static str {
    match toggle {
        RichTextFormatToggle::Bold => TAG_BOLD,
        RichTextFormatToggle::Italic => TAG_ITALIC,
        RichTextFormatToggle::Underline => TAG_UNDERLINE,
        RichTextFormatToggle::Strikethrough => TAG_STRIKE,
    }
}

fn range_has_tag(
    buf: &gtk4::TextBuffer,
    tag_name: &str,
    start: &gtk4::TextIter,
    end: &gtk4::TextIter,
) -> bool {
    let Some(tag) = buf.tag_table().lookup(tag_name) else {
        return false;
    };
    let mut cur = *start;
    if cur >= *end {
        return cur.has_tag(&tag);
    }
    while cur < *end {
        if !cur.has_tag(&tag) {
            return false;
        }
        if !cur.forward_to_tag_toggle(Some(&tag)) {
            break;
        }
    }
    true
}

fn style_at_iter(buf: &gtk4::TextBuffer, iter: &gtk4::TextIter) -> RichTextStyle {
    // Check character immediately before cursor if at end of a styled span.
    let mut probe = *iter;
    if !probe.is_start() && probe.tags().is_empty() {
        probe.backward_char();
    }
    let mut st = RichTextStyle::default();
    let table = buf.tag_table();
    if let Some(t) = table.lookup(TAG_BOLD) {
        st.bold = probe.has_tag(&t);
    }
    if let Some(t) = table.lookup(TAG_ITALIC) {
        st.italic = probe.has_tag(&t);
    }
    if let Some(t) = table.lookup(TAG_UNDERLINE) {
        st.underline = probe.has_tag(&t);
    }
    if let Some(t) = table.lookup(TAG_STRIKE) {
        st.strikethrough = probe.has_tag(&t);
    }
    st
}

fn active_style_at_selection(
    buf: &gtk4::TextBuffer,
    pending_style: RichTextStyle,
) -> RichTextStyle {
    if let Some((start, end)) = buf.selection_bounds() {
        RichTextStyle {
            bold: range_has_tag(buf, TAG_BOLD, &start, &end),
            italic: range_has_tag(buf, TAG_ITALIC, &start, &end),
            underline: range_has_tag(buf, TAG_UNDERLINE, &start, &end),
            strikethrough: range_has_tag(buf, TAG_STRIKE, &start, &end),
            foreground_argb: None,
            background_argb: None,
        }
    } else {
        pending_style
    }
}

fn apply_or_remove_flag(
    buf: &gtk4::TextBuffer,
    tag_name: &str,
    enabled: bool,
    start: &gtk4::TextIter,
    end: &gtk4::TextIter,
) {
    if enabled {
        buf.apply_tag_by_name(tag_name, start, end);
    } else {
        buf.remove_tag_by_name(tag_name, start, end);
    }
}

fn make_toolbar_icon_button(icon: CrossPasteIcon, tooltip: &str) -> gtk4::Button {
    let btn = gtk4::Button::new();
    btn.add_css_class("cp-bubble-tool-btn");
    btn.set_focusable(false);
    btn.set_tooltip_text(Some(tooltip));
    btn.set_child(Some(&icon_image(icon, 18)));
    btn
}

fn set_active_class(btn: &gtk4::Button, active: bool) {
    if active {
        btn.add_css_class("active");
    } else {
        btn.remove_css_class("active");
    }
}

fn argb_to_gdk_rgba(argb: i32) -> gdk::RGBA {
    let u = argb as u32;
    let a = ((u >> 24) & 0xFF) as f32 / 255.0;
    let r = ((u >> 16) & 0xFF) as f32 / 255.0;
    let g = ((u >> 8) & 0xFF) as f32 / 255.0;
    let b = (u & 0xFF) as f32 / 255.0;
    gdk::RGBA::new(r, g, b, a)
}

// ============================================================================
// Subclassed GtkTextView routing `text.undo` / `text.redo` to EditHistory
// ============================================================================

mod editor_text_view_imp {
    use super::*;

    #[derive(Default)]
    pub(super) struct EditorTextView {
        pub(super) on_undo: RefCell<Option<Rc<dyn Fn()>>>,
        pub(super) on_redo: RefCell<Option<Rc<dyn Fn()>>>,
        pub(super) can_undo: Cell<bool>,
        pub(super) can_redo: Cell<bool>,
        pub(super) buffer_sync_ids: RefCell<Vec<glib::SignalHandlerId>>,
        pub(super) view_sync_ids: RefCell<Vec<glib::SignalHandlerId>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for EditorTextView {
        const NAME: &'static str = "CrossPasteBubbleTextView";
        type Type = super::EditorTextView;
        type ParentType = gtk4::TextView;

        fn class_init(klass: &mut Self::Class) {
            klass.install_action("text.undo", None, |tv, _, _| {
                let cb = tv.imp().on_undo.borrow().clone();
                if let Some(f) = cb {
                    f();
                }
            });
            klass.install_action("text.redo", None, |tv, _, _| {
                let cb = tv.imp().on_redo.borrow().clone();
                if let Some(f) = cb {
                    f();
                }
            });
        }
    }

    impl ObjectImpl for EditorTextView {}
    impl WidgetImpl for EditorTextView {}
    impl TextViewImpl for EditorTextView {}
}

glib::wrapper! {
    struct EditorTextView(ObjectSubclass<editor_text_view_imp::EditorTextView>)
        @extends gtk4::TextView, gtk4::Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget, gtk4::Scrollable;
}

impl EditorTextView {
    fn new() -> Self {
        glib::Object::new()
    }

    fn set_on_undo(&self, cb: Rc<dyn Fn()>) {
        *self.imp().on_undo.borrow_mut() = Some(cb);
    }

    fn set_on_redo(&self, cb: Rc<dyn Fn()>) {
        *self.imp().on_redo.borrow_mut() = Some(cb);
    }

    fn set_undo_redo_enabled(&self, can_undo: bool, can_redo: bool) {
        self.imp().can_undo.set(can_undo);
        self.imp().can_redo.set(can_redo);
        self.sync_undo_redo_actions();
    }

    fn sync_undo_redo_actions(&self) {
        self.action_set_enabled("text.undo", self.imp().can_undo.get());
        self.action_set_enabled("text.redo", self.imp().can_redo.get());
    }

    /// Re-asserts our `EditHistory`-backed `text.undo` / `text.redo` enabled state after
    /// `GtkTextView`'s built-in handlers run, since GTK disables both actions whenever
    /// `TextBuffer::enable_undo` is `false`.
    fn attach_undo_action_sync(&self, buf: &gtk4::TextBuffer) {
        let mut buf_ids = self.imp().buffer_sync_ids.borrow_mut();
        for signal in [
            "insert-text",
            "delete-range",
            "changed",
            "mark-set",
            "notify::can-undo",
            "notify::can-redo",
            "notify::has-selection",
        ] {
            let tv_weak = self.downgrade();
            buf_ids.push(buf.connect_local(signal, true, move |_| {
                if let Some(tv) = tv_weak.upgrade() {
                    tv.sync_undo_redo_actions();
                }
                None
            }));
        }

        let mut view_ids = self.imp().view_sync_ids.borrow_mut();
        for signal in ["notify::editable", "notify::buffer", "map"] {
            let tv_weak = self.downgrade();
            view_ids.push(self.connect_local(signal, true, move |_| {
                if let Some(tv) = tv_weak.upgrade() {
                    tv.sync_undo_redo_actions();
                }
                None
            }));
        }
    }

    fn clear_undo_callbacks(&self, buf: Option<&gtk4::TextBuffer>) {
        self.imp().on_undo.borrow_mut().take();
        self.imp().on_redo.borrow_mut().take();
        if let Some(b) = buf {
            for id in self.imp().buffer_sync_ids.borrow_mut().drain(..) {
                b.disconnect(id);
            }
        } else {
            self.imp().buffer_sync_ids.borrow_mut().clear();
        }
        for id in self.imp().view_sync_ids.borrow_mut().drain(..) {
            self.disconnect(id);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use crosspaste_ui_core::{RichTextParagraph, RichTextRun, theme_palette};

    use super::*;

    fn test_callbacks() -> BubbleEditorCallbacks {
        BubbleEditorCallbacks {
            on_save_text: Rc::new(|_, _, _, _| {}),
            on_save_rich_text: Rc::new(|_, _, _, _| {}),
            on_closed: Rc::new(|_| {}),
            on_focus_lost_to_external: Rc::new(|_| {}),
            translate: Rc::new(|key| key.to_owned()),
        }
    }

    /// Invoked from the single GTK4 Xvfb test thread in `ui::search::tests::xvfb_gtk4_menus_css_and_submenus`.
    pub(crate) fn assert_xvfb_bubble_editor_initial_focus() {
        let app = gtk4::Application::builder()
            .application_id("com.crosspaste.linux.test.bubble.focus")
            .flags(gtk4::gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gtk4::gio::Cancellable::NONE)
            .expect("register test gtk4::Application");
        let parent = gtk4::ApplicationWindow::builder().application(&app).build();
        let anchor = BubbleEditorAnchor {
            search_bounds: WindowBounds {
                x: 0,
                y: 748,
                width: 1920,
                height: 332,
            },
            scale_factor: 1,
            item_center_x: Some(960),
            usable_top: Some(0),
        };

        let text_session = PasteEditSession {
            paste_id: 1,
            kind: PasteKind::Text,
            original_content_hash: "hash-text".into(),
            text: Some("hello world".into()),
            rich_document: None,
            html_background_argb: None,
        };
        let text_bubble = BubbleEditorWindow::open(
            &parent,
            1,
            text_session,
            theme_palette(false),
            DisplayServer::X11,
            anchor,
            test_callbacks(),
        );
        let text_tv = text_bubble
            .text_view
            .upgrade()
            .expect("plain-text EditorTextView should stay alive");
        assert_eq!(
            GtkWindowExt::focus(&text_bubble.window).as_ref(),
            Some(text_tv.upcast_ref::<gtk4::Widget>()),
            "plain-text BubbleEditorWindow should focus EditorTextView on open"
        );
        text_bubble.close();

        let html_session = PasteEditSession {
            paste_id: 2,
            kind: PasteKind::Html,
            original_content_hash: "hash-html".into(),
            text: Some("hello rich".into()),
            rich_document: Some(RichTextDocument {
                paragraphs: vec![RichTextParagraph {
                    runs: vec![RichTextRun {
                        text: "hello rich".into(),
                        style: RichTextStyle::default(),
                    }],
                }],
            }),
            html_background_argb: None,
        };
        let html_bubble = BubbleEditorWindow::open(
            &parent,
            2,
            html_session,
            theme_palette(true),
            DisplayServer::X11,
            anchor,
            test_callbacks(),
        );
        let html_tv = html_bubble
            .text_view
            .upgrade()
            .expect("HTML EditorTextView should stay alive");
        assert_eq!(
            GtkWindowExt::focus(&html_bubble.window).as_ref(),
            Some(html_tv.upcast_ref::<gtk4::Widget>()),
            "HTML BubbleEditorWindow should focus EditorTextView on open"
        );
        html_bubble.close();
        parent.close();
    }
}
