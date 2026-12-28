//! Card strip hit-testing, pointer/drag/click/wheel gestures, context menu, and selection scrolling.

use super::*;

impl HorizontalCardStrip {
    /// Finds the card in `cards_row` whose allocated bounds contain `(x, y)` and returns
    /// `(index, local_x, local_y)` relative to `handle.root`.
    ///
    /// Hit-testing at the `cards_row` container level makes clicks and drags immune to GTK4
    /// Wayland's post-DND stale implicit-grab bug where the next button press is delivered to the
    /// previously dragged child widget with out-of-bounds `(x, y)` coordinates.
    pub(super) fn hit_test_card(&self, x: f64, y: f64) -> Option<(usize, f64, f64)> {
        let handles = self.handles.borrow();
        for (idx, handle) in handles.iter().enumerate() {
            if let Some(bounds) = handle.root.compute_bounds(&self.cards_row) {
                let left = f64::from(bounds.x());
                let top = f64::from(bounds.y());
                let right = left + f64::from(bounds.width());
                let bottom = top + f64::from(bounds.height());
                if x >= left && x <= right && y >= top && y <= bottom {
                    return Some((idx, x - left, y - top));
                }
            }
        }
        None
    }

    /// Returns `true` when `(x, y)` in `cards_row` coordinates lies inside an inline title `Entry`
    /// so card drag does not hijack text selection during inline renaming.
    pub(super) fn is_text_entry_at(&self, x: f64, y: f64) -> bool {
        let Some(mut widget) = self.cards_row.pick(x, y, gtk4::PickFlags::DEFAULT) else {
            return false;
        };
        loop {
            if widget.is::<gtk4::Entry>() || widget.is::<gtk4::Text>() {
                return true;
            }
            if widget == self.cards_row {
                return false;
            }
            match widget.parent() {
                Some(parent) => widget = parent,
                None => return false,
            }
        }
    }

    /// Returns `true` when `(x, y)` in `cards_row` coordinates lies inside an inline card action
    /// button (such as the cloud original image download pill) so strip clicks/drags do not
    /// trigger double-tap paste or card drag-and-drop.
    pub(super) fn is_card_action_button_at(&self, x: f64, y: f64) -> bool {
        let Some(mut widget) = self.cards_row.pick(x, y, gtk4::PickFlags::DEFAULT) else {
            return false;
        };
        loop {
            if widget.has_css_class("cp-cloud-original-btn") {
                return true;
            }
            if widget == self.cards_row {
                return false;
            }
            match widget.parent() {
                Some(parent) => widget = parent,
                None => return false,
            }
        }
    }

    pub fn is_drag_active(&self) -> bool {
        self.active_drag_widget.borrow().is_some()
    }

    pub fn has_open_popover(&self) -> bool {
        self.open_context_popover
            .borrow()
            .as_ref()
            .and_then(glib::WeakRef::upgrade)
            .is_some_and(|p| p.is_visible())
    }

    pub fn close_context_menu(&self) {
        // Release the `RefMut` borrow BEFORE calling `popdown()`, which synchronously emits
        // `closed` and re-borrows `open_context_popover`.
        let pop = self
            .open_context_popover
            .borrow_mut()
            .take()
            .and_then(|w| w.upgrade());
        if let Some(pop) = pop {
            pop.popdown();
        }
    }

    pub(super) fn clear_dragging_visual(&self) {
        if let Some(weak) = self.active_drag_widget.borrow_mut().take()
            && let Some(widget) = weak.upgrade()
        {
            widget.remove_css_class("cp-dragging");
        }
    }

    pub(super) fn stop_xdnd_heartbeat(&self) {
        self.xdnd_heartbeat_epoch
            .set(self.xdnd_heartbeat_epoch.get().wrapping_add(1));
        if let Some(source_id) = self.xdnd_heartbeat_source.borrow_mut().take() {
            source_id.remove();
        }
    }

    fn stop_xdnd_heartbeat_for_epoch(&self, epoch: u64) {
        if self.xdnd_heartbeat_epoch.get() == epoch {
            self.stop_xdnd_heartbeat();
        }
    }

    fn start_x11_xdnd_heartbeat(self: &Rc<Self>, drag: &gdk::Drag) -> Option<u64> {
        self.stop_xdnd_heartbeat();
        if drag.display().type_().name() != "GdkX11Display" {
            return None;
        }
        // Sync GDK's X11 socket so the X server has processed `XSetSelectionOwner(XdndSelection)`
        // before `x11rb` queries the active `ipc_window`.
        drag.display().sync();
        let mut heartbeat = X11XdndHeartbeat::capture_active_drag(std::process::id())?;
        let epoch = self.xdnd_heartbeat_epoch.get().wrapping_add(1);
        self.xdnd_heartbeat_epoch.set(epoch);

        let strip_weak = Rc::downgrade(self);
        let drag_weak = drag.downgrade();
        let source_id = glib::timeout_add_local(X11_XDND_HEARTBEAT_INTERVAL, move || {
            let Some(strip) = strip_weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if strip.xdnd_heartbeat_epoch.get() != epoch {
                return glib::ControlFlow::Break;
            }
            let Some(drag) = drag_weak.upgrade() else {
                strip.xdnd_heartbeat_source.borrow_mut().take();
                return glib::ControlFlow::Break;
            };
            if !drag.actions().contains(gdk::DragAction::COPY) || !drag.selected_action().is_empty()
            {
                heartbeat.reset_stationary();
                return glib::ControlFlow::Continue;
            }
            if !heartbeat.tick() {
                strip.xdnd_heartbeat_source.borrow_mut().take();
                return glib::ControlFlow::Break;
            }
            glib::ControlFlow::Continue
        });
        *self.xdnd_heartbeat_source.borrow_mut() = Some(source_id);
        Some(epoch)
    }

    pub(super) fn open_card_context_menu_for_index(
        self: &Rc<Self>,
        idx: usize,
        local_x: f64,
        local_y: f64,
    ) {
        let Some(cbs) = self.card_callbacks.borrow().clone() else {
            return;
        };
        let (anchor, card, is_downloading_original) = {
            let handles = self.handles.borrow();
            let Some(handle) = handles.get(idx) else {
                return;
            };
            (
                handle.root.clone(),
                handle.card.clone(),
                handle.is_downloading_original(),
            )
        };
        (cbs.on_press)(card.id, false);
        self.close_context_menu();
        let popover = show_paste_context_menu(
            &anchor,
            local_x,
            local_y,
            card.id,
            card.kind,
            card.is_loading,
            card.is_ref_files,
            card.is_remote,
            card.cloud_original_pending,
            is_downloading_original,
            card.primary_file_path.as_deref(),
            &cbs,
        );
        let pop_weak = popover.downgrade();
        *self.open_context_popover.borrow_mut() = Some(pop_weak);
        let strip_closed = Rc::downgrade(self);
        popover.connect_closed(move |p| {
            if let Some(s) = strip_closed.upgrade() {
                let should_clear = s
                    .open_context_popover
                    .borrow()
                    .as_ref()
                    .and_then(glib::WeakRef::upgrade)
                    .is_none_or(|cur| cur == *p);
                if should_clear {
                    s.open_context_popover.borrow_mut().take();
                }
                (s.callbacks.on_popover_closed)();
            }
        });
    }

    pub(super) fn wire_card_strip_interactions(self: &Rc<Self>) {
        // Primary button press / double-tap, hit-tested in `cards_row` space.
        let click = gtk4::GestureClick::new();
        click.set_button(1);
        {
            let strip_weak = Rc::downgrade(self);
            click.connect_pressed(move |gesture, n_press, x, y| {
                let Some(strip) = strip_weak.upgrade() else {
                    return;
                };
                strip.stop_xdnd_heartbeat();
                strip.clear_dragging_visual();
                if strip.is_card_action_button_at(x, y) {
                    return;
                }
                let Some((idx, _, _)) = strip.hit_test_card(x, y) else {
                    strip.last_click_paste_id.set(None);
                    return;
                };
                let Some(cbs) = strip.card_callbacks.borrow().clone() else {
                    return;
                };
                let paste_id = {
                    let handles = strip.handles.borrow();
                    let Some(handle) = handles.get(idx) else {
                        return;
                    };
                    handle.paste_id
                };
                let state = gesture.current_event_state();
                let shift = state.contains(gdk::ModifierType::SHIFT_MASK);
                if n_press == 1 {
                    strip.last_click_paste_id.set(Some(paste_id));
                    (cbs.on_press)(paste_id, shift);
                } else if n_press == 2 && !shift {
                    let same_card = strip.last_click_paste_id.get() == Some(paste_id);
                    strip.last_click_paste_id.set(Some(paste_id));
                    if same_card {
                        (cbs.on_double_tap)(paste_id, false);
                    } else {
                        (cbs.on_press)(paste_id, false);
                    }
                }
            });
        }
        self.cards_row.add_controller(click.clone());

        // Secondary button (right-click) context menu, hit-tested in `cards_row` space.
        {
            let strip_weak = Rc::downgrade(self);
            let rclick = gtk4::GestureClick::new();
            rclick.set_button(3);
            rclick.connect_pressed(move |_, _, x, y| {
                let Some(strip) = strip_weak.upgrade() else {
                    return;
                };
                strip.stop_xdnd_heartbeat();
                strip.clear_dragging_visual();
                let Some((idx, local_x, local_y)) = strip.hit_test_card(x, y) else {
                    return;
                };
                strip.open_card_context_menu_for_index(idx, local_x, local_y);
            });
            self.cards_row.add_controller(rclick);
        }

        // Single strip-level Drag & Drop source, hit-tested in `cards_row` space.
        let drag_source = gtk4::DragSource::new();
        drag_source.set_actions(gdk::DragAction::COPY);
        {
            let strip_weak = Rc::downgrade(self);
            let click_weak = click.downgrade();
            drag_source.connect_prepare(move |_, x, y| {
                let strip = strip_weak.upgrade()?;
                strip.stop_xdnd_heartbeat();
                strip.clear_dragging_visual();
                strip.pending_drag.borrow_mut().take();
                if strip.is_text_entry_at(x, y) || strip.is_card_action_button_at(x, y) {
                    return None;
                }
                let (idx, local_x, local_y) = strip.hit_test_card(x, y)?;
                let cbs = strip.card_callbacks.borrow().clone()?;
                let (card, outer, inner_card) = {
                    let handles = strip.handles.borrow();
                    let handle = handles.get(idx)?;
                    if handle.card.is_loading {
                        return None;
                    }
                    (
                        handle.card.clone(),
                        handle.root.clone(),
                        handle.inner_card.clone(),
                    )
                };
                if let Some(click_ctrl) = click_weak.upgrade() {
                    click_ctrl.reset();
                }
                // Ensure the dragged card is selected even if GTK4 Wayland skipped `GestureClick`
                // on a post-DND press, without collapsing an active Shift multi-selection.
                if !outer.has_css_class("cp-selected") {
                    (cbs.on_press)(card.id, false);
                }
                let detail = (cbs.get_paste_detail)(card.id);
                let provider = build_drag_content_provider(&card, detail.as_ref())?;
                *strip.pending_drag.borrow_mut() = Some(PendingCardDrag {
                    outer: outer.downgrade(),
                    inner_card: inner_card.downgrade(),
                    local_x,
                    local_y,
                });
                Some(provider)
            });
        }
        {
            let strip_weak = Rc::downgrade(self);
            drag_source.connect_drag_begin(move |source, drag| {
                let Some(strip) = strip_weak.upgrade() else {
                    return;
                };
                strip.clear_dragging_visual();
                let heartbeat_epoch = strip.start_x11_xdnd_heartbeat(drag);
                let outer_weak = strip.pending_drag.borrow_mut().take().and_then(|pending| {
                    let outer = pending.outer.upgrade()?;
                    // Snapshot `inner_card` (without `.cp-selected` 3px border on `outer`),
                    // matching Kotlin `SidePasteItemView`, macOS `dragSnapshotView`, and Windows `_cardContainer`.
                    let preview_target: gtk4::Widget = pending
                        .inner_card
                        .upgrade()
                        .map(|w| w.upcast())
                        .unwrap_or_else(|| outer.clone().upcast());
                    let card_w = preview_target.width();
                    let card_h = preview_target.height();
                    if let Some((preview_w, preview_h)) =
                        compute_card_drag_preview_size(card_w, card_h)
                    {
                        let (grab_x, grab_y) = outer
                            .translate_coordinates(
                                &preview_target,
                                pending.local_x,
                                pending.local_y,
                            )
                            .map(|(ix, iy)| (Some(ix), Some(iy)))
                            .unwrap_or((Some(pending.local_x), Some(pending.local_y)));
                        let (hot_x, hot_y) = compute_card_drag_hotspot(
                            grab_x, grab_y, card_w, card_h, preview_w, preview_h,
                        );
                        // Capture static snapshot before dimming the source card so the ghost
                        // stays at full preview opacity rather than inheriting `.cp-dragging`.
                        let preview = build_card_drag_preview_paintable(
                            &preview_target,
                            preview_w,
                            preview_h,
                            CARD_DRAG_PREVIEW_OPACITY,
                        );
                        source.set_icon(Some(&preview), hot_x, hot_y);
                    }

                    outer.add_css_class("cp-dragging");
                    let weak = outer.downgrade();
                    *strip.active_drag_widget.borrow_mut() = Some(weak.clone());
                    Some(weak)
                });

                // Wayland / XWayland drop targets often emit `drop-performed` without ever
                // sending `dnd-finished`, in which case GTK4 never emits `GtkDragSource::drag-end`.
                // Restore `.cp-dragging` and stop any X11 XDND heartbeat on every drag termination
                // signal so the card never sticks dimmed and no timer lingers.
                let restore_outer = {
                    let strip_weak = Rc::downgrade(&strip);
                    Rc::new(move || {
                        let upgraded_outer = outer_weak.as_ref().and_then(glib::WeakRef::upgrade);
                        if let Some(w) = upgraded_outer.as_ref() {
                            w.remove_css_class("cp-dragging");
                        }
                        if let Some(s) = strip_weak.upgrade() {
                            if let Some(epoch) = heartbeat_epoch {
                                s.stop_xdnd_heartbeat_for_epoch(epoch);
                            }
                            if let Some(expected) = upgraded_outer {
                                let mut slot = s.active_drag_widget.borrow_mut();
                                if slot.as_ref().and_then(glib::WeakRef::upgrade).as_ref()
                                    == Some(&expected)
                                {
                                    *slot = None;
                                }
                            }
                        }
                    })
                };
                {
                    let restore = restore_outer.clone();
                    drag.connect_drop_performed(move |_| restore());
                }
                {
                    let restore = restore_outer.clone();
                    drag.connect_dnd_finished(move |_| restore());
                }
                {
                    let restore = restore_outer;
                    drag.connect_cancel(move |_, _| restore());
                }
            });
        }
        {
            let strip_weak = Rc::downgrade(self);
            drag_source.connect_drag_end(move |source, _, _| {
                source.set_icon(None::<&gdk::Paintable>, 0, 0);
                if let Some(strip) = strip_weak.upgrade() {
                    strip.pending_drag.borrow_mut().take();
                    strip.stop_xdnd_heartbeat();
                    strip.clear_dragging_visual();
                }
            });
        }
        {
            let strip_weak = Rc::downgrade(self);
            let motion = gtk4::EventControllerMotion::new();
            motion.connect_motion(move |ctrl, _, _| {
                if !ctrl
                    .current_event_state()
                    .contains(gdk::ModifierType::BUTTON1_MASK)
                    && let Some(strip) = strip_weak.upgrade()
                {
                    strip.stop_xdnd_heartbeat();
                    strip.clear_dragging_visual();
                }
            });
            self.cards_row.add_controller(motion);
        }
        {
            let strip_weak = Rc::downgrade(self);
            self.cards_row.connect_unmap(move |_| {
                if let Some(strip) = strip_weak.upgrade() {
                    strip.pending_drag.borrow_mut().take();
                    strip.stop_xdnd_heartbeat();
                    strip.clear_dragging_visual();
                }
            });
        }
        self.cards_row.add_controller(drag_source);
    }

    /// Updates selection borders across rendered cards and optionally scrolls the primary selected
    /// card into view (supporting both mounted and off-screen virtualized targets).
    pub fn sync_selection(&self, selected_ids: &[i64], scroll_target: Option<i64>) {
        let mounted_widget = {
            let handles = self.handles.borrow();
            for handle in handles.iter() {
                handle.set_selected(selected_ids.contains(&handle.paste_id));
            }
            scroll_target.and_then(|target_id| {
                handles
                    .iter()
                    .find(|h| h.paste_id == target_id)
                    .map(|h| h.root.clone())
            })
        };
        if let Some(widget) = mounted_widget {
            self.scroll_card_into_view(&widget);
        } else if let Some(target_id) = scroll_target
            && self.virtual_mode.get()
        {
            let logical = {
                let items = self.items.borrow();
                items
                    .iter()
                    .position(|c| c.id == target_id)
                    .map(|idx| (idx, items.len()))
            };
            if let Some((idx, total)) = logical {
                self.scroll_logical_index_into_view(idx, total);
            }
        }
    }

    /// Toggles Top-9 `#1..#9` badge visibility while `Ctrl` is held/released.
    pub fn set_top9_visible(&self, visible: bool) {
        for handle in self.handles.borrow().iter() {
            handle.set_top9_visible(visible);
        }
    }

    /// Updates live sync transfer progress bars on any visible `LOADING` cards and cloud original
    /// image download buttons without rebuilding.
    pub fn update_sync_progress(
        &self,
        progress_map: &HashMap<i64, f32>,
        downloading_original_ids: &std::collections::HashSet<i64>,
    ) {
        for handle in self.handles.borrow().iter() {
            let progress = progress_map.get(&handle.paste_id).copied();
            if handle.progress_track.is_some() {
                handle.update_sync_progress(progress);
            }
            if handle.cloud_original_control.is_some() {
                handle.update_cloud_original_state(
                    downloading_original_ids.contains(&handle.paste_id),
                    progress,
                );
            }
        }
    }

    /// Returns the horizontal center X coordinate (in logical pixels relative to the Search Window
    /// viewport) of the card matching `paste_id` when it is at least partially visible, or `None`
    /// if scrolled completely out of view or absent.
    pub fn card_center_x_in_viewport(&self, paste_id: i64) -> Option<i32> {
        let hadj = self.scrolled.hadjustment();
        let view_left = hadj.value();
        let page = hadj.page_size();
        let bounds_opt = {
            let handles = self.handles.borrow();
            handles
                .iter()
                .find(|h| h.paste_id == paste_id)
                .and_then(|h| h.root.compute_bounds(&self.strip_inner))
                .map(|b| (f64::from(b.x()), f64::from(b.x() + b.width())))
        };
        let (card_left, card_right) = if let Some(pair) = bounds_opt {
            pair
        } else if self.virtual_mode.get() {
            let items = self.items.borrow();
            let idx = items.iter().position(|c| c.id == paste_id)?;
            let metrics = self.metrics.get();
            let is_rtl = self.cards_row.direction() == gtk4::TextDirection::Rtl;
            compute_card_physical_x_bounds(
                idx,
                items.len(),
                hadj.upper(),
                page,
                f64::from(metrics.padding),
                f64::from(metrics.card_size),
                f64::from(metrics.card_stride().max(1)),
                is_rtl,
            )
        } else {
            return None;
        };
        if page > 0.0 && (card_right <= view_left || card_left >= view_left + page) {
            return None;
        }
        let center_in_view = (card_left + card_right) / 2.0 - view_left;
        Some(center_in_view.round() as i32)
    }

    pub(super) fn scroll_bounds_into_view(&self, card_left: f64, card_right: f64) {
        self.smooth_wheel.cancel();
        self.pending_scroll_anchor.borrow_mut().take();
        let hadj = self.scrolled.hadjustment();
        let view_left = hadj.value();
        let page = hadj.page_size();
        let view_right = view_left + page;
        let margin = f64::from(self.metrics.get().padding);
        if card_left < view_left + margin {
            hadj.set_value((card_left - margin).max(0.0));
        } else if card_right + margin > view_right && page > 0.0 {
            let max_val = (hadj.upper() - page).max(0.0);
            hadj.set_value((card_right + margin - page).clamp(0.0, max_val));
        }
    }

    pub(super) fn scroll_card_into_view(&self, widget: &gtk4::Box) {
        if let Some(bounds) = widget.compute_bounds(&self.strip_inner) {
            self.scroll_bounds_into_view(
                f64::from(bounds.x()),
                f64::from(bounds.x() + bounds.width()),
            );
        }
    }

    pub(super) fn scroll_logical_index_into_view(&self, logical_idx: usize, total: usize) {
        let hadj = self.scrolled.hadjustment();
        let metrics = self.metrics.get();
        let is_rtl = self.cards_row.direction() == gtk4::TextDirection::Rtl;
        let (card_left, card_right) = compute_card_physical_x_bounds(
            logical_idx,
            total,
            hadj.upper(),
            hadj.page_size(),
            f64::from(metrics.padding),
            f64::from(metrics.card_size),
            f64::from(metrics.card_stride().max(1)),
            is_rtl,
        );
        self.scroll_bounds_into_view(card_left, card_right);
    }
}
