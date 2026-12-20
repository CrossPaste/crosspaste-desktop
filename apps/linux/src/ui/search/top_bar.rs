//! 1:1 GTK4 port of Kotlin `SideSearchInputView.kt`, `QuickPasteView.kt`,
//! `SearchTrailingIcon.kt`, and `SearchTagsView.kt`.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::time::Duration;

use crosspaste_ui_core::{PasteKind, PasteTagViewModel, ThemePalette};
use gtk4::gdk;
use gtk4::glib;
use gtk4::prelude::*;

use crate::card_helpers::{TAG_DRAG_LONG_PRESS_TIMEOUT_MS, TagDragReorderState, TagDragSlot};
use crate::color::ArgbColor;
use crate::icons::CrossPasteIcon;
use crate::layout_metrics::{
    DEFAULT_TAG_COLORS, TOP_BAR_HEIGHT, TYPE_FILTER_CHOICES, TagChipPalette,
    default_tag_color_for_next_sort_order, paste_kind_i18n_key,
};
use crate::search_keys::FocusZone;
use crate::ui::icons::icon_image;
use crate::ui::search::horizontal_scrollbar::{
    HorizontalWheelScrollTranslator, SmoothHorizontalWheelAnimator, WheelScrollAction,
    classify_scroll_event_detail,
};

/// Callbacks dispatched from the top bar to the Search Window controller.
#[derive(Clone)]
pub struct TopBarCallbacks {
    pub on_quick_paste: Rc<dyn Fn()>,
    pub on_tutorial_click: Rc<dyn Fn()>,
    pub on_search_changed: Rc<dyn Fn(String)>,
    pub on_search_committed: Rc<dyn Fn(String)>,
    pub on_search_activate: Rc<dyn Fn()>,
    pub on_select_type: Rc<dyn Fn(Option<PasteKind>)>,
    pub on_toggle_tag: Rc<dyn Fn(i64)>,
    pub on_create_tag: Rc<dyn Fn(String, i64)>,
    pub on_rename_tag: Rc<dyn Fn(i64, String)>,
    pub on_update_tag_color: Rc<dyn Fn(i64, i64)>,
    pub on_delete_tag: Rc<dyn Fn(i64)>,
    pub on_reorder_tags: Rc<dyn Fn(Vec<i64>)>,
    pub on_cancel_cut: Rc<dyn Fn()>,
    pub on_open_settings: Rc<dyn Fn()>,
    pub on_focus_zone_changed: Rc<dyn Fn(FocusZone)>,
    pub on_popover_closed: Rc<dyn Fn()>,
    pub translate: Rc<dyn Fn(&str) -> String>,
}

/// Identifies which inline tag editor instance is currently active so draft text/selection is
/// restored only when rebuilding the same editor (e.g. during theme or tag-list refreshes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InlineEditTarget {
    Rename(i64),
    Create,
}

struct ActiveInlineEditor {
    target: InlineEditTarget,
    chip: glib::WeakRef<gtk4::Box>,
    text: glib::WeakRef<gtk4::Text>,
}
struct SavedInlineEdit {
    target: InlineEditTarget,
    text: String,
    cursor_pos: i32,
    selection: Option<(i32, i32)>,
}

/// Top bar widget and interactive state (`height = 64`).
pub struct SearchTopBar {
    pub root: gtk4::Box,
    pub search_entry: gtk4::Entry,
    search_box: gtk4::Box,
    paste_to_box: gtk4::Box,
    paste_to_label: gtk4::Label,
    enter_keycap: gtk4::Button,
    double_click_keycap: gtk4::Button,
    tutorial_button: gtk4::Button,
    tutorial_label: gtk4::Label,
    type_filter_button: gtk4::Button,
    type_filter_icon: gtk4::Image,
    type_popover: gtk4::Popover,
    type_rows_box: gtk4::Box,
    type_row_buttons: RefCell<Vec<gtk4::Button>>,
    tags_box: gtk4::Box,
    tags_scrolled: gtk4::ScrolledWindow,
    cancel_cut_button: gtk4::Button,
    cancel_cut_label: gtk4::Label,
    settings_button: gtk4::Button,
    callbacks: TopBarCallbacks,

    // Interactive state
    search_debounce_source: RefCell<Option<glib::SourceId>>,
    is_composing: Cell<bool>,
    pending_search_commit: Cell<bool>,
    suppress_search_signal: Cell<bool>,
    active_kind: Cell<Option<PasteKind>>,
    type_menu_highlight: Cell<Option<usize>>,
    tags: RefCell<Vec<PasteTagViewModel>>,
    active_tag_id: Cell<Option<i64>>,
    highlighted_tag_index: Cell<usize>,
    editing_tag_id: Cell<Option<i64>>,
    draft_new_tag_color: Cell<Option<i64>>,
    active_inline_edit_finished: RefCell<Option<Rc<Cell<bool>>>>,
    active_inline_editor: RefCell<Option<ActiveInlineEditor>>,
    tag_chip_widgets: RefCell<HashMap<i64, gtk4::Box>>,
    drag_state: RefCell<TagDragReorderState>,
    open_tag_popover: RefCell<Option<glib::WeakRef<gtk4::Popover>>>,
    focused_zone: Cell<FocusZone>,
    palette: Cell<ThemePalette>,
}

impl SearchTopBar {
    pub fn new(palette: ThemePalette, callbacks: TopBarCallbacks) -> Rc<Self> {
        let root = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        root.add_css_class("cp-top-bar");
        root.set_height_request(TOP_BAR_HEIGHT);
        root.set_valign(gtk4::Align::Center);
        root.set_hexpand(true);

        // ============================================================
        // 1. Left flexible region (weight 1, padding-start = 32)
        // ============================================================
        let left_region = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        left_region.set_hexpand(true);
        left_region.set_halign(gtk4::Align::Fill);
        left_region.set_valign(gtk4::Align::Center);
        left_region.set_margin_start(32);

        let paste_to_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        paste_to_box.set_valign(gtk4::Align::Center);
        let paste_to_label = gtk4::Label::new(None);
        paste_to_label.add_css_class("cp-tips-label");
        paste_to_label.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        paste_to_label.set_max_width_chars(24);
        paste_to_box.append(&paste_to_label);

        let enter_keycap = gtk4::Button::with_label("↵");
        enter_keycap.add_css_class("cp-quick-keycap");
        enter_keycap.set_focusable(false);

        let slash = gtk4::Label::new(Some("/"));
        slash.add_css_class("cp-quick-slash");

        let double_click_keycap = gtk4::Button::with_label(&(callbacks.translate)("double_click"));
        double_click_keycap.add_css_class("cp-quick-keycap");
        double_click_keycap.set_focusable(false);

        paste_to_box.append(&enter_keycap);
        paste_to_box.append(&slash);
        paste_to_box.append(&double_click_keycap);
        left_region.append(&paste_to_box);

        let left_spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        left_spacer.set_hexpand(true);
        left_region.append(&left_spacer);

        let tutorial_button = gtk4::Button::new();
        tutorial_button.add_css_class("cp-tutorial-btn");
        tutorial_button.set_focusable(false);
        tutorial_button.set_margin_end(18);
        tutorial_button.set_visible(false);
        let tut_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        tut_box.append(&icon_image(CrossPasteIcon::School, 14));
        let tutorial_label = gtk4::Label::new(Some(&(callbacks.translate)("getting_started")));
        tut_box.append(&tutorial_label);
        tutorial_button.set_child(Some(&tut_box));
        left_region.append(&tutorial_button);

        // ============================================================
        // 2. Center search field (width 600..800, vertical padding 12, radius 8)
        // ============================================================
        let search_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        search_box.add_css_class("cp-search-box");
        search_box.set_size_request(600, 40);
        // Prevent `search_entry.set_hexpand(true)` from propagating up and stretching
        // the center search box across the full screen width.
        search_box.set_hexpand(false);
        search_box.set_valign(gtk4::Align::Center);
        search_box.set_margin_top(12);
        search_box.set_margin_bottom(12);

        let search_icon = icon_image(CrossPasteIcon::Search, 20);
        search_icon.add_css_class("cp-search-icon");
        search_box.append(&search_icon);

        let search_entry = gtk4::Entry::new();
        search_entry.add_css_class("cp-search-entry");
        search_entry.set_hexpand(true);
        search_entry.set_placeholder_text(Some(&(callbacks.translate)("search_clipboard")));
        search_box.append(&search_entry);

        // Trailing Type Filter button + non-focusable Popover
        let type_filter_icon = icon_image(CrossPasteIcon::Category, 20);
        let type_filter_button = gtk4::Button::new();
        type_filter_button.add_css_class("cp-icon-trigger");
        type_filter_button.set_child(Some(&type_filter_icon));
        type_filter_button.set_valign(gtk4::Align::Center);
        type_filter_button.set_margin_start(4);
        type_filter_button.set_margin_end(6);
        type_filter_button.set_focusable(false);

        let type_rows_box = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        type_rows_box.set_size_request(144, -1);
        let type_popover = gtk4::Popover::new();
        type_popover.add_css_class("cp-type-popover");
        type_popover.set_has_arrow(false);
        type_popover.set_autohide(true);
        type_popover.set_position(gtk4::PositionType::Bottom);
        type_popover.set_offset(0, 6);
        type_popover.set_child(Some(&type_rows_box));
        type_popover.set_parent(&type_filter_button);

        search_box.append(&type_filter_button);

        // ============================================================
        // 3. Right flexible region (weight 1, padding-end = 32)
        // ============================================================
        let right_region = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        right_region.set_hexpand(true);
        right_region.set_halign(gtk4::Align::Fill);
        right_region.set_valign(gtk4::Align::Center);
        right_region.set_margin_start(14);
        right_region.set_margin_end(32);

        let tags_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        tags_box.set_valign(gtk4::Align::Center);
        tags_box.set_margin_start(4);
        tags_box.set_margin_end(4);
        tags_box.set_margin_top(4);
        tags_box.set_margin_bottom(4);

        // Use natural horizontal scroll policy so tag chips and the inline tag editor always receive
        // their natural width (up to their max_width_chars caps) inside the scrollable tag bar
        // instead of collapsing to their ellipsized minimum widths when the bar overflows.
        let tags_viewport = gtk4::Viewport::new(gtk4::Adjustment::NONE, gtk4::Adjustment::NONE);
        tags_viewport.set_hscroll_policy(gtk4::ScrollablePolicy::Natural);
        tags_viewport.set_vscroll_policy(gtk4::ScrollablePolicy::Minimum);
        tags_viewport.set_child(Some(&tags_box));

        let tags_scrolled = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::External)
            .vscrollbar_policy(gtk4::PolicyType::Never)
            .hexpand(true)
            .vexpand(false)
            .child(&tags_viewport)
            .build();
        tags_scrolled.set_min_content_height(40);
        right_region.append(&tags_scrolled);

        // Optional Cancel Cut pill (20px height, radius 4)
        let cancel_cut_button = gtk4::Button::new();
        cancel_cut_button.add_css_class("cp-cancel-cut-pill");
        cancel_cut_button.set_valign(gtk4::Align::Center);
        cancel_cut_button.set_focusable(false);
        cancel_cut_button.set_margin_start(14);
        cancel_cut_button.set_margin_end(14);
        cancel_cut_button.set_visible(false);
        let cut_content = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        cut_content.set_valign(gtk4::Align::Center);
        cut_content.append(&icon_image(CrossPasteIcon::Undo, 14));
        let cancel_cut_label = gtk4::Label::new(Some(&(callbacks.translate)("cancel_cut")));
        cut_content.append(&cancel_cut_label);
        cancel_cut_button.set_child(Some(&cut_content));
        right_region.append(&cancel_cut_button);

        // Settings button
        let settings_button = gtk4::Button::new();
        settings_button.add_css_class("cp-icon-trigger");
        settings_button.set_valign(gtk4::Align::Center);
        settings_button.set_child(Some(&icon_image(CrossPasteIcon::Settings, 20)));
        settings_button.set_tooltip_text(Some(&(callbacks.translate)("settings")));
        settings_button.set_margin_start(14);
        settings_button.set_focusable(false);
        right_region.append(&settings_button);

        root.append(&left_region);
        root.append(&search_box);
        root.append(&right_region);

        let bar = Rc::new(Self {
            root,
            search_entry: search_entry.clone(),
            search_box,
            paste_to_box,
            paste_to_label,
            enter_keycap: enter_keycap.clone(),
            double_click_keycap: double_click_keycap.clone(),
            tutorial_button: tutorial_button.clone(),
            tutorial_label,
            type_filter_button: type_filter_button.clone(),
            type_filter_icon,
            type_popover: type_popover.clone(),
            type_rows_box,
            type_row_buttons: RefCell::new(Vec::new()),
            tags_box,
            tags_scrolled,
            cancel_cut_button: cancel_cut_button.clone(),
            cancel_cut_label,
            settings_button: settings_button.clone(),
            callbacks,
            search_debounce_source: RefCell::new(None),
            is_composing: Cell::new(false),
            pending_search_commit: Cell::new(false),
            suppress_search_signal: Cell::new(false),
            active_kind: Cell::new(None),
            type_menu_highlight: Cell::new(None),
            tags: RefCell::new(Vec::new()),
            active_tag_id: Cell::new(None),
            highlighted_tag_index: Cell::new(0),
            editing_tag_id: Cell::new(None),
            draft_new_tag_color: Cell::new(None),
            active_inline_edit_finished: RefCell::new(None),
            active_inline_editor: RefCell::new(None),
            tag_chip_widgets: RefCell::new(HashMap::new()),
            drag_state: RefCell::new(TagDragReorderState::new(Vec::new())),
            open_tag_popover: RefCell::new(None),
            focused_zone: Cell::new(FocusZone::SearchInput),
            palette: Cell::new(palette),
        });

        bar.wire_signals();
        bar.rebuild_type_menu();
        bar.rebuild_tags();
        bar
    }

    fn wire_signals(self: &Rc<Self>) {
        // QuickPasteView keycaps
        {
            let cb = self.callbacks.on_quick_paste.clone();
            self.enter_keycap.connect_clicked(move |_| cb());
        }
        {
            let cb = self.callbacks.on_quick_paste.clone();
            self.double_click_keycap.connect_clicked(move |_| cb());
        }
        {
            let cb = self.callbacks.on_tutorial_click.clone();
            self.tutorial_button.connect_clicked(move |_| cb());
        }

        // Search entry immediate changed + 150 ms debounced commit + IME preedit tracking.
        {
            let bar = self.clone();
            self.search_entry.connect_changed(move |entry| {
                if bar.suppress_search_signal.get() {
                    return;
                }
                let text = entry.text().to_string();
                (bar.callbacks.on_search_changed)(text.clone());
                if bar.is_composing.get() {
                    // Defer live search submission while an IME composition is active.
                    bar.pending_search_commit.set(true);
                    if let Some(id) = bar.search_debounce_source.borrow_mut().take() {
                        id.remove();
                    }
                    return;
                }
                bar.schedule_debounced_search_commit(text);
            });
        }
        {
            let bar = self.clone();
            self.search_entry.connect_activate(move |_| {
                if !bar.is_composing.get() {
                    (bar.callbacks.on_search_activate)();
                }
            });
        }
        {
            let bar = self.clone();
            if let Some(delegate) = self.search_entry.delegate() {
                delegate.connect_local("preedit-changed", false, move |values| {
                    let preedit = values
                        .get(1)
                        .and_then(|v| v.get::<&str>().ok())
                        .unwrap_or("");
                    let composing = !preedit.is_empty();
                    let was_composing = bar.is_composing.replace(composing);
                    if was_composing && !composing && bar.pending_search_commit.replace(false) {
                        let text = bar.search_entry.text().to_string();
                        bar.schedule_debounced_search_commit(text);
                    }
                    None
                });
            }
        }
        {
            let bar = self.clone();
            let focus_ctrl = gtk4::EventControllerFocus::new();
            focus_ctrl.connect_enter(move |_| {
                bar.search_box.add_css_class("cp-focused");
                (bar.callbacks.on_focus_zone_changed)(FocusZone::SearchInput);
            });
            let bar_leave = self.clone();
            focus_ctrl.connect_leave(move |_| {
                bar_leave.search_box.remove_css_class("cp-focused");
                bar_leave.reset_composing();
            });
            self.search_entry.add_controller(focus_ctrl);
        }

        // Type filter button & popover dismiss
        {
            let bar = self.clone();
            self.type_filter_button.connect_clicked(move |_| {
                (bar.callbacks.on_focus_zone_changed)(FocusZone::TypeFilter);
                bar.open_type_menu();
            });
        }
        {
            let bar = self.clone();
            self.type_popover.connect_closed(move |_| {
                bar.type_menu_highlight.set(None);
                (bar.callbacks.on_popover_closed)();
            });
        }

        // Cancel Cut pill & Settings button
        {
            let cb = self.callbacks.on_cancel_cut.clone();
            self.cancel_cut_button.connect_clicked(move |_| cb());
        }
        {
            let cb = self.callbacks.on_open_settings.clone();
            self.settings_button.connect_clicked(move |_| cb());
        }

        // Translate vertical wheel/touchpad gestures over the tags strip into horizontal scroll
        // using the shared axis-locked translator (avoiding 36x Wayland touchpad blasts).
        {
            let scrolled = self.tags_scrolled.clone();
            let animator = SmoothHorizontalWheelAnimator::new(&scrolled);
            let translator = Rc::new(RefCell::new(HorizontalWheelScrollTranslator::new(36.0)));
            let scroll_ctrl = gtk4::EventControllerScroll::new(
                gtk4::EventControllerScrollFlags::VERTICAL
                    | gtk4::EventControllerScrollFlags::HORIZONTAL,
            );
            {
                let tr = translator.clone();
                scroll_ctrl.connect_scroll_begin(move |_| tr.borrow_mut().reset());
            }
            {
                let tr = translator.clone();
                scroll_ctrl.connect_scroll_end(move |_| tr.borrow_mut().reset());
            }
            {
                let tr = translator;
                let anim = animator;
                scroll_ctrl.connect_scroll(move |ctrl, dx, dy| {
                    let class = classify_scroll_event_detail(ctrl, dx, dy);
                    let action = tr
                        .borrow_mut()
                        .translate(class, dx, dy, glib::monotonic_time());
                    match action {
                        WheelScrollAction::PassThrough => glib::Propagation::Proceed,
                        WheelScrollAction::ApplyImmediate(delta) => {
                            anim.cancel();
                            let hadj = scrolled.hadjustment();
                            let max_val = (hadj.upper() - hadj.page_size()).max(0.0);
                            let next = (hadj.value() + delta).clamp(0.0, max_val);
                            hadj.set_value(next);
                            glib::Propagation::Stop
                        }
                        WheelScrollAction::SmoothDelta(delta) => {
                            anim.add_delta(delta);
                            glib::Propagation::Stop
                        }
                    }
                });
            }
            self.tags_scrolled.add_controller(scroll_ctrl);
        }

        // Keep the active inline tag editor visible whenever layout growth updates the horizontal
        // scroll range (`changed` fires on `upper`/`page_size` updates, not on manual scrolling).
        {
            let bar_weak = Rc::downgrade(self);
            self.tags_scrolled.hadjustment().connect_changed(move |_| {
                if let Some(bar) = bar_weak.upgrade()
                    && bar.is_tag_inline_editing()
                {
                    bar.scroll_active_inline_chip_into_view_deferred();
                }
            });
        }

        // Single persistent 200 ms press-and-hold drag reorder gesture on `tags_box` so reordering
        // chips in-place never destroys the active gesture before `drag_end` commits to SQLite.
        self.wire_tag_drag_reorder();
    }

    fn wire_tag_drag_reorder(self: &Rc<Self>) {
        let drag = gtk4::GestureDrag::new();
        drag.set_button(1);
        let timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
        let last_offset_x = Rc::new(Cell::new(0.0f64));
        let active_drag = Rc::new(Cell::new(false));
        let candidate_tag_id = Rc::new(Cell::new(None::<i64>));

        {
            let bar = self.clone();
            let timer_b = timer.clone();
            let last_b = last_offset_x.clone();
            let active_b = active_drag.clone();
            let cand_b = candidate_tag_id.clone();
            drag.connect_drag_begin(move |_, start_x, _| {
                last_b.set(0.0);
                active_b.set(false);
                if let Some(old) = timer_b.borrow_mut().take() {
                    old.remove();
                }
                if bar.is_tag_inline_editing() {
                    cand_b.set(None);
                    return;
                }
                let hit_id = bar
                    .measure_tag_slots()
                    .into_iter()
                    .find(|slot| start_x >= slot.min_x && start_x <= slot.max_x())
                    .map(|slot| slot.tag_id);
                cand_b.set(hit_id);
                let Some(tag_id) = hit_id else {
                    return;
                };
                let bar_t = bar.clone();
                let active_t = active_b.clone();
                let timer_t = timer_b.clone();
                let last_t = last_b.clone();
                let src = glib::timeout_add_local_once(
                    Duration::from_millis(u64::from(TAG_DRAG_LONG_PRESS_TIMEOUT_MS)),
                    move || {
                        timer_t.borrow_mut().take();
                        active_t.set(true);
                        bar_t
                            .drag_state
                            .borrow_mut()
                            .start_drag(tag_id, last_t.get());
                        if let Some(chip) = bar_t.tag_chip_widgets.borrow().get(&tag_id) {
                            chip.add_css_class("cp-dragging");
                        }
                    },
                );
                *timer_b.borrow_mut() = Some(src);
            });
        }
        {
            let bar = self.clone();
            let last_u = last_offset_x.clone();
            let active_u = active_drag.clone();
            drag.connect_drag_update(move |_, offset_x, _| {
                let delta = offset_x - last_u.get();
                last_u.set(offset_x);
                if !active_u.get() {
                    return;
                }
                let slots = bar.measure_tag_slots();
                if bar.drag_state.borrow_mut().handle_drag_move(delta, &slots) {
                    // Reorder existing GTK children in place without destroying the gesture host.
                    bar.reorder_tag_widgets_in_place();
                }
            });
        }
        {
            let bar = self.clone();
            let timer_e = timer.clone();
            let active_e = active_drag.clone();
            let cand_e = candidate_tag_id;
            drag.connect_drag_end(move |_, _, _| {
                if let Some(old) = timer_e.borrow_mut().take() {
                    old.remove();
                }
                let dragged_id = cand_e.take();
                if active_e.replace(false) {
                    if let Some(id) = dragged_id
                        && let Some(chip) = bar.tag_chip_widgets.borrow().get(&id)
                    {
                        chip.remove_css_class("cp-dragging");
                    }
                    let persisted: Vec<i64> = bar.tags.borrow().iter().map(|t| t.id).collect();
                    let changed = bar.drag_state.borrow_mut().finalize_drag(&persisted);
                    if let Some(new_order) = changed {
                        (bar.callbacks.on_reorder_tags)(new_order);
                    }
                    bar.rebuild_tags();
                }
            });
        }
        self.tags_box.add_controller(drag);
    }

    fn reorder_tag_widgets_in_place(&self) {
        let display_ids = self.drag_state.borrow().display_ids().to_vec();
        let widgets = self.tag_chip_widgets.borrow();
        let mut prev: Option<&gtk4::Box> = None;
        for id in &display_ids {
            if let Some(chip) = widgets.get(id) {
                self.tags_box.reorder_child_after(chip, prev);
                prev = Some(chip);
            }
        }
    }

    pub fn is_search_caret_at_end(&self) -> bool {
        if self.is_composing.get() {
            return false;
        }
        let has_selection = self.search_entry.selection_bounds().is_some();
        if has_selection {
            return false;
        }
        let char_len = self.search_entry.text().chars().count() as i32;
        self.search_entry.position() >= char_len
    }

    pub fn is_search_empty(&self) -> bool {
        !self.is_composing.get() && self.search_entry.text().is_empty()
    }

    pub fn is_composing(&self) -> bool {
        self.is_composing.get()
    }

    pub fn is_type_menu_open(&self) -> bool {
        self.type_menu_highlight.get().is_some() && self.type_popover.is_visible()
    }

    pub fn is_tag_drag_active(&self) -> bool {
        self.drag_state.borrow().dragging_id().is_some()
    }

    pub fn has_open_popover(&self) -> bool {
        self.type_popover.is_visible()
            || self
                .open_tag_popover
                .borrow()
                .as_ref()
                .and_then(glib::WeakRef::upgrade)
                .is_some_and(|p| p.is_visible())
    }

    pub fn close_popovers(&self) {
        self.close_type_menu();
        // Release the `RefMut` borrow BEFORE calling `popdown()`, which synchronously emits
        // `closed` and re-borrows `open_tag_popover`.
        let pop = self
            .open_tag_popover
            .borrow_mut()
            .take()
            .and_then(|w| w.upgrade());
        if let Some(pop) = pop {
            pop.popdown();
        }
    }

    pub fn is_tag_inline_editing(&self) -> bool {
        self.editing_tag_id.get().is_some() || self.draft_new_tag_color.get().is_some()
    }

    pub fn set_search_text_silently(&self, text: &str) {
        if let Some(id) = self.search_debounce_source.borrow_mut().take() {
            id.remove();
        }
        self.suppress_search_signal.set(true);
        self.search_entry.set_text(text);
        self.search_entry.set_position(-1);
        self.suppress_search_signal.set(false);
    }

    #[cfg(test)]
    pub(crate) fn test_buttons(&self) -> (&gtk4::Button, &gtk4::Button, &gtk4::Button) {
        (
            &self.type_filter_button,
            &self.cancel_cut_button,
            &self.settings_button,
        )
    }

    #[cfg(test)]
    pub(crate) fn test_open_tag_context_menu(self: &Rc<Self>, tag_id: i64) -> bool {
        let anchor = self.tag_chip_widgets.borrow().get(&tag_id).cloned();
        let Some(anchor) = anchor else {
            return false;
        };
        let color = self
            .tags
            .borrow()
            .iter()
            .find(|t| t.id == tag_id)
            .map(|t| t.color)
            .unwrap_or(DEFAULT_TAG_COLORS[0]);
        self.show_tag_context_menu(&anchor, tag_id, color);
        true
    }

    #[cfg(test)]
    pub(crate) fn test_tags_box(&self) -> &gtk4::Box {
        &self.tags_box
    }

    #[cfg(test)]
    pub(crate) fn test_tags_scrolled(&self) -> &gtk4::ScrolledWindow {
        &self.tags_scrolled
    }

    pub fn update_palette(self: &Rc<Self>, palette: ThemePalette) {
        self.palette.set(palette);
        self.rebuild_type_menu();
        self.rebuild_tags();
    }

    pub fn set_prev_app_name(&self, app_name: Option<&str>) {
        if let Some(name) = app_name.filter(|s| !s.trim().is_empty()) {
            let prefix = (self.callbacks.translate)("paste_to");
            self.paste_to_label.set_text(&format!("{prefix} {name}"));
            self.paste_to_label.set_visible(true);
            self.paste_to_box.set_visible(true);
        } else {
            // Keep QuickPaste keycaps clickable even when compositor hides previous app name.
            self.paste_to_label.set_visible(false);
            self.paste_to_box.set_visible(true);
        }
    }

    pub fn set_tutorial_visible(&self, visible: bool) {
        self.tutorial_button.set_visible(visible);
    }

    pub fn set_cancel_cut_visible(&self, visible: bool) {
        self.cancel_cut_button.set_visible(visible);
    }

    pub fn refresh_translations(self: &Rc<Self>) {
        self.search_entry
            .set_placeholder_text(Some(&(self.callbacks.translate)("search_clipboard")));
        self.double_click_keycap
            .set_label(&(self.callbacks.translate)("double_click"));
        self.tutorial_label
            .set_text(&(self.callbacks.translate)("getting_started"));
        self.cancel_cut_label
            .set_text(&(self.callbacks.translate)("cancel_cut"));
        self.settings_button
            .set_tooltip_text(Some(&(self.callbacks.translate)("settings")));
        self.rebuild_type_menu();
    }

    fn schedule_debounced_search_commit(self: &Rc<Self>, text: String) {
        if let Some(id) = self.search_debounce_source.borrow_mut().take() {
            id.remove();
        }
        let bar_timer = self.clone();
        let source = glib::timeout_add_local_once(Duration::from_millis(150), move || {
            bar_timer.search_debounce_source.borrow_mut().take();
            (bar_timer.callbacks.on_search_committed)(text);
        });
        *self.search_debounce_source.borrow_mut() = Some(source);
    }

    pub fn reset_composing(&self) {
        self.is_composing.set(false);
        self.pending_search_commit.set(false);
    }

    pub fn set_active_kind(self: &Rc<Self>, kind: Option<PasteKind>) {
        self.active_kind.set(kind);
        self.type_filter_icon
            .set_icon_name(Some(kind_to_icon(kind).icon_name()));
        self.rebuild_type_menu();
    }

    pub fn set_focused_zone(self: &Rc<Self>, zone: FocusZone, tag_at_end: bool) {
        self.focused_zone.set(zone);
        self.type_filter_button.remove_css_class("cp-kb-ring");
        self.settings_button.remove_css_class("cp-kb-ring");
        if zone != FocusZone::TypeFilter && self.is_type_menu_open() {
            self.close_type_menu();
        }
        match zone {
            FocusZone::SearchInput => {
                self.search_entry.grab_focus();
                self.search_entry.set_position(-1);
            }
            FocusZone::TypeFilter => {
                self.type_filter_button.add_css_class("cp-kb-ring");
            }
            FocusZone::TagBar => {
                let len = self.tags.borrow().len();
                let target = if tag_at_end { len } else { 0 };
                self.highlighted_tag_index.set(target);
            }
            FocusZone::Settings => {
                self.settings_button.add_css_class("cp-kb-ring");
            }
            FocusZone::PasteList => {}
        }
        self.rebuild_tags();
    }

    // ---- Type filter popup keyboard controls ----

    pub fn open_type_menu(self: &Rc<Self>) {
        let current = self.active_kind.get();
        let initial_idx = TYPE_FILTER_CHOICES
            .iter()
            .position(|&c| c == current)
            .unwrap_or(0);
        self.type_menu_highlight.set(Some(initial_idx));
        self.sync_type_menu_highlight();
        self.type_popover.popup();
    }

    pub fn close_type_menu(&self) {
        self.type_menu_highlight.set(None);
        if self.type_popover.is_visible() {
            self.type_popover.popdown();
        }
    }

    pub fn move_type_highlight(&self, delta: isize) {
        let Some(current) = self.type_menu_highlight.get() else {
            return;
        };
        let len = TYPE_FILTER_CHOICES.len();
        let next = if delta < 0 {
            (current + len - (delta.unsigned_abs() % len)) % len
        } else {
            (current + delta as usize) % len
        };
        self.type_menu_highlight.set(Some(next));
        self.sync_type_menu_highlight();
    }

    pub fn confirm_type_highlight(self: &Rc<Self>) {
        if let Some(idx) = self.type_menu_highlight.get()
            && let Some(&kind) = TYPE_FILTER_CHOICES.get(idx)
        {
            self.close_type_menu();
            self.set_active_kind(kind);
            (self.callbacks.on_select_type)(kind);
        }
    }

    fn rebuild_type_menu(self: &Rc<Self>) {
        while let Some(child) = self.type_rows_box.first_child() {
            self.type_rows_box.remove(&child);
        }
        let mut buttons = Vec::with_capacity(TYPE_FILTER_CHOICES.len());
        let active_kind = self.active_kind.get();
        let palette = self.palette.get();

        for (idx, &choice) in TYPE_FILTER_CHOICES.iter().enumerate() {
            let btn = gtk4::Button::new();
            btn.add_css_class("flat");
            btn.add_css_class("cp-type-menu-row");
            btn.set_focusable(false);
            if choice == active_kind {
                btn.add_css_class("cp-active");
            }
            if self.type_menu_highlight.get() == Some(idx) {
                btn.add_css_class("cp-type-highlight");
            }

            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
            row.set_hexpand(true);
            row.set_halign(gtk4::Align::Fill);
            let icon = icon_image(kind_to_icon(choice), 18);
            let tint = match choice {
                Some(kind) => palette.type_icon_for_kind(kind).color,
                None => palette.scheme.on_surface_variant,
            };
            apply_inline_css(
                &icon,
                &format!(
                    "image {{ color: {}; }}",
                    ArgbColor::from_u32(tint).to_css_rgba()
                ),
            );
            let label = gtk4::Label::new(Some(&(self.callbacks.translate)(paste_kind_i18n_key(
                choice,
            ))));
            label.set_hexpand(true);
            label.set_xalign(0.0);
            row.append(&icon);
            row.append(&label);
            btn.set_child(Some(&row));

            // Keep keyboard/pointer highlight in sync on hover, matching macOS and Windows.
            {
                let bar_weak = Rc::downgrade(self);
                let motion = gtk4::EventControllerMotion::new();
                motion.connect_enter(move |_, _, _| {
                    if let Some(bar) = bar_weak.upgrade()
                        && bar.type_menu_highlight.get() != Some(idx)
                    {
                        bar.type_menu_highlight.set(Some(idx));
                        bar.sync_type_menu_highlight();
                    }
                });
                btn.add_controller(motion);
            }

            let bar = self.clone();
            btn.connect_clicked(move |_| {
                bar.close_type_menu();
                bar.set_active_kind(choice);
                (bar.callbacks.on_select_type)(choice);
            });

            self.type_rows_box.append(&btn);
            buttons.push(btn);
        }
        *self.type_row_buttons.borrow_mut() = buttons;
    }

    fn sync_type_menu_highlight(&self) {
        let highlighted = self.type_menu_highlight.get();
        for (idx, btn) in self.type_row_buttons.borrow().iter().enumerate() {
            if highlighted == Some(idx) {
                btn.add_css_class("cp-type-highlight");
            } else {
                btn.remove_css_class("cp-type-highlight");
            }
        }
    }

    // ---- Tag Bar management ----

    pub fn set_tags(self: &Rc<Self>, tags: Vec<PasteTagViewModel>, active_tag_id: Option<i64>) {
        let ids: Vec<i64> = tags.iter().map(|t| t.id).collect();
        self.drag_state.borrow_mut().sync_from_source(ids);
        *self.tags.borrow_mut() = tags;
        self.active_tag_id.set(active_tag_id);
        self.rebuild_tags();
    }

    pub fn cancel_tag_editing(self: &Rc<Self>) {
        // Mark any active inline edit as finished BEFORE removing the focused input so GTK's
        // resulting `focus-leave` signal does not commit cancelled text to SQLite.
        self.active_inline_editor.borrow_mut().take();
        if let Some(finished) = self.active_inline_edit_finished.borrow_mut().take() {
            finished.set(true);
        }
        if self.editing_tag_id.take().is_some() || self.draft_new_tag_color.take().is_some() {
            self.rebuild_tags();
        }
    }

    /// Moves tag highlight left/right; returns `Some(FocusZone)` if stepping past an edge.
    pub fn move_tag_highlight(self: &Rc<Self>, delta: isize) -> Option<FocusZone> {
        let total = self.tags.borrow().len() + 1; // tags + AddTagChip
        let current = self
            .highlighted_tag_index
            .get()
            .min(total.saturating_sub(1));
        if delta < 0 {
            if current == 0 {
                return Some(FocusZone::TypeFilter);
            }
            self.highlighted_tag_index.set(current - 1);
        } else {
            if current + 1 >= total {
                return Some(FocusZone::Settings);
            }
            self.highlighted_tag_index.set(current + 1);
        }
        self.rebuild_tags();
        None
    }

    pub fn activate_highlighted_tag(self: &Rc<Self>) {
        let idx = self.highlighted_tag_index.get();
        let tag_id = self.tags.borrow().get(idx).map(|t| t.id);
        if let Some(id) = tag_id {
            (self.callbacks.on_toggle_tag)(id);
        } else {
            self.start_create_tag();
        }
    }

    pub fn start_create_tag(self: &Rc<Self>) {
        let max_sort = self
            .tags
            .borrow()
            .iter()
            .map(|t| t.sort_order)
            .max()
            .unwrap_or(0);
        let color = default_tag_color_for_next_sort_order(max_sort);
        self.editing_tag_id.set(None);
        self.draft_new_tag_color.set(Some(color));
        self.rebuild_tags();
    }

    fn scroll_active_inline_chip_into_view_deferred(self: &Rc<Self>) {
        let bar_weak = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            if let Some(bar) = bar_weak.upgrade() {
                bar.scroll_active_inline_chip_into_view();
            }
        });
    }

    fn scroll_active_inline_chip_into_view(&self) {
        let (chip, text_widget) = {
            let guard = self.active_inline_editor.borrow();
            let Some(editor) = guard.as_ref() else {
                return;
            };
            match (editor.chip.upgrade(), editor.text.upgrade()) {
                (Some(c), Some(t)) => (c, t),
                _ => return,
            }
        };
        let Some(chip_bounds) = chip.compute_bounds(&self.tags_box) else {
            return;
        };
        let hadj = self.tags_scrolled.hadjustment();
        let page = hadj.page_size();
        if page <= 0.0 {
            return;
        }
        let max_val = (hadj.upper() - page).max(0.0);
        let cur = hadj.value();
        let margin_start = f64::from(self.tags_box.margin_start());
        let chip_left = margin_start + f64::from(chip_bounds.x());
        let chip_right = chip_left + f64::from(chip_bounds.width());
        let caret_x = text_widget
            .compute_bounds(&self.tags_box)
            .map(|text_bounds| {
                let pos = text_widget.position().max(0) as usize;
                let (strong, _) = text_widget.compute_cursor_extents(pos);
                let local_x = f64::from(strong.x()).clamp(0.0, f64::from(text_bounds.width()));
                margin_start + f64::from(text_bounds.x()) + local_x
            })
            .unwrap_or(chip_right);

        let desired =
            compute_inline_scroll_target(cur, page, max_val, chip_left, chip_right, caret_x, 4.0);
        if (desired - cur).abs() > 0.5 {
            hadj.set_value(desired);
        }
    }

    fn rebuild_tags(self: &Rc<Self>) {
        // Preserve in-flight draft text, cursor position, and selection when rebuilding an active
        // inline editor (e.g. during live light/dark theme switches or background tag syncs).
        let saved_edit = self
            .active_inline_editor
            .borrow_mut()
            .take()
            .and_then(|editor| {
                editor.text.upgrade().map(|text_widget| SavedInlineEdit {
                    target: editor.target,
                    text: text_widget.text().to_string(),
                    cursor_pos: text_widget.position(),
                    selection: text_widget.selection_bounds(),
                })
            });

        // Prevent tearing down a previously mounted inline editor from firing a spurious
        // `focus-leave` commit during theme or list refreshes.
        if let Some(finished) = self.active_inline_edit_finished.borrow_mut().take() {
            finished.set(true);
        }

        while let Some(child) = self.tags_box.first_child() {
            self.tags_box.remove(&child);
        }
        self.tag_chip_widgets.borrow_mut().clear();

        let tags_snapshot = self.tags.borrow().clone();
        let display_ids = self.drag_state.borrow().display_ids().to_vec();
        let ordered_tags: Vec<PasteTagViewModel> = if display_ids.len() == tags_snapshot.len() {
            display_ids
                .iter()
                .filter_map(|id| tags_snapshot.iter().find(|t| t.id == *id).cloned())
                .collect()
        } else {
            tags_snapshot
        };

        let is_tag_bar_focused = self.focused_zone.get() == FocusZone::TagBar;
        let highlight_idx = self.highlighted_tag_index.get().min(ordered_tags.len());
        let active_tag_id = self.active_tag_id.get();
        let editing_id = self.editing_tag_id.get();
        let dragging_id = self.drag_state.borrow().dragging_id();

        let restore_inline_focus = |text_widget: &gtk4::Text, saved: Option<&SavedInlineEdit>| {
            text_widget.grab_focus();
            if let Some(saved) = saved {
                if let Some((start, end)) = saved.selection {
                    if saved.cursor_pos == start {
                        text_widget.select_region(end, start);
                    } else {
                        text_widget.select_region(start, end);
                    }
                } else {
                    text_widget.set_position(saved.cursor_pos);
                }
            } else {
                text_widget.select_region(0, -1);
            }
        };

        for (idx, tag) in ordered_tags.iter().enumerate() {
            if editing_id == Some(tag.id) {
                let target = InlineEditTarget::Rename(tag.id);
                let matching_saved = saved_edit.as_ref().filter(|s| s.target == target);
                let initial = matching_saved
                    .map(|s| s.text.as_str())
                    .unwrap_or(tag.name.as_str());
                let (chip, text_widget) =
                    self.build_inline_tag_chip(initial, tag.color, Some(tag.id));
                *self.active_inline_editor.borrow_mut() = Some(ActiveInlineEditor {
                    target,
                    chip: chip.downgrade(),
                    text: text_widget.downgrade(),
                });
                self.tags_box.append(&chip);
                restore_inline_focus(&text_widget, matching_saved);
                self.scroll_active_inline_chip_into_view_deferred();
                continue;
            }

            let chip = self.build_tag_chip(
                tag,
                active_tag_id == Some(tag.id),
                is_tag_bar_focused && highlight_idx == idx,
                dragging_id == Some(tag.id),
            );
            self.tag_chip_widgets
                .borrow_mut()
                .insert(tag.id, chip.clone());
            self.tags_box.append(&chip);
        }

        if let Some(draft_color) = self.draft_new_tag_color.get() {
            let target = InlineEditTarget::Create;
            let matching_saved = saved_edit.as_ref().filter(|s| s.target == target);
            let default_name = (self.callbacks.translate)("unnamed");
            let initial = matching_saved
                .map(|s| s.text.as_str())
                .unwrap_or(default_name.as_str());
            let (chip, text_widget) = self.build_inline_tag_chip(initial, draft_color, None);
            *self.active_inline_editor.borrow_mut() = Some(ActiveInlineEditor {
                target,
                chip: chip.downgrade(),
                text: text_widget.downgrade(),
            });
            self.tags_box.append(&chip);
            restore_inline_focus(&text_widget, matching_saved);
            self.scroll_active_inline_chip_into_view_deferred();
        }

        // Trailing `+` pill AddTagChip (44x32, transparent at rest, matching Kotlin/macOS/Windows)
        let add_btn = gtk4::Button::new();
        add_btn.add_css_class("flat");
        add_btn.add_css_class("cp-tag-add-btn");
        add_btn.set_valign(gtk4::Align::Center);
        add_btn.set_focusable(false);
        add_btn.set_child(Some(&icon_image(CrossPasteIcon::Add, 16)));
        if is_tag_bar_focused && highlight_idx == ordered_tags.len() {
            add_btn.add_css_class("cp-kb-ring");
        }
        {
            let bar = self.clone();
            add_btn.connect_clicked(move |_| {
                bar.start_create_tag();
            });
        }
        self.tags_box.append(&add_btn);
    }

    fn build_inline_tag_chip(
        self: &Rc<Self>,
        initial: &str,
        tag_color: i64,
        existing_tag_id: Option<i64>,
    ) -> (gtk4::Box, gtk4::Text) {
        let theme_palette = self.palette.get();
        let chip_palette = TagChipPalette::resolve(
            tag_color,
            theme_palette.is_dark,
            theme_palette.scheme.surface,
        );
        let accent_css = chip_palette.accent.to_css_rgba();
        let content_css = chip_palette.content.to_css_rgba();
        let container_css = chip_palette.container.to_css_rgba();
        let close_icon_css = chip_palette.close_icon.to_css_rgba();
        let selection_bg_css = chip_palette.accent.with_alpha(0.30).to_css_rgba();

        let chip = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        chip.add_css_class("cp-tag-chip");
        chip.add_css_class("cp-tag-editing");
        chip.set_valign(gtk4::Align::Center);
        apply_inline_css(
            &chip,
            &format!(
                "box.cp-tag-chip.cp-tag-editing, box.cp-tag-chip.cp-tag-editing:hover {{ \
                 background-image: none; background-color: {container_css}; color: {content_css}; \
                 box-shadow: inset 0 0 0 2px {accent_css}, 0 1px 0 0 {accent_css}; }}"
            ),
        );

        // Leading 8x8 accent dot
        let dot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        dot.set_size_request(8, 8);
        dot.set_valign(gtk4::Align::Center);
        apply_inline_css(
            &dot,
            &format!(
                "box {{ border-radius: 999px; background-image: none; background-color: {accent_css}; }}"
            ),
        );
        chip.append(&dot);

        // Compact content-sized input host matching Kotlin `BasicTextField(IntrinsicSize.Min)` /
        // macOS `EditableTagChipView` / Windows `BuildInlineTagEditor`: an invisible Label drives
        // the pill width (`min-width: 24px`, capped at 18 chars) while the chromeless `gtk4::Text`
        // overlays it without imposing GTK's large default Entry width.
        let measure_label = gtk4::Label::new(Some(if initial.is_empty() { " " } else { initial }));
        measure_label.add_css_class("cp-tag-inline-measure");
        measure_label.set_halign(gtk4::Align::Start);
        measure_label.set_valign(gtk4::Align::Center);
        measure_label.set_single_line_mode(true);
        measure_label.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        measure_label.set_max_width_chars(18);
        measure_label.set_opacity(0.0);
        measure_label.set_can_target(false);
        measure_label.set_focusable(false);

        let text_widget = gtk4::Text::new();
        text_widget.add_css_class("cp-tag-inline-text");
        text_widget.set_text(initial);
        text_widget.set_width_chars(0);
        text_widget.set_max_width_chars(0);
        text_widget.set_propagate_text_width(false);
        text_widget.set_hexpand(true);
        text_widget.set_halign(gtk4::Align::Fill);
        text_widget.set_valign(gtk4::Align::Center);
        apply_inline_css(
            &text_widget,
            &format!(
                "text.cp-tag-inline-text {{ color: {content_css}; caret-color: {content_css}; }} \
                 text.cp-tag-inline-text > selection {{ background-color: {selection_bg_css}; color: {content_css}; }}"
            ),
        );
        {
            let measure_weak = measure_label.downgrade();
            let bar_weak = Rc::downgrade(self);
            text_widget.connect_changed(move |t| {
                if let Some(lbl) = measure_weak.upgrade() {
                    let current = t.text();
                    lbl.set_text(if current.is_empty() {
                        " "
                    } else {
                        current.as_str()
                    });
                }
                if let Some(bar) = bar_weak.upgrade() {
                    bar.scroll_active_inline_chip_into_view_deferred();
                }
            });
        }
        {
            let bar_weak = Rc::downgrade(self);
            text_widget.connect_notify_local(Some("cursor-position"), move |_, _| {
                if let Some(bar) = bar_weak.upgrade() {
                    bar.scroll_active_inline_chip_into_view_deferred();
                }
            });
        }

        let input_overlay = gtk4::Overlay::new();
        input_overlay.set_valign(gtk4::Align::Center);
        input_overlay.set_child(Some(&measure_label));
        input_overlay.add_overlay(&text_widget);
        chip.append(&input_overlay);

        let committed = Rc::new(Cell::new(false));
        *self.active_inline_edit_finished.borrow_mut() = Some(committed.clone());
        let commit = {
            let bar = self.clone();
            let text_weak = text_widget.downgrade();
            let committed_ref = committed.clone();
            Rc::new(move |cancel: bool| {
                if committed_ref.replace(true) {
                    return;
                }
                bar.active_inline_editor.borrow_mut().take();
                bar.active_inline_edit_finished.borrow_mut().take();
                let text = text_weak
                    .upgrade()
                    .map(|e| e.text().trim().to_owned())
                    .unwrap_or_default();
                bar.editing_tag_id.set(None);
                bar.draft_new_tag_color.set(None);
                if !cancel && !text.is_empty() {
                    if let Some(tag_id) = existing_tag_id {
                        (bar.callbacks.on_rename_tag)(tag_id, text);
                    } else {
                        (bar.callbacks.on_create_tag)(text, tag_color);
                    }
                }
                bar.rebuild_tags();
            })
        };

        // Trailing Close icon button (14px icon inside 16x16 hit target, tinted `palette.close_icon`),
        // matching Kotlin `EditableTagChip.kt`, macOS `EditableTagChipView`, and Windows `BuildInlineTagEditor`.
        let close_icon = icon_image(CrossPasteIcon::Close, 14);
        apply_inline_css(
            &close_icon,
            &format!("image {{ color: {close_icon_css}; }}"),
        );
        let close_btn = gtk4::Button::new();
        close_btn.add_css_class("flat");
        close_btn.add_css_class("cp-tag-inline-close");
        close_btn.set_valign(gtk4::Align::Center);
        close_btn.set_halign(gtk4::Align::Center);
        close_btn.set_focusable(false);
        close_btn.set_focus_on_click(false);
        close_btn.set_tooltip_text(Some("Done"));
        close_btn.set_child(Some(&close_icon));
        {
            let commit_close = commit.clone();
            close_btn.connect_clicked(move |_| commit_close(false));
        }
        chip.append(&close_btn);

        {
            let commit_enter = commit.clone();
            text_widget.connect_activate(move |_| commit_enter(false));
        }
        {
            let commit_blur = commit.clone();
            let focus = gtk4::EventControllerFocus::new();
            focus.connect_leave(move |_| commit_blur(false));
            text_widget.add_controller(focus);
        }
        {
            let commit_esc = commit;
            let key = gtk4::EventControllerKey::new();
            key.connect_key_pressed(move |_, k, _, _| {
                if k == gdk::Key::Escape {
                    commit_esc(true);
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            });
            text_widget.add_controller(key);
        }

        (chip, text_widget)
    }

    fn build_tag_chip(
        self: &Rc<Self>,
        tag: &PasteTagViewModel,
        is_active: bool,
        is_highlighted: bool,
        is_dragging: bool,
    ) -> gtk4::Box {
        let theme_palette = self.palette.get();
        let chip_palette = TagChipPalette::resolve(
            tag.color,
            theme_palette.is_dark,
            theme_palette.scheme.surface,
        );
        let accent_css = chip_palette.accent.to_css_rgba();
        let content_css = chip_palette.content.to_css_rgba();
        let container_css = chip_palette.container.to_css_rgba();
        let selected_container_css = chip_palette.selected_container.to_css_rgba();
        let rest_border_css = chip_palette.rest_border.to_css_rgba();
        let dragging_bg_css =
            ArgbColor::from_u32(theme_palette.scheme.surface_container_highest).to_css_rgba();

        let chip = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        chip.add_css_class("cp-tag-chip");
        chip.set_valign(gtk4::Align::Center);
        if is_active {
            chip.add_css_class("cp-active");
        }
        if is_highlighted {
            chip.add_css_class("cp-kb-ring");
        }
        if is_dragging {
            chip.add_css_class("cp-dragging");
        }
        apply_inline_css(
            &chip,
            &format!(
                "box.cp-tag-chip {{ \
                    background-image: none; \
                    background-color: {container_css}; \
                    color: {content_css}; \
                    box-shadow: inset 0 0 0 1px {rest_border_css}; \
                 }} \
                 box.cp-tag-chip:hover {{ \
                    background-color: {container_css}; \
                    box-shadow: inset 0 0 0 1.5px {accent_css}, 0 1px 0 0 {accent_css}; \
                 }} \
                 box.cp-tag-chip.cp-active, box.cp-tag-chip.cp-active:hover {{ \
                    background-color: {selected_container_css}; \
                    color: {content_css}; \
                    box-shadow: inset 0 0 0 2px {accent_css}, 0 1px 0 0 {accent_css}; \
                 }} \
                 box.cp-tag-chip.cp-dragging, box.cp-tag-chip.cp-dragging:hover {{ \
                    background-color: {dragging_bg_css}; \
                    color: {content_css}; \
                    box-shadow: inset 0 0 0 1px {rest_border_css}, 0 2px 4px rgba(0, 0, 0, 0.22); \
                 }}"
            ),
        );

        // Colored dot
        let dot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        dot.set_size_request(8, 8);
        dot.set_valign(gtk4::Align::Center);
        apply_inline_css(
            &dot,
            &format!(
                "box {{ border-radius: 999px; background-image: none; background-color: {accent_css}; }}"
            ),
        );
        chip.append(&dot);

        let label = gtk4::Label::new(Some(&tag.name));
        label.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        label.set_max_width_chars(16);
        apply_inline_css(&label, &format!("label {{ color: {content_css}; }}"));
        chip.append(&label);

        let tag_id = tag.id;
        let tag_color = tag.color;

        // Primary click: single-click toggles filter, double-click starts inline rename.
        {
            let bar = self.clone();
            let click = gtk4::GestureClick::new();
            click.set_button(1);
            click.connect_released(move |_, n_press, _, _| {
                if bar.drag_state.borrow().dragging_id().is_some() {
                    return;
                }
                if n_press >= 2 {
                    bar.editing_tag_id.set(Some(tag_id));
                    bar.draft_new_tag_color.set(None);
                    bar.rebuild_tags();
                } else {
                    (bar.callbacks.on_toggle_tag)(tag_id);
                }
            });
            chip.add_controller(click);
        }

        // Right-click context menu: Rename, Color swatches, Delete (uses gesture.widget() to avoid cycle).
        {
            let bar = self.clone();
            let rclick = gtk4::GestureClick::new();
            rclick.set_button(3);
            rclick.connect_pressed(move |gesture, _, _, _| {
                if let Some(anchor) = gesture.widget().and_downcast::<gtk4::Box>() {
                    bar.show_tag_context_menu(&anchor, tag_id, tag_color);
                }
            });
            chip.add_controller(rclick);
        }

        chip
    }

    fn measure_tag_slots(&self) -> Vec<TagDragSlot> {
        let ids = self.drag_state.borrow().display_ids().to_vec();
        let widgets = self.tag_chip_widgets.borrow();
        let mut slots = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(widget) = widgets.get(&id)
                && let Some(bounds) = widget.compute_bounds(&self.tags_box)
            {
                slots.push(TagDragSlot::new(
                    id,
                    f64::from(bounds.x()),
                    f64::from(bounds.width()),
                ));
            }
        }
        slots
    }

    fn show_tag_context_menu(self: &Rc<Self>, anchor: &gtk4::Box, tag_id: i64, current_color: i64) {
        // Release the `RefMut` borrow BEFORE calling `popdown()`, which synchronously emits
        // `closed` and re-borrows `open_tag_popover`.
        let prev = self
            .open_tag_popover
            .borrow_mut()
            .take()
            .and_then(|w| w.upgrade());
        if let Some(prev) = prev {
            prev.popdown();
        }
        let popover = gtk4::Popover::new();
        popover.add_css_class("cp-context-popover");
        popover.set_has_arrow(false);
        popover.set_autohide(true);
        popover.set_position(gtk4::PositionType::Bottom);
        popover.set_offset(0, 4);
        popover.set_parent(anchor);

        let is_dark = self.palette.get().is_dark;
        let dot_subtle_border = if is_dark {
            "rgba(255, 255, 255, 0.16)"
        } else {
            "rgba(0, 0, 0, 0.12)"
        };

        let menu_box = gtk4::Box::new(gtk4::Orientation::Vertical, 2);

        let build_menu_action = |icon: CrossPasteIcon, label: String, destructive: bool| {
            let btn = gtk4::Button::new();
            btn.add_css_class("flat");
            btn.add_css_class("cp-context-item");
            if destructive {
                btn.add_css_class("cp-destructive");
            }
            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
            row.set_hexpand(true);
            row.set_halign(gtk4::Align::Fill);
            let leading = icon_image(icon, 16);
            leading.add_css_class("cp-context-item-icon");
            row.append(&leading);
            let text = gtk4::Label::new(Some(&label));
            text.set_hexpand(true);
            text.set_xalign(0.0);
            row.append(&text);
            btn.set_child(Some(&row));
            btn
        };

        // 1. Rename (matching Kotlin `DesktopPasteTagMenuService.kt`, macOS, and Windows)
        let rename_btn = build_menu_action(
            CrossPasteIcon::Edit,
            (self.callbacks.translate)("rename"),
            false,
        );
        {
            let bar_weak = Rc::downgrade(self);
            let pop_weak = popover.downgrade();
            rename_btn.connect_clicked(move |_| {
                if let Some(pop) = pop_weak.upgrade() {
                    pop.popdown();
                }
                if let Some(bar) = bar_weak.upgrade() {
                    bar.editing_tag_id.set(Some(tag_id));
                    bar.draft_new_tag_color.set(None);
                    bar.rebuild_tags();
                }
            });
        }
        menu_box.append(&rename_btn);

        // 2. Color swatches row (filled inner dot inside outer selection/hover ring so GTK button
        //    theme background-image never masks the swatch color)
        let swatches = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        swatches.add_css_class("cp-tag-swatch-row");
        swatches.set_halign(gtk4::Align::Center);
        for color_val in DEFAULT_TAG_COLORS {
            let swatch_btn = gtk4::Button::new();
            swatch_btn.add_css_class("flat");
            swatch_btn.add_css_class("cp-tag-swatch-btn");
            swatch_btn.set_halign(gtk4::Align::Center);
            swatch_btn.set_valign(gtk4::Align::Center);
            if color_val == current_color {
                swatch_btn.add_css_class("cp-selected");
            }

            let dot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
            dot.add_css_class("cp-tag-swatch-dot");
            dot.set_size_request(14, 14);
            dot.set_halign(gtk4::Align::Center);
            dot.set_valign(gtk4::Align::Center);
            let css_col = ArgbColor::from_argb_i64(color_val).to_css_rgba();
            apply_inline_css(
                &dot,
                &format!(
                    "box.cp-tag-swatch-dot {{ min-width: 14px; min-height: 14px; border-radius: 999px; \
                     background-image: none; background-color: {css_col}; border: 1px solid {dot_subtle_border}; }}"
                ),
            );
            swatch_btn.set_child(Some(&dot));

            let bar_weak = Rc::downgrade(self);
            let pop_weak = popover.downgrade();
            swatch_btn.connect_clicked(move |_| {
                if let Some(pop) = pop_weak.upgrade() {
                    pop.popdown();
                }
                if let Some(bar) = bar_weak.upgrade() {
                    (bar.callbacks.on_update_tag_color)(tag_id, color_val);
                }
            });
            swatches.append(&swatch_btn);
        }
        menu_box.append(&swatches);

        // 3. Separator + Delete
        let sep = gtk4::Separator::new(gtk4::Orientation::Horizontal);
        sep.add_css_class("cp-context-separator");
        menu_box.append(&sep);

        let delete_btn = build_menu_action(
            CrossPasteIcon::Delete,
            (self.callbacks.translate)("delete"),
            true,
        );
        {
            let bar_weak = Rc::downgrade(self);
            let pop_weak = popover.downgrade();
            delete_btn.connect_clicked(move |_| {
                if let Some(pop) = pop_weak.upgrade() {
                    pop.popdown();
                }
                if let Some(bar) = bar_weak.upgrade() {
                    (bar.callbacks.on_delete_tag)(tag_id);
                }
            });
        }
        menu_box.append(&delete_btn);

        popover.set_child(Some(&menu_box));
        *self.open_tag_popover.borrow_mut() = Some(popover.downgrade());
        let bar_closed = Rc::downgrade(self);
        popover.connect_closed(move |p| {
            p.unparent();
            if let Some(bar) = bar_closed.upgrade() {
                let should_clear = bar
                    .open_tag_popover
                    .borrow()
                    .as_ref()
                    .and_then(glib::WeakRef::upgrade)
                    .is_none_or(|cur| cur == *p);
                if should_clear {
                    bar.open_tag_popover.borrow_mut().take();
                }
                (bar.callbacks.on_popover_closed)();
            }
        });
        popover.popup();
    }
}

pub fn kind_to_icon(kind: Option<PasteKind>) -> CrossPasteIcon {
    match kind {
        None => CrossPasteIcon::Category,
        Some(PasteKind::Text | PasteKind::Unknown) => CrossPasteIcon::Title,
        Some(PasteKind::Html) => CrossPasteIcon::Code,
        Some(PasteKind::Rtf) => CrossPasteIcon::Article,
        Some(PasteKind::Url) => CrossPasteIcon::Link,
        Some(PasteKind::Image) => CrossPasteIcon::Image,
        Some(PasteKind::File) => CrossPasteIcon::Folder,
        Some(PasteKind::Color) => CrossPasteIcon::Palette,
    }
}

const MAX_INLINE_CSS_CACHE: usize = 512;

thread_local! {
    static INLINE_CSS_CACHE: RefCell<(HashMap<String, gtk4::CssProvider>, VecDeque<String>)> =
        RefCell::new((HashMap::new(), VecDeque::new()));
}

fn cached_inline_css_provider(css: &str) -> gtk4::CssProvider {
    INLINE_CSS_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        if let Some(existing) = cache.0.get(css) {
            return existing.clone();
        }
        let provider = gtk4::CssProvider::new();
        provider.load_from_data(css);
        if cache.0.len() >= MAX_INLINE_CSS_CACHE
            && let Some(oldest) = cache.1.pop_front()
        {
            cache.0.remove(&oldest);
        }
        let key = css.to_owned();
        cache.1.push_back(key.clone());
        cache.0.insert(key, provider.clone());
        provider
    })
}

pub fn apply_inline_css<W: IsA<gtk4::Widget>>(widget: &W, css: &str) {
    let provider = cached_inline_css_provider(css);
    #[allow(deprecated)]
    widget
        .style_context()
        .add_provider(&provider, gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION + 1);
}

pub fn replace_inline_css<W: IsA<gtk4::Widget>>(
    widget: &W,
    prev: Option<&gtk4::CssProvider>,
    css: &str,
) -> gtk4::CssProvider {
    let provider = cached_inline_css_provider(css);
    #[allow(deprecated)]
    let ctx = widget.style_context();
    if let Some(old) = prev
        && old != &provider
    {
        #[allow(deprecated)]
        ctx.remove_provider(old);
    }
    #[allow(deprecated)]
    ctx.add_provider(&provider, gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION + 1);
    provider
}

/// Computes the horizontal scroll target for an active inline tag editor chip without oscillating.
///
/// - When the entire chip (`[chip_left - pad, chip_right + pad]`) fits inside `page`, keeps the
///   whole chip visible.
/// - When the chip is wider than `page` (narrow window or Cancel Cut pill visible), anchors the
///   scroll window strictly to a bounded region (`<= page`) around `caret_x` (including the
///   trailing close button when it fits alongside the caret) so consecutive keystrokes never
///   alternate between aligning the left and right edges.
fn compute_inline_scroll_target(
    cur: f64,
    page: f64,
    max_val: f64,
    chip_left: f64,
    chip_right: f64,
    caret_x: f64,
    pad: f64,
) -> f64 {
    if page <= 0.0 || max_val <= 0.0 {
        return 0.0;
    }
    let full_left = chip_left - pad;
    let full_right = chip_right + pad;

    let (target_left, target_right) = if full_right - full_left <= page {
        (full_left, full_right)
    } else {
        let caret_margin = 16.0_f64.min((page - 2.0).max(0.0) / 2.0);
        let clamped_caret = caret_x.clamp(chip_left, chip_right);
        let left = (clamped_caret - caret_margin).max(full_left);
        // Keep the trailing close icon in view alongside the caret whenever both fit within `page`.
        let right_with_chip_end = (clamped_caret + caret_margin).max(full_right);
        let right = if right_with_chip_end - left <= page {
            right_with_chip_end
        } else {
            (clamped_caret + caret_margin).min(full_right)
        };
        (left, right)
    };

    if target_right > cur + page {
        (target_right - page).clamp(0.0, max_val)
    } else if target_left < cur {
        target_left.clamp(0.0, max_val)
    } else {
        cur.clamp(0.0, max_val)
    }
}

#[cfg(test)]
mod tests {
    use super::compute_inline_scroll_target;

    #[test]
    fn inline_scroll_target_is_stable_when_chip_exceeds_viewport_width() {
        // Reproduce Codex's narrow-viewport scenario: 206px chip in 155px viewport.
        let page = 155.0;
        let max_val = 550.0;
        let chip_left = 428.0;
        let chip_right = 634.0;
        let caret_at_end = chip_right - 30.0; // right edge of GtkText before close button

        let after_first = compute_inline_scroll_target(
            391.0,
            page,
            max_val,
            chip_left,
            chip_right,
            caret_at_end,
            4.0,
        );
        assert_eq!(after_first, 483.0);
        // Caret stays comfortably inside [0, page].
        assert!(caret_at_end - after_first >= 0.0 && caret_at_end - after_first <= page);

        // Subsequent keystrokes at max width must NOT oscillate back to chip_left!
        let after_second = compute_inline_scroll_target(
            after_first,
            page,
            max_val,
            chip_left,
            chip_right,
            caret_at_end,
            4.0,
        );
        assert_eq!(after_second, after_first);

        // Moving caret to the start of the chip scrolls left cleanly and stays idempotent.
        let caret_at_start = chip_left + 26.0;
        let after_home = compute_inline_scroll_target(
            after_second,
            page,
            max_val,
            chip_left,
            chip_right,
            caret_at_start,
            4.0,
        );
        assert!(caret_at_start - after_home >= 0.0 && caret_at_start - after_home <= page);
        let after_home_again = compute_inline_scroll_target(
            after_home,
            page,
            max_val,
            chip_left,
            chip_right,
            caret_at_start,
            4.0,
        );
        assert_eq!(after_home_again, after_home);
    }
}
