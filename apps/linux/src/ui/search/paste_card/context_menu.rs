//! Cascading paste-card context menu (`DesktopPasteMenuService.kt` 1:1).

use super::*;

/// Hover grace period before closing an open cascading submenu when the pointer leaves
/// the trigger row or submenu surface, allowing diagonal cursor movement into the submenu.
const SUBMENU_CLOSE_DELAY_MS: u64 = 160;
const SUBMENU_MAX_SCROLL_HEIGHT: i32 = 260;

/// Coordinates cascading submenus inside a context [`gtk4::Popover`] so only one child
/// submenu is open at a time, hover transitions preserve diagonal-movement grace, and every
/// child popover is cleanly torn down when the root menu closes.
pub(crate) struct ContextMenuCoordinator {
    submenus: RefCell<Vec<(gtk4::Button, gtk4::Popover)>>,
    pub(crate) active_index: Cell<Option<usize>>,
    pending_timer: RefCell<Option<glib::SourceId>>,
    #[cfg(test)]
    pub(crate) pending_target: Cell<Option<Option<usize>>>,
}

impl ContextMenuCoordinator {
    pub(crate) fn new() -> Self {
        Self {
            submenus: RefCell::new(Vec::new()),
            active_index: Cell::new(None),
            pending_timer: RefCell::new(None),
            #[cfg(test)]
            pending_target: Cell::new(None),
        }
    }

    pub(crate) fn register_submenu(
        &self,
        trigger: gtk4::Button,
        sub_popover: gtk4::Popover,
    ) -> usize {
        let mut submenus = self.submenus.borrow_mut();
        let idx = submenus.len();
        submenus.push((trigger, sub_popover));
        idx
    }

    pub(crate) fn cancel_pending_transition(&self) {
        if let Some(id) = self.pending_timer.borrow_mut().take() {
            id.remove();
        }
        #[cfg(test)]
        self.pending_target.set(None);
    }

    /// Immediately opens submenu `idx` (used for initial hover when none is open, clicks,
    /// keyboard open, and deferred timer completion).
    pub(crate) fn open_submenu(&self, idx: usize) {
        self.cancel_pending_transition();
        if self.active_index.get() == Some(idx) {
            if let Some((trigger, sub)) = self.submenus.borrow().get(idx) {
                trigger.add_css_class("cp-submenu-open");
                if !sub.is_visible() {
                    sub.popup();
                }
            }
            return;
        }
        self.close_active_submenu();
        if let Some((trigger, sub)) = self.submenus.borrow().get(idx) {
            trigger.add_css_class("cp-submenu-open");
            self.active_index.set(Some(idx));
            sub.popup();
        }
    }

    /// Immediately closes whichever submenu is currently open.
    pub(crate) fn close_active_submenu(&self) {
        self.cancel_pending_transition();
        if let Some(prev) = self.active_index.take()
            && let Some((trigger, sub)) = self.submenus.borrow().get(prev)
        {
            trigger.remove_css_class("cp-submenu-open");
            if sub.is_visible() {
                sub.popdown();
            }
        }
    }

    fn schedule_transition(self: &Rc<Self>, target: Option<usize>) {
        self.cancel_pending_transition();
        #[cfg(test)]
        self.pending_target.set(Some(target));
        let weak = Rc::downgrade(self);
        let source = glib::timeout_add_local_once(
            Duration::from_millis(SUBMENU_CLOSE_DELAY_MS),
            move || {
                if let Some(coord) = weak.upgrade() {
                    coord.pending_timer.borrow_mut().take();
                    #[cfg(test)]
                    coord.pending_target.set(None);
                    match target {
                        Some(idx) => coord.open_submenu(idx),
                        None => coord.close_active_submenu(),
                    }
                }
            },
        );
        *self.pending_timer.borrow_mut() = Some(source);
    }

    /// Pointer entered a submenu trigger row: opens immediately if no submenu is active,
    /// cancels pending dismissal if re-entering the active row, or defers switching by the
    /// hover grace window so diagonal movement into the open submenu is never disrupted.
    pub(crate) fn hover_enter_submenu(self: &Rc<Self>, idx: usize) {
        match self.active_index.get() {
            None => self.open_submenu(idx),
            Some(active) if active == idx => self.open_submenu(idx),
            Some(_) => self.schedule_transition(Some(idx)),
        }
    }

    /// Pointer left a submenu trigger row: schedules closing the active submenu after the
    /// grace period (also replacing any pending switch to `idx` so glancing across a sibling
    /// trigger never pops it open after the pointer moves away).
    pub(crate) fn hover_leave_submenu(self: &Rc<Self>, _idx: usize) {
        if self.active_index.get().is_some() {
            self.schedule_transition(None);
        }
    }

    /// Pointer entered a non-submenu sibling row in the parent menu: defers closing any open
    /// submenu by the same hover grace window so diagonal paths across adjacent items keep
    /// the submenu alive until the pointer lands inside it.
    pub(crate) fn hover_enter_non_submenu(self: &Rc<Self>) {
        if self.active_index.get().is_some() {
            self.schedule_transition(None);
        } else {
            self.cancel_pending_transition();
        }
    }

    /// Pointer entered the open submenu's own popover surface.
    pub(crate) fn hover_enter_submenu_surface(&self, idx: usize) {
        if self.active_index.get() == Some(idx) {
            self.cancel_pending_transition();
        }
    }

    /// Pointer left the open submenu's own popover surface.
    pub(crate) fn hover_leave_submenu_surface(self: &Rc<Self>, idx: usize) {
        if self.active_index.get() == Some(idx) {
            self.schedule_transition(None);
        }
    }

    /// Idempotent teardown invoked when the root popover closes.
    pub(crate) fn dispose(&self) {
        self.cancel_pending_transition();
        self.active_index.set(None);
        let submenus = std::mem::take(&mut *self.submenus.borrow_mut());
        for (trigger, sub) in submenus {
            trigger.remove_css_class("cp-submenu-open");
            if sub.is_visible() {
                sub.popdown();
            }
            sub.unparent();
        }
    }
}

fn build_context_separator() -> gtk4::Separator {
    let sep = gtk4::Separator::new(gtk4::Orientation::Horizontal);
    sep.add_css_class("cp-context-separator");
    sep
}

fn build_empty_context_row(text: &str) -> gtk4::Label {
    let empty = gtk4::Label::new(Some(&sanitize_for_gtk_label(text)));
    empty.add_css_class("cp-context-empty");
    empty.set_xalign(0.0);
    empty.set_ellipsize(pango::EllipsizeMode::End);
    empty.set_max_width_chars(24);
    empty
}

fn wrap_submenu_content(content: &gtk4::Box, item_count: usize) -> gtk4::Widget {
    if item_count <= 8 {
        return content.clone().upcast();
    }
    let scrolled = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .propagate_natural_width(true)
        .propagate_natural_height(true)
        .max_content_height(SUBMENU_MAX_SCROLL_HEIGHT)
        .child(content)
        .build();
    scrolled.add_css_class("cp-context-submenu-scroll");
    scrolled.upcast()
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn show_paste_context_menu(
    anchor: &gtk4::Box,
    x: f64,
    y: f64,
    paste_id: i64,
    kind: PasteKind,
    is_loading: bool,
    is_ref_files: bool,
    is_remote: bool,
    cloud_original_pending: bool,
    is_downloading_original: bool,
    primary_file_path: Option<&str>,
    callbacks: &CardCallbacks,
) -> gtk4::Popover {
    let is_rtl = anchor.direction() == gtk4::TextDirection::Rtl;

    let popover = gtk4::Popover::new();
    popover.add_css_class("cp-context-popover");
    popover.set_has_arrow(false);
    popover.set_autohide(true);
    popover.set_cascade_popdown(true);
    popover.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
    popover.set_parent(anchor);

    let coordinator = Rc::new(ContextMenuCoordinator::new());

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    root.set_size_request(192, -1);

    let add_action = |container: &gtk4::Box,
                      icon: CrossPasteIcon,
                      label: String,
                      destructive: bool,
                      close_submenu_on_hover: bool,
                      action: Box<dyn Fn()>| {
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
        let text = gtk4::Label::new(Some(&sanitize_for_gtk_label(&label)));
        text.set_hexpand(true);
        text.set_xalign(0.0);
        text.set_ellipsize(pango::EllipsizeMode::End);
        text.set_max_width_chars(24);
        row.append(&text);
        btn.set_child(Some(&row));

        if close_submenu_on_hover {
            let coord_weak = Rc::downgrade(&coordinator);
            let motion = gtk4::EventControllerMotion::new();
            motion.connect_enter(move |_, _, _| {
                if let Some(coord) = coord_weak.upgrade() {
                    coord.hover_enter_non_submenu();
                }
            });
            btn.add_controller(motion);
        }

        let pop_weak = popover.downgrade();
        let coord_weak = Rc::downgrade(&coordinator);
        btn.connect_clicked(move |_| {
            if let Some(coord) = coord_weak.upgrade() {
                coord.close_active_submenu();
            }
            if let Some(pop) = pop_weak.upgrade() {
                pop.popdown();
            }
            action();
        });
        container.append(&btn);
    };

    let add_submenu = |container: &gtk4::Box,
                       icon: CrossPasteIcon,
                       label: String,
                       sub_items: gtk4::Box,
                       item_count: usize| {
        let trigger = gtk4::Button::new();
        trigger.add_css_class("flat");
        trigger.add_css_class("cp-context-item");
        trigger.add_css_class("cp-context-submenu-row");

        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        row.set_hexpand(true);
        row.set_halign(gtk4::Align::Fill);
        let leading = icon_image(icon, 16);
        leading.add_css_class("cp-context-item-icon");
        row.append(&leading);
        let text = gtk4::Label::new(Some(&sanitize_for_gtk_label(&label)));
        text.set_hexpand(true);
        text.set_xalign(0.0);
        text.set_ellipsize(pango::EllipsizeMode::End);
        text.set_max_width_chars(22);
        row.append(&text);
        let chevron = icon_image(
            if is_rtl {
                CrossPasteIcon::ChevronLeft
            } else {
                CrossPasteIcon::ChevronRight
            },
            14,
        );
        chevron.add_css_class("cp-context-submenu-arrow");
        row.append(&chevron);
        trigger.set_child(Some(&row));

        let sub_popover = gtk4::Popover::new();
        sub_popover.add_css_class("cp-context-popover");
        sub_popover.add_css_class("cp-context-subpopover");
        sub_popover.set_has_arrow(false);
        // Keep `autohide = false` so pointer motion over sibling items in the parent menu
        // is never swallowed by a nested grab; the parent popover handles outside-click dismissal.
        sub_popover.set_autohide(false);
        sub_popover.set_cascade_popdown(true);
        sub_popover.set_position(if is_rtl {
            gtk4::PositionType::Left
        } else {
            gtk4::PositionType::Right
        });
        sub_popover.set_valign(gtk4::Align::Start);
        sub_popover.set_offset(if is_rtl { -2 } else { 2 }, -5);
        sub_popover.set_parent(&trigger);

        sub_items.set_size_request(172, -1);
        let wrapped = wrap_submenu_content(&sub_items, item_count);
        sub_popover.set_child(Some(&wrapped));

        let idx = coordinator.register_submenu(trigger.clone(), sub_popover.clone());

        // Hovering the trigger opens immediately if no submenu is active, or uses the shared
        // grace window when another submenu is already open so diagonal movement stays intact.
        {
            let coord_enter = Rc::downgrade(&coordinator);
            let coord_leave = Rc::downgrade(&coordinator);
            let motion = gtk4::EventControllerMotion::new();
            motion.connect_enter(move |_, _, _| {
                if let Some(coord) = coord_enter.upgrade() {
                    coord.hover_enter_submenu(idx);
                }
            });
            motion.connect_leave(move |_| {
                if let Some(coord) = coord_leave.upgrade() {
                    coord.hover_leave_submenu(idx);
                }
            });
            trigger.add_controller(motion);
        }

        // Clicking the trigger row keeps/opens the submenu immediately.
        {
            let coord_click = Rc::downgrade(&coordinator);
            trigger.connect_clicked(move |_| {
                if let Some(coord) = coord_click.upgrade() {
                    coord.open_submenu(idx);
                }
            });
        }

        // Keyboard open/close on the focused submenu trigger row.
        let open_key = if is_rtl {
            gdk::Key::Left
        } else {
            gdk::Key::Right
        };
        let close_key = if is_rtl {
            gdk::Key::Right
        } else {
            gdk::Key::Left
        };
        {
            let coord_key = Rc::downgrade(&coordinator);
            let key_ctrl = gtk4::EventControllerKey::new();
            key_ctrl.connect_key_pressed(move |_, key, _, _| {
                if key == open_key {
                    if let Some(coord) = coord_key.upgrade() {
                        coord.open_submenu(idx);
                    }
                    return glib::Propagation::Stop;
                }
                if key == close_key {
                    if let Some(coord) = coord_key.upgrade() {
                        coord.close_active_submenu();
                    }
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
            trigger.add_controller(key_ctrl);
        }

        // Capture the back-arrow key inside the submenu popover so pressing Left (or Right in
        // RTL) from a focused submenu child closes the submenu in one keystroke and restores
        // focus to its parent trigger row instead of merely moving focus back first.
        {
            let coord_key = Rc::downgrade(&coordinator);
            let trigger_weak = trigger.downgrade();
            let sub_key_ctrl = gtk4::EventControllerKey::new();
            sub_key_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);
            sub_key_ctrl.connect_key_pressed(move |_, key, _, _| {
                if key == close_key {
                    if let Some(coord) = coord_key.upgrade() {
                        coord.close_active_submenu();
                    }
                    if let Some(trig) = trigger_weak.upgrade() {
                        trig.grab_focus();
                    }
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
            sub_popover.add_controller(sub_key_ctrl);
        }

        // Pointer entering anywhere on the submenu popover (including its outer padding)
        // cancels any pending close or sibling-switch timer.
        {
            let coord_enter = Rc::downgrade(&coordinator);
            let coord_leave = Rc::downgrade(&coordinator);
            let sub_motion = gtk4::EventControllerMotion::new();
            sub_motion.connect_enter(move |_, _, _| {
                if let Some(coord) = coord_enter.upgrade() {
                    coord.hover_enter_submenu_surface(idx);
                }
            });
            sub_motion.connect_leave(move |_| {
                if let Some(coord) = coord_leave.upgrade() {
                    coord.hover_leave_submenu_surface(idx);
                }
            });
            sub_popover.add_controller(sub_motion);
        }

        container.append(&trigger);
    };

    // 1. Primary actions per Kotlin `DesktopPasteMenuService.kt`
    {
        let on_copy = callbacks.on_copy.clone();
        add_action(
            &root,
            CrossPasteIcon::ContentPaste,
            (callbacks.translate)("copy"),
            false,
            true,
            Box::new(move || on_copy(paste_id)),
        );
    }

    if is_loading {
        root.append(&build_context_separator());
        let on_delete = callbacks.on_delete.clone();
        add_action(
            &root,
            CrossPasteIcon::Delete,
            (callbacks.translate)("delete"),
            true,
            true,
            Box::new(move || on_delete(paste_id)),
        );
    } else {
        match kind {
            PasteKind::Text | PasteKind::Html | PasteKind::Unknown => {
                let on_edit = callbacks.on_edit.clone();
                add_action(
                    &root,
                    CrossPasteIcon::Edit,
                    (callbacks.translate)("edit"),
                    false,
                    true,
                    Box::new(move || on_edit(paste_id)),
                );
            }
            PasteKind::Color | PasteKind::Url | PasteKind::Rtf => {
                let on_open = callbacks.on_open.clone();
                add_action(
                    &root,
                    CrossPasteIcon::ExitToApp,
                    (callbacks.translate)("open"),
                    false,
                    true,
                    Box::new(move || on_open(paste_id)),
                );
            }
            PasteKind::Image => {
                if cloud_original_pending && !is_downloading_original {
                    let on_download = callbacks.on_download_original.clone();
                    add_action(
                        &root,
                        CrossPasteIcon::Download,
                        (callbacks.translate)("cloud_download_original_full"),
                        false,
                        true,
                        Box::new(move || on_download(paste_id)),
                    );
                }
                if !is_ref_files {
                    let on_cut = callbacks.on_cut.clone();
                    add_action(
                        &root,
                        CrossPasteIcon::Backspace,
                        (callbacks.translate)("cut"),
                        false,
                        true,
                        Box::new(move || on_cut(paste_id)),
                    );
                }
                let on_edit = callbacks.on_edit.clone();
                add_action(
                    &root,
                    CrossPasteIcon::Edit,
                    (callbacks.translate)("edit"),
                    false,
                    true,
                    Box::new(move || on_edit(paste_id)),
                );
            }
            PasteKind::File => {
                if !is_ref_files {
                    let on_cut = callbacks.on_cut.clone();
                    add_action(
                        &root,
                        CrossPasteIcon::Backspace,
                        (callbacks.translate)("cut"),
                        false,
                        true,
                        Box::new(move || on_cut(paste_id)),
                    );
                }
                let on_open = callbacks.on_open.clone();
                add_action(
                    &root,
                    CrossPasteIcon::ExitToApp,
                    (callbacks.translate)("open"),
                    false,
                    true,
                    Box::new(move || on_open(paste_id)),
                );
            }
        }

        // 1b. Contributed actions (Kotlin `DesktopPasteComponentModule`: OCR then Plugins)
        if kind == PasteKind::Image
            && crate::platform::ocr::can_extract_text_from_image_path(primary_file_path)
        {
            let on_extract = callbacks.on_extract_text.clone();
            add_action(
                &root,
                CrossPasteIcon::DocumentScanner,
                (callbacks.translate)("extract_text"),
                false,
                true,
                Box::new(move || on_extract(paste_id)),
            );
        }

        let contributed_plugins = (callbacks.get_runnable_plugins)(kind);
        for plugin in contributed_plugins {
            if plugin.actions.is_empty() {
                let on_run = callbacks.on_run_plugin.clone();
                let dir_path = plugin.directory_path.clone();
                add_action(
                    &root,
                    CrossPasteIcon::Extension,
                    plugin.display_name.clone(),
                    false,
                    true,
                    Box::new(move || on_run(dir_path.clone(), paste_id, None)),
                );
            } else {
                let actions_box = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                let action_count = plugin.actions.len();
                for action in &plugin.actions {
                    let on_run = callbacks.on_run_plugin.clone();
                    let dir_path = plugin.directory_path.clone();
                    let action_id = action.id.clone();
                    add_action(
                        &actions_box,
                        CrossPasteIcon::Extension,
                        action.label.clone(),
                        false,
                        false,
                        Box::new(move || {
                            on_run(dir_path.clone(), paste_id, Some(action_id.clone()))
                        }),
                    );
                }
                add_submenu(
                    &root,
                    CrossPasteIcon::Extension,
                    plugin.display_name,
                    actions_box,
                    action_count,
                );
            }
        }

        // 2. Tags cascading submenu
        root.append(&build_context_separator());
        let all_tags = (callbacks.get_all_tags)();
        let linked_tags = (callbacks.get_paste_tags)(paste_id);
        let tags_list = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        let tag_count = all_tags.len();
        if all_tags.is_empty() {
            tags_list.append(&build_empty_context_row(&(callbacks.translate)("no_tags")));
        } else {
            for tag in all_tags {
                let is_linked = linked_tags.contains(&tag.id);
                let btn = gtk4::Button::new();
                btn.add_css_class("flat");
                btn.add_css_class("cp-context-item");
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
                row.set_hexpand(true);
                row.set_halign(gtk4::Align::Fill);
                let dot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
                dot.add_css_class("cp-context-tag-dot");
                dot.set_size_request(10, 10);
                dot.set_halign(gtk4::Align::Center);
                dot.set_valign(gtk4::Align::Center);
                apply_inline_css(
                    &dot,
                    &format!(
                        "box.cp-context-tag-dot {{ border-radius: 999px; background-image: none; background-color: {}; }}",
                        ArgbColor::from_argb_i64(tag.color).to_css_rgba()
                    ),
                );
                row.append(&dot);
                let lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(&tag.name)));
                lbl.set_hexpand(true);
                lbl.set_xalign(0.0);
                lbl.set_ellipsize(pango::EllipsizeMode::End);
                lbl.set_max_width_chars(22);
                row.append(&lbl);
                if is_linked {
                    let check = icon_image(CrossPasteIcon::Check, 15);
                    check.add_css_class("cp-context-check-icon");
                    row.append(&check);
                }
                btn.set_child(Some(&row));
                let on_toggle = callbacks.on_toggle_paste_tag.clone();
                let pop_weak = popover.downgrade();
                let coord_weak = Rc::downgrade(&coordinator);
                let tid = tag.id;
                btn.connect_clicked(move |_| {
                    if let Some(coord) = coord_weak.upgrade() {
                        coord.close_active_submenu();
                    }
                    if let Some(pop) = pop_weak.upgrade() {
                        pop.popdown();
                    }
                    on_toggle(paste_id, tid);
                });
                tags_list.append(&btn);
            }
        }
        add_submenu(
            &root,
            CrossPasteIcon::Tag,
            (callbacks.translate)("tags"),
            tags_list,
            tag_count,
        );

        // 3. Sync to cascading submenu (hidden on remote cards because `sync_paste_to_device`
        // rejects remote pastes, matching macOS and Windows)
        if !is_remote {
            let devices = (callbacks.get_connected_devices)();
            let devices_list = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
            let device_count = devices.len();
            if devices.is_empty() {
                devices_list.append(&build_empty_context_row(&(callbacks.translate)(
                    "no_connected_devices",
                )));
            } else {
                for dev in devices {
                    let btn = gtk4::Button::new();
                    btn.add_css_class("flat");
                    btn.add_css_class("cp-context-item");
                    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
                    row.set_hexpand(true);
                    row.set_halign(gtk4::Align::Fill);
                    let leading = icon_image(CrossPasteIcon::Devices, 16);
                    leading.add_css_class("cp-context-item-icon");
                    row.append(&leading);
                    let lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(&dev.display_name)));
                    lbl.set_hexpand(true);
                    lbl.set_xalign(0.0);
                    lbl.set_ellipsize(pango::EllipsizeMode::End);
                    lbl.set_max_width_chars(24);
                    row.append(&lbl);
                    btn.set_child(Some(&row));
                    let on_sync = callbacks.on_sync_to_device.clone();
                    let pop_weak = popover.downgrade();
                    let coord_weak = Rc::downgrade(&coordinator);
                    let target_id = dev.app_instance_id;
                    btn.connect_clicked(move |_| {
                        if let Some(coord) = coord_weak.upgrade() {
                            coord.close_active_submenu();
                        }
                        if let Some(pop) = pop_weak.upgrade() {
                            pop.popdown();
                        }
                        on_sync(paste_id, target_id.clone());
                    });
                    devices_list.append(&btn);
                }
            }
            add_submenu(
                &root,
                CrossPasteIcon::Sync,
                (callbacks.translate)("sync_to"),
                devices_list,
                device_count,
            );
        }

        // 4. Divider + Delete
        root.append(&build_context_separator());
        {
            let on_delete = callbacks.on_delete.clone();
            add_action(
                &root,
                CrossPasteIcon::Delete,
                (callbacks.translate)("delete"),
                true,
                true,
                Box::new(move || on_delete(paste_id)),
            );
        }
    }

    popover.set_child(Some(&root));
    popover.connect_closed(move |p| {
        coordinator.dispose();
        p.unparent();
    });
    popover.popup();
    popover
}
