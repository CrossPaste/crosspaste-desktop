//! Option popovers, dropdowns, checkboxes, animated segmented controls, and entry commit helpers.

use super::*;

/// An option inside a themed settings selection popover (`Language`, `Font`, `Retention Period`).
#[derive(Debug, Clone)]
pub struct PopoverMenuOption {
    pub label: String,
    pub selected: bool,
    pub font_family: Option<String>,
}

/// Attaches a themed `gtk4::Popover` option list to `anchor_container` and returns a closure
/// that opens the popover cleanly (with scroll support when `scrollable` is true).
pub fn attach_option_popover(
    anchor_container: &gtk4::Box,
    options: Vec<PopoverMenuOption>,
    scrollable: bool,
    popover_width: i32,
    on_select: Rc<dyn Fn(usize)>,
) -> Rc<dyn Fn()> {
    let popover = gtk4::Popover::new();
    popover.add_css_class("cp-setting-popover");
    popover.set_has_arrow(false);
    popover.set_autohide(true);
    popover.set_position(gtk4::PositionType::Bottom);
    popover.set_halign(gtk4::Align::End);
    popover.set_parent(anchor_container);

    let list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    list_box.set_size_request(popover_width, -1);

    for (idx, opt) in options.into_iter().enumerate() {
        let item_btn = gtk4::Button::new();
        item_btn.add_css_class("cp-popover-option");
        if opt.selected {
            item_btn.add_css_class("cp-active");
        }
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        row.set_valign(gtk4::Align::Center);

        let lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(&opt.label)));
        lbl.set_xalign(0.0);
        lbl.set_hexpand(true);
        lbl.set_ellipsize(pango::EllipsizeMode::End);
        if let Some(ref fam) = opt.font_family {
            let escaped = fam.replace('\\', "\\\\").replace('"', "\\\"");
            apply_inline_css(&lbl, &format!("label {{ font-family: \"{escaped}\"; }}"));
        }
        row.append(&lbl);

        if opt.selected {
            let check = icon_image(CrossPasteIcon::Check, 14);
            check.add_css_class("cp-popover-check");
            row.append(&check);
        }

        item_btn.set_child(Some(&row));
        let pop_weak = popover.downgrade();
        let cb = on_select.clone();
        item_btn.connect_clicked(move |_| {
            if let Some(p) = pop_weak.upgrade() {
                p.popdown();
            }
            cb(idx);
        });
        list_box.append(&item_btn);
    }

    if scrollable {
        let scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .max_content_height(260)
            .propagate_natural_height(true)
            .build();
        scroll.set_child(Some(&list_box));
        popover.set_child(Some(&scroll));
    } else {
        popover.set_child(Some(&list_box));
    }

    let pop_cleanup = popover.downgrade();
    anchor_container.connect_destroy(move |_| {
        if let Some(p) = pop_cleanup.upgrade() {
            p.unparent();
        }
    });

    let pop_open = popover.downgrade();
    Rc::new(move || {
        if let Some(p) = pop_open.upgrade() {
            p.popup();
        }
    })
}

/// Builds a clickable navigation-style row that opens a themed `gtk4::Popover` menu anchored
/// to the trailing side (used for `Language` and `Font` settings rows).
#[allow(clippy::too_many_arguments)]
pub fn setting_popover_nav_row(
    icon: Option<(CrossPasteIcon, IconColorPair)>,
    title: &str,
    subtitle: Option<&str>,
    trailing_value: Option<&str>,
    options: Vec<PopoverMenuOption>,
    scrollable: bool,
    popover_width: i32,
    on_select: Rc<dyn Fn(usize)>,
) -> gtk4::Widget {
    // Keep the popover parented to the outer `wrapper` (sibling of the row `Button`, never a
    // descendant) so pointer clicks inside the popover never interact with the enclosing Button.
    let wrapper = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    wrapper.set_hexpand(true);

    let trailing_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    trailing_box.set_valign(gtk4::Align::Center);
    if let Some(val) = trailing_value {
        let val_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(val)));
        val_lbl.add_css_class("cp-row-trailing-value");
        val_lbl.set_ellipsize(pango::EllipsizeMode::End);
        val_lbl.set_max_width_chars(18);
        val_lbl.set_single_line_mode(true);
        trailing_box.append(&val_lbl);
    }
    let chev = icon_image(CrossPasteIcon::ChevronRight, 20);
    chev.add_css_class("cp-muted");
    trailing_box.append(&chev);

    let open_popover =
        attach_option_popover(&wrapper, options, scrollable, popover_width, on_select);

    let row = setting_list_item_with_options(
        icon,
        title,
        subtitle,
        Some(trailing_box.upcast()),
        false,
        SettingRowOptions::default(),
        Some(Box::new(move || open_popover())),
    );
    wrapper.append(&row);
    wrapper.upcast()
}

/// Builds a compact tonal dropdown trigger button with a themed `gtk4::Popover` menu
/// (matches Kotlin `FilledDropdown` and macOS `StorageDropdownRow`).
pub fn setting_dropdown_button(
    options: &[String],
    selected_index: usize,
    on_select: Rc<dyn Fn(usize)>,
) -> gtk4::Box {
    let host = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    host.set_valign(gtk4::Align::Center);

    let current_text = options
        .get(selected_index)
        .map(String::as_str)
        .unwrap_or("");
    let trigger = gtk4::Button::new();
    trigger.add_css_class("cp-dropdown-trigger");

    let inner = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    inner.set_valign(gtk4::Align::Center);
    let lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(current_text)));
    lbl.set_single_line_mode(true);
    inner.append(&lbl);
    inner.append(&icon_image(CrossPasteIcon::ExpandMore, 16));
    trigger.set_child(Some(&inner));

    let menu_opts: Vec<PopoverMenuOption> = options
        .iter()
        .enumerate()
        .map(|(i, label)| PopoverMenuOption {
            label: label.clone(),
            selected: i == selected_index,
            font_family: None,
        })
        .collect();

    let open_popover = attach_option_popover(&host, menu_opts, false, 150, on_select);
    trigger.connect_clicked(move |_| open_popover());

    host.append(&trigger);
    host
}

/// Builds a compact checkbox row matching Kotlin `SettingCheckboxView.kt` & macOS
/// `NetworkInterfaceCheckboxRow`: leading `16×16` checkbox + interface name + optional
/// `Virtual` badge + trailing monospace `IP/CIDR`.
pub fn compact_checkbox_row(
    name: &str,
    is_virtual: bool,
    virtual_label: &str,
    cidr_text: &str,
    checked: bool,
    on_toggle: Box<dyn Fn(bool)>,
) -> gtk4::Widget {
    let btn = gtk4::Button::new();
    btn.add_css_class("cp-setting-row");
    btn.add_css_class("cp-setting-row-small");
    btn.set_hexpand(true);

    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    row.set_hexpand(true);
    row.set_valign(gtk4::Align::Center);

    let checkbox = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    checkbox.add_css_class("cp-compact-checkbox");
    checkbox.set_hexpand(false);
    checkbox.set_vexpand(false);
    if checked {
        checkbox.add_css_class("cp-checked");
        let check_ic = icon_image(CrossPasteIcon::Check, 12);
        check_ic.set_halign(gtk4::Align::Center);
        check_ic.set_valign(gtk4::Align::Center);
        check_ic.set_hexpand(true);
        check_ic.set_vexpand(true);
        checkbox.append(&check_ic);
    }
    checkbox.set_size_request(16, 16);
    checkbox.set_halign(gtk4::Align::Start);
    checkbox.set_valign(gtk4::Align::Center);
    row.append(&checkbox);

    let name_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(name)));
    name_lbl.add_css_class("cp-row-title");
    name_lbl.set_xalign(0.0);
    name_lbl.set_single_line_mode(true);
    name_lbl.set_ellipsize(pango::EllipsizeMode::End);
    row.append(&name_lbl);

    if is_virtual {
        let badge = gtk4::Label::new(Some(&sanitize_for_gtk_label(virtual_label)));
        badge.add_css_class("cp-virtual-badge");
        badge.set_valign(gtk4::Align::Center);
        row.append(&badge);
    }

    let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    row.append(&spacer);

    let cidr_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(cidr_text)));
    cidr_lbl.add_css_class("cp-row-trailing-mono");
    cidr_lbl.set_single_line_mode(true);
    row.append(&cidr_lbl);

    btn.set_child(Some(&row));
    let next_state = !checked;
    btn.connect_clicked(move |_| on_toggle(next_state));
    btn.upcast()
}

/// Builds a `28×28` circular `errorContainer` remove button matching Kotlin `SourceControlContentView`
/// & macOS `SourceRemovalButton`.
pub fn circle_remove_button(tooltip: &str, on_click: Box<dyn Fn()>) -> gtk4::Button {
    let btn = gtk4::Button::new();
    btn.add_css_class("cp-remove-circle-btn");
    btn.set_size_request(28, 28);
    btn.set_valign(gtk4::Align::Center);
    btn.set_tooltip_text(Some(tooltip));
    btn.set_child(Some(&icon_image(CrossPasteIcon::Remove, 16)));
    btn.connect_clicked(move |_| on_click());
    btn
}

/// Spring state for [`animated_segmented_control`] (no widget strong refs — cycle-free).
#[derive(Debug)]
struct AnimatedSegmentedState {
    selected_index: usize,
    initialized: bool,
    cur_x: f64,
    cur_w: f64,
    target_x: f64,
    target_w: f64,
    vel_x: f64,
    vel_w: f64,
    tick_active: bool,
    last_tick: Option<Instant>,
}

impl AnimatedSegmentedState {
    const fn new(selected_index: usize) -> Self {
        Self {
            selected_index,
            initialized: false,
            cur_x: 0.0,
            cur_w: 0.0,
            target_x: 0.0,
            target_w: 0.0,
            vel_x: 0.0,
            vel_w: 0.0,
            tick_active: false,
            last_tick: None,
        }
    }

    /// Advances the damped harmonic spring (matching Kotlin `dampingRatio = 0.8f` and
    /// macOS `response = 0.32, dampingFraction = 0.8`). Returns `true` if still animating.
    fn step(&mut self, dt_sec: f64) -> bool {
        const OMEGA: f64 = std::f64::consts::TAU / 0.32;
        const ZETA: f64 = 0.8;
        const SUBSTEPS: usize = 4;

        let dt = dt_sec.clamp(0.0, 0.05);
        let sub_dt = dt / (SUBSTEPS as f64);
        for _ in 0..SUBSTEPS {
            let ax =
                -OMEGA * OMEGA * (self.cur_x - self.target_x) - 2.0 * ZETA * OMEGA * self.vel_x;
            self.vel_x += ax * sub_dt;
            self.cur_x += self.vel_x * sub_dt;

            let aw =
                -OMEGA * OMEGA * (self.cur_w - self.target_w) - 2.0 * ZETA * OMEGA * self.vel_w;
            self.vel_w += aw * sub_dt;
            self.cur_w += self.vel_w * sub_dt;
        }

        let settled = (self.cur_x - self.target_x).abs() < 0.25
            && self.vel_x.abs() < 1.0
            && (self.cur_w - self.target_w).abs() < 0.25
            && self.vel_w.abs() < 1.0;
        if settled {
            self.cur_x = self.target_x;
            self.cur_w = self.target_w;
            self.vel_x = 0.0;
            self.vel_w = 0.0;
            false
        } else {
            true
        }
    }
}

fn trace_rounded_rect(cr: &gtk4::cairo::Context, x: f64, y: f64, w: f64, h: f64, radius: f64) {
    let r = radius.min(w * 0.5).min(h * 0.5).max(0.0);
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -std::f64::consts::FRAC_PI_2, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, std::f64::consts::FRAC_PI_2);
    cr.arc(
        x + r,
        y + h - r,
        r,
        std::f64::consts::FRAC_PI_2,
        std::f64::consts::PI,
    );
    cr.arc(
        x + r,
        y + r,
        r,
        std::f64::consts::PI,
        1.5 * std::f64::consts::PI,
    );
    cr.close_path();
}

/// Weak handle to a mounted [`animated_segmented_control`] for cycle-free programmatic updates
/// (e.g. syncing Storage Statistics `All`/`Tagged` filter state in place).
#[derive(Clone)]
pub struct AnimatedSegmentedHandle {
    state: Rc<RefCell<AnimatedSegmentedState>>,
    items_row: glib::WeakRef<gtk4::Box>,
    thumb_canvas: glib::WeakRef<gtk4::DrawingArea>,
    buttons: Vec<glib::WeakRef<gtk4::Button>>,
}

impl AnimatedSegmentedHandle {
    /// Selects `index` in place, smoothly animating the sliding thumb when `animate` is `true`
    /// and desktop animations are enabled. Returns `false` if any underlying widget was dropped.
    pub fn set_selected(&self, index: usize, animate: bool) -> bool {
        let (Some(row), Some(canvas)) = (self.items_row.upgrade(), self.thumb_canvas.upgrade())
        else {
            return false;
        };
        let mut live_buttons = Vec::with_capacity(self.buttons.len());
        for weak_btn in &self.buttons {
            let Some(btn) = weak_btn.upgrade() else {
                return false;
            };
            live_buttons.push(btn);
        }
        let Some(target_btn) = live_buttons.get(index) else {
            return false;
        };

        for (i, btn) in live_buttons.iter().enumerate() {
            if i == index {
                btn.add_css_class("cp-active");
            } else {
                btn.remove_css_class("cp-active");
            }
        }

        let target_bounds = target_btn.compute_bounds(&row);
        let animations_enabled =
            animate && gtk4::Settings::default().is_none_or(|s| s.is_gtk_enable_animations());

        let should_start_tick = {
            let mut st = self.state.borrow_mut();
            let changed = st.selected_index != index;
            st.selected_index = index;
            if let Some(bounds) = target_bounds
                && bounds.width() > 0.0
            {
                let tx = f64::from(bounds.x());
                let tw = f64::from(bounds.width());
                if !st.initialized || !animations_enabled || (!changed && !st.tick_active) {
                    st.cur_x = tx;
                    st.cur_w = tw;
                    st.target_x = tx;
                    st.target_w = tw;
                    st.vel_x = 0.0;
                    st.vel_w = 0.0;
                    st.initialized = true;
                    false
                } else {
                    st.target_x = tx;
                    st.target_w = tw;
                    if !st.tick_active {
                        st.last_tick = Some(Instant::now());
                        st.tick_active = true;
                        true
                    } else {
                        false
                    }
                }
            } else {
                st.initialized = false;
                false
            }
        };

        canvas.queue_draw();

        if should_start_tick {
            let tick_state = Rc::clone(&self.state);
            canvas.add_tick_callback(move |widget, _| {
                let now = Instant::now();
                let keep_going = {
                    let mut st = tick_state.borrow_mut();
                    let dt = st
                        .last_tick
                        .map_or(1.0 / 60.0, |prev| now.duration_since(prev).as_secs_f64());
                    st.last_tick = Some(now);
                    let active = st.step(dt);
                    if !active {
                        st.tick_active = false;
                        st.last_tick = None;
                    }
                    active
                };
                widget.queue_draw();
                if keep_going {
                    glib::ControlFlow::Continue
                } else {
                    glib::ControlFlow::Break
                }
            });
        }

        true
    }
}

/// Builds a Kotlin/macOS/Windows-parity `AnimatedSegmentedControl` with a spring-animated
/// sliding thumb (`surface`, `8 px` radius) moving smoothly behind clickable segment buttons.
pub fn animated_segmented_control(
    labels: &[String],
    selected_index: usize,
    palette: ThemePalette,
    on_select: Rc<dyn Fn(usize)>,
) -> gtk4::Box {
    animated_segmented_control_with_handle(labels, selected_index, palette, on_select).0
}

/// Same as [`animated_segmented_control`], also returning a cycle-free [`AnimatedSegmentedHandle`]
/// for in-place programmatic selection updates.
pub fn animated_segmented_control_with_handle(
    labels: &[String],
    selected_index: usize,
    palette: ThemePalette,
    on_select: Rc<dyn Fn(usize)>,
) -> (gtk4::Box, AnimatedSegmentedHandle) {
    let clamped_selected = if labels.is_empty() {
        0
    } else {
        selected_index.min(labels.len() - 1)
    };
    let state = Rc::new(RefCell::new(AnimatedSegmentedState::new(clamped_selected)));

    let track = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    track.add_css_class("cp-animated-segmented");
    track.set_halign(gtk4::Align::Start);
    track.set_valign(gtk4::Align::Center);
    track.set_hexpand(false);

    let overlay = gtk4::Overlay::new();
    overlay.set_hexpand(false);
    overlay.set_vexpand(false);

    let thumb_canvas = gtk4::DrawingArea::new();
    thumb_canvas.add_css_class("cp-animated-segmented-thumb");
    thumb_canvas.set_hexpand(true);
    thumb_canvas.set_vexpand(true);
    thumb_canvas.set_halign(gtk4::Align::Fill);
    thumb_canvas.set_valign(gtk4::Align::Fill);
    thumb_canvas.set_can_target(false);

    let items_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    items_row.set_hexpand(false);
    items_row.set_valign(gtk4::Align::Center);

    let mut buttons: Vec<gtk4::Button> = Vec::with_capacity(labels.len());
    for (idx, label) in labels.iter().enumerate() {
        let clean = sanitize_for_gtk_label(label);

        // Reserve bold width with an invisible sibling so toggling active weight never jitters layout.
        let label_overlay = gtk4::Overlay::new();
        let reserve = gtk4::Label::new(Some(&clean));
        reserve.add_css_class("cp-animated-segmented-reserve");
        reserve.set_can_target(false);
        reserve.set_single_line_mode(true);
        reserve.update_state(&[gtk4::accessible::State::Hidden(true)]);
        label_overlay.set_child(Some(&reserve));

        let visible_lbl = gtk4::Label::new(Some(&clean));
        visible_lbl.add_css_class("cp-animated-segmented-label");
        visible_lbl.set_single_line_mode(true);
        visible_lbl.set_halign(gtk4::Align::Center);
        visible_lbl.set_valign(gtk4::Align::Center);
        label_overlay.add_overlay(&visible_lbl);

        let btn = gtk4::Button::new();
        btn.add_css_class("cp-animated-segmented-item");
        btn.update_property(&[gtk4::accessible::Property::Label(&clean)]);
        if idx == clamped_selected {
            btn.add_css_class("cp-active");
        }
        btn.set_child(Some(&label_overlay));
        items_row.append(&btn);
        buttons.push(btn);
    }

    let weak_buttons: Vec<glib::WeakRef<gtk4::Button>> =
        buttons.iter().map(ObjectExt::downgrade).collect();

    let handle = AnimatedSegmentedHandle {
        state: Rc::clone(&state),
        items_row: items_row.downgrade(),
        thumb_canvas: thumb_canvas.downgrade(),
        buttons: weak_buttons.clone(),
    };

    // Draw the sliding thumb behind the segment labels.
    {
        let st_ref = Rc::clone(&state);
        let row_weak = items_row.downgrade();
        let btns_weak = weak_buttons;
        let surface = ArgbColor::from_u32(palette.scheme.surface);
        let on_surface = ArgbColor::from_u32(palette.scheme.on_surface);
        let is_dark = palette.is_dark;

        thumb_canvas.set_draw_func(move |_, cr, width, height| {
            if width <= 0 || height <= 0 {
                return;
            }
            let (x, w) = {
                let mut st = st_ref.borrow_mut();
                if !st.initialized
                    && let Some(row) = row_weak.upgrade()
                    && let Some(btn) = btns_weak
                        .get(st.selected_index)
                        .and_then(glib::WeakRef::upgrade)
                    && let Some(bounds) = btn.compute_bounds(&row)
                    && bounds.width() > 0.0
                {
                    st.cur_x = f64::from(bounds.x());
                    st.cur_w = f64::from(bounds.width());
                    st.target_x = st.cur_x;
                    st.target_w = st.cur_w;
                    st.initialized = true;
                }
                if !st.initialized || st.cur_w <= 0.0 {
                    return;
                }
                (st.cur_x, st.cur_w)
            };

            let thumb_h = (f64::from(height) - 1.0).max(1.0);
            let radius = 8.0;

            // Subtle downward elevation shadow
            trace_rounded_rect(cr, x, 1.0, w, thumb_h, radius);
            cr.set_source_rgba(0.0, 0.0, 0.0, if is_dark { 0.24 } else { 0.07 });
            let _ = cr.fill();

            // Elevated surface thumb fill
            trace_rounded_rect(cr, x, 0.0, w, thumb_h, radius);
            cr.set_source_rgba(
                f64::from(surface.r) / 255.0,
                f64::from(surface.g) / 255.0,
                f64::from(surface.b) / 255.0,
                f64::from(surface.a) / 255.0,
            );
            let _ = cr.fill();

            // Subtle hairline border (matching Windows AnimatedSegmentedControl)
            if w > 1.0 && thumb_h > 1.0 {
                trace_rounded_rect(
                    cr,
                    x + 0.5,
                    0.5,
                    w - 1.0,
                    thumb_h - 1.0,
                    (radius - 0.5).max(0.0),
                );
                cr.set_line_width(1.0);
                cr.set_source_rgba(
                    f64::from(on_surface.r) / 255.0,
                    f64::from(on_surface.g) / 255.0,
                    f64::from(on_surface.b) / 255.0,
                    if is_dark { 0.10 } else { 0.06 },
                );
                let _ = cr.stroke();
            }
        });
    }

    // Wire segment clicks via weak handle (zero strong reference cycles).
    for (idx, btn) in buttons.iter().enumerate() {
        let h = handle.clone();
        let cb = Rc::clone(&on_select);
        btn.connect_clicked(move |_| {
            if h.state.borrow().selected_index == idx {
                return;
            }
            h.set_selected(idx, true);
            cb(idx);
        });
    }

    overlay.set_child(Some(&thumb_canvas));
    overlay.add_overlay(&items_row);
    overlay.set_measure_overlay(&items_row, true);
    track.append(&overlay);
    (track, handle)
}

/// Builds a horizontal segmented pill control matching Kotlin `SegmentedControlSettingsRow`.
pub fn segmented_control(
    labels: &[String],
    selected_index: usize,
    on_select: std::rc::Rc<dyn Fn(usize)>,
) -> gtk4::Box {
    let container = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
    container.add_css_class("cp-segmented");
    container.set_valign(gtk4::Align::Center);

    for (idx, label) in labels.iter().enumerate() {
        let btn = gtk4::Button::with_label(&sanitize_for_gtk_label(label));
        btn.add_css_class("cp-segmented-item");
        if idx == selected_index {
            btn.add_css_class("cp-active");
        }
        let cb = on_select.clone();
        btn.connect_clicked(move |_| cb(idx));
        container.append(&btn);
    }
    container
}

/// Commits an editable text `Entry` both on `Enter` (`activate`) and when focus leaves,
/// skipping duplicate commits when the text has not changed since the last committed value.
pub fn wire_entry_commit_on_activate_and_blur(
    entry: &gtk4::Entry,
    initial_text: &str,
    on_commit: Box<dyn Fn(String)>,
) {
    let last_committed = Rc::new(std::cell::RefCell::new(initial_text.trim().to_owned()));
    let on_commit = Rc::new(on_commit);

    let commit_if_changed = {
        let last = last_committed.clone();
        let cb = on_commit.clone();
        Rc::new(move |entry: &gtk4::Entry, force: bool| {
            let text = entry.text().trim().to_owned();
            if !force && *last.borrow() == text {
                return;
            }
            *last.borrow_mut() = text.clone();
            cb(text);
        })
    };

    {
        let commit = commit_if_changed.clone();
        entry.connect_activate(move |e| commit(e, true));
    }
    {
        let commit = commit_if_changed;
        let entry_weak = entry.downgrade();
        let focus = gtk4::EventControllerFocus::new();
        focus.connect_leave(move |_| {
            if let Some(e) = entry_weak.upgrade() {
                commit(&e, false);
            }
        });
        entry.add_controller(focus);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn animated_segmented_spring_interpolates_and_settles_smoothly() {
        let mut st = AnimatedSegmentedState::new(0);
        st.initialized = true;
        st.cur_x = 0.0;
        st.cur_w = 56.0;
        st.target_x = 56.0;
        st.target_w = 68.0;

        // First frame moves partway toward the target rather than snapping immediately.
        assert!(st.step(1.0 / 60.0));
        assert!(st.cur_x > 0.0 && st.cur_x < 56.0);
        assert!(st.cur_w > 56.0 && st.cur_w < 68.0);

        // Spring settles cleanly within ~0.6s of simulated 60fps frames.
        let mut settled = false;
        for _ in 0..45 {
            if !st.step(1.0 / 60.0) {
                settled = true;
                break;
            }
        }
        assert!(settled, "spring must settle within 0.75s");
        assert_eq!(st.cur_x, 56.0);
        assert_eq!(st.cur_w, 68.0);
        assert_eq!(st.vel_x, 0.0);
        assert_eq!(st.vel_w, 0.0);
    }
}
