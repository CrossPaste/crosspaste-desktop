//! Virtual card strip mounting/recycling, media patch updates, scroll anchoring,
//! viewport activity sync, and removal slide animation.

use super::*;

impl HorizontalCardStrip {
    pub(super) fn compute_strip_window(
        &self,
        total: usize,
        overscan_cards: u32,
        use_unallocated_fallback: bool,
    ) -> (VirtualStripWindow, f64, f64, bool) {
        let hadj = self.scrolled.hadjustment();
        let metrics = self.metrics.get();
        let page = hadj.page_size();
        let stride = f64::from(metrics.card_stride().max(1));
        let extra_trailing_width = if self.trailing_spinner_slot.is_visible() {
            stride
        } else {
            0.0
        };
        let is_rtl = self.cards_row.direction() == gtk4::TextDirection::Rtl;
        let (window, effective_scroll_x) = compute_strip_window_for_adjustment(
            hadj.value(),
            page,
            hadj.upper(),
            f64::from(metrics.padding),
            f64::from(metrics.card_size),
            stride,
            total,
            extra_trailing_width,
            overscan_cards,
            use_unallocated_fallback,
            is_rtl,
        );
        (window, effective_scroll_x, page, is_rtl)
    }

    pub(super) fn logical_visible_range(
        &self,
        total: usize,
        use_unallocated_fallback: bool,
    ) -> (usize, usize) {
        let (window, _, _, _) = self.compute_strip_window(
            total,
            VIRTUAL_STRIP_DEFAULT_OVERSCAN_CARDS,
            use_unallocated_fallback,
        );
        (window.visible_start as usize, window.visible_end as usize)
    }

    /// Defers a virtual window reconciliation onto the GLib main loop (used after inline title
    /// editing ends so any temporarily retained off-screen edit card is reclaimed safely).
    pub fn schedule_virtual_window_sync(self: &Rc<Self>) {
        let strip_weak = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            if let Some(strip) = strip_weak.upgrade() {
                strip.sync_virtual_window();
                strip.sync_viewport_activity();
                strip.sync_prefetch_range();
            }
        });
    }

    /// Returns the `[start, end)` card index window around the current viewport that should have
    /// media pre-decoded (viewport + 8 cards buffer on each side).
    pub fn current_prefetch_range(&self, total: usize) -> (usize, usize) {
        if total == 0 {
            return (0, 0);
        }
        let (first_visible, last_visible) = self.logical_visible_range(total, true);
        let start = first_visible.saturating_sub(8).min(total);
        let end = last_visible.saturating_add(8).min(total);
        (start, end)
    }

    /// Returns `Some(existing_len)` when `next_items` matches all currently rendered cards by
    /// value and only appends new items at the tail (pagination), allowing append-only DOM updates
    /// without rebuilding existing cards or interrupting kinetic scroll.
    pub fn can_append_prefix(&self, next_items: &[PasteCardViewModel]) -> Option<usize> {
        if self.virtual_mode.get() {
            let items = self.items.borrow();
            let cur_len = items.len();
            if cur_len == 0 || next_items.len() < cur_len {
                return None;
            }
            if items.iter().zip(next_items.iter()).all(|(a, b)| a == b) {
                return Some(cur_len);
            }
            return None;
        }
        let handles = self.handles.borrow();
        let cur_len = handles.len();
        if cur_len == 0 || next_items.len() < cur_len {
            return None;
        }
        for (handle, next_card) in handles.iter().zip(next_items.iter()) {
            if handle.card != *next_card {
                return None;
            }
        }
        Some(cur_len)
    }

    /// Appends newly paginated items in virtualized mode without rebuilding mounted widgets or
    /// interrupting active kinetic scroll. Only cards intersecting the overscanned viewport are
    /// materialized; off-screen tail items are accounted for by `trailing_spacer`.
    pub fn append_virtual_items(
        &self,
        extra_items: Vec<PasteCardViewModel>,
        card_builder: CardBuilderFn,
        card_callbacks: CardCallbacks,
    ) {
        self.virtual_mode.set(true);
        *self.card_builder.borrow_mut() = Some(card_builder);
        *self.card_callbacks.borrow_mut() = Some(card_callbacks);
        if !extra_items.is_empty() {
            self.items.borrow_mut().extend(extra_items);
        }
        self.sync_virtual_window();
        self.sync_viewport_activity();
        self.sync_trailing_spinner_state();
    }

    /// Replaces the virtualized history dataset and materializes strictly the O(visible + overscan)
    /// cards intersecting the current viewport.
    pub fn set_virtual_items(
        self: &Rc<Self>,
        next_items: Vec<PasteCardViewModel>,
        card_builder: CardBuilderFn,
        card_callbacks: CardCallbacks,
    ) {
        let suppress_anim = self.suppress_next_removal_animation.replace(false);
        let prev_ids: Vec<i64> = if self.virtual_mode.get() {
            self.items.borrow().iter().map(|c| c.id).collect()
        } else {
            self.handles.borrow().iter().map(|h| h.paste_id).collect()
        };
        let next_ids: Vec<i64> = next_items.iter().map(|c| c.id).collect();
        let removal_slide = if suppress_anim {
            None
        } else {
            compute_removal_slide_target(&prev_ids, &next_ids)
        };

        self.smooth_wheel.cancel();
        self.removal_anim_epoch
            .set(self.removal_anim_epoch.get().wrapping_add(1));
        self.clear_dragging_visual();
        self.pending_drag.borrow_mut().take();
        self.virtual_mode.set(true);
        *self.card_builder.borrow_mut() = Some(card_builder);
        *self.card_callbacks.borrow_mut() = Some(card_callbacks);

        {
            let mut handles = self.handles.borrow_mut();
            for handle in handles.drain(..) {
                handle.set_viewport_active(false);
                self.cards_row.remove(&handle.root);
            }
        }
        while let Some(child) = self.cards_row.first_child() {
            self.cards_row.remove(&child);
        }

        *self.items.borrow_mut() = next_items;
        self.mounted_start.set(0);
        self.last_active_range.set((0, 0));
        self.last_prefetch_range.set((0, 0));
        self.last_mounted_range.set((0, 0));

        self.sync_virtual_window();

        if let Some((target_idx, removed_slots)) = removal_slide {
            self.animate_removal_slide(target_idx, removed_slots);
        }
        self.schedule_scroll_anchor_restore();
        self.on_scroll_changed();
    }

    /// Incrementally reconciles the mounted widget slice `[mounted_start, mounted_end)` in
    /// `cards_row` against the current horizontal viewport, preserving overlapping widgets and
    /// unmounting off-screen cards so GTK widget and GPU texture counts stay strictly O(visible).
    pub(super) fn sync_virtual_window(&self) {
        if !self.virtual_mode.get() {
            return;
        }
        let total = self.items.borrow().len();
        if total == 0 {
            let mut handles = self.handles.borrow_mut();
            for handle in handles.drain(..) {
                handle.set_viewport_active(false);
                self.cards_row.remove(&handle.root);
            }
            self.mounted_start.set(0);
            self.apply_virtual_spacers(0, 0, 0);
            return;
        }

        let Some(builder) = self.card_builder.borrow().clone() else {
            return;
        };
        let (window, _, _, _) =
            self.compute_strip_window(total, VIRTUAL_STRIP_DEFAULT_OVERSCAN_CARDS, true);
        let cur_start = self.mounted_start.get();
        let cur_len = self.handles.borrow().len();
        let cur_end = cur_start.saturating_add(cur_len);

        // Preserve any card currently being inline-edited across scroll updates (matching macOS/Windows).
        let editing_idx = {
            let handles = self.handles.borrow();
            handles
                .iter()
                .position(|h| h.is_editing_title())
                .map(|local_idx| cur_start + local_idx)
        };
        let (target_start, target_end) = preserve_editing_index_in_window(
            window.mounted_start as usize,
            window.mounted_end as usize,
            editing_idx,
            total,
        );

        if cur_len > 0 && cur_start == target_start && cur_end == target_end {
            self.apply_virtual_spacers(target_start, target_end, total);
            return;
        }

        // Compute the surviving overlap [keep_start, keep_end) and clone only the newly entering
        // ViewModels before dropping all RefCell borrows so `builder` cannot re-entrantly panic.
        let (keep_start, keep_end) =
            if cur_len == 0 || target_end <= cur_start || target_start >= cur_end {
                (target_start, target_start)
            } else {
                (cur_start.max(target_start), cur_end.min(target_end))
            };

        let (prepend_models, append_models) = {
            let items = self.items.borrow();
            if keep_start == keep_end {
                let all: Vec<(usize, PasteCardViewModel)> = (target_start..target_end)
                    .map(|idx| (idx, items[idx].clone()))
                    .collect();
                (Vec::new(), all)
            } else {
                let pre: Vec<(usize, PasteCardViewModel)> = (target_start..keep_start)
                    .map(|idx| (idx, items[idx].clone()))
                    .collect();
                let app: Vec<(usize, PasteCardViewModel)> = (keep_end..target_end)
                    .map(|idx| (idx, items[idx].clone()))
                    .collect();
                (pre, app)
            }
        };

        // Build newly entering cards outside any RefCell borrow.
        let built_prepend: Vec<RenderedCardHandle> = prepend_models
            .iter()
            .map(|(idx, model)| builder(*idx, model))
            .collect();
        let built_append: Vec<RenderedCardHandle> = append_models
            .iter()
            .map(|(idx, model)| builder(*idx, model))
            .collect();

        {
            let mut handles = self.handles.borrow_mut();
            if keep_start == keep_end {
                for handle in handles.drain(..) {
                    handle.set_viewport_active(false);
                    self.cards_row.remove(&handle.root);
                }
                while let Some(child) = self.cards_row.first_child() {
                    self.cards_row.remove(&child);
                }
                for handle in built_append {
                    self.cards_row.append(&handle.root);
                    handles.push_back(handle);
                }
            } else {
                let drop_front = keep_start.saturating_sub(cur_start);
                for _ in 0..drop_front {
                    if let Some(old) = handles.pop_front() {
                        old.set_viewport_active(false);
                        self.cards_row.remove(&old.root);
                    }
                }
                let drop_back = cur_end.saturating_sub(keep_end);
                for _ in 0..drop_back {
                    if let Some(old) = handles.pop_back() {
                        old.set_viewport_active(false);
                        self.cards_row.remove(&old.root);
                    }
                }
                for handle in built_prepend.into_iter().rev() {
                    self.cards_row.prepend(&handle.root);
                    handles.push_front(handle);
                }
                for handle in built_append {
                    self.cards_row.append(&handle.root);
                    handles.push_back(handle);
                }
            }
        }

        self.mounted_start.set(target_start);
        self.apply_virtual_spacers(target_start, target_end, total);
        self.last_active_range.set((0, 0));
    }

    /// Appends newly paginated cards to the tail of `cards_row` without touching existing widgets
    /// or resetting the horizontal adjustment (preserving active GTK4 kinetic scroll momentum).
    pub fn append_cards(
        &self,
        extra_handles: Vec<RenderedCardHandle>,
        card_callbacks: CardCallbacks,
    ) {
        *self.card_callbacks.borrow_mut() = Some(card_callbacks);
        if !extra_handles.is_empty() {
            let mut handles = self.handles.borrow_mut();
            for handle in extra_handles {
                self.cards_row.append(&handle.root);
                handles.push_back(handle);
            }
        }
        self.sync_viewport_activity();
        self.sync_trailing_spinner_state();
    }

    /// Patches the header color & source icon on any rendered card matching `path` in-place.
    pub fn apply_source_icon(&self, path: &str, icon: &CachedSourceIcon, palette: ThemePalette) {
        let metrics = self.metrics.get();
        let handles = self.handles.borrow();
        for handle in handles.iter() {
            if handle.source_icon_path.as_deref() == Some(path) {
                handle.update_source_icon(icon, metrics, palette);
            }
        }
    }

    /// Patches a newly decoded card image (Image, URL OG preview, or File video thumbnail) in-place.
    pub fn apply_card_image(
        &self,
        path: &str,
        cached: Option<&CachedCardImage>,
        media_cache: &MediaCache,
        palette: ThemePalette,
    ) {
        let Some(cbs) = self.card_callbacks.borrow().clone() else {
            return;
        };
        let metrics = self.metrics.get();
        let handles = self.handles.borrow();
        for handle in handles.iter() {
            if handle.thumbnail_path.as_deref() == Some(path) || handle.matches_video_thumb(path) {
                let file_meta = media_cache.get_file_meta(handle.paste_id);
                handle.update_card_image(cached, file_meta, metrics, palette, &cbs);
            }
        }
    }

    /// Patches newly probed file metadata (and optional cached video thumbnail) on a File card
    /// in-place without rebuilding the card strip.
    pub fn apply_file_meta(
        &self,
        paste_id: i64,
        meta: &FileCardMeta,
        cached_video_thumb: Option<Option<&CachedCardImage>>,
        palette: ThemePalette,
    ) {
        let Some(cbs) = self.card_callbacks.borrow().clone() else {
            return;
        };
        let metrics = self.metrics.get();
        let handles = self.handles.borrow();
        for handle in handles.iter() {
            if handle.paste_id == paste_id {
                handle.update_file_meta(meta, cached_video_thumb, metrics, palette, &cbs);
            }
        }
    }

    /// Patches a newly parsed on-demand large (>16 KiB) RTF preview onto a rendered card in-place.
    pub fn apply_large_rtf_preview(&self, paste_id: i64, size_bytes: i64, doc: &RichTextDocument) {
        let handles = self.handles.borrow();
        for handle in handles.iter() {
            if handle.paste_id == paste_id {
                handle.update_large_rtf_preview(size_bytes, doc);
            }
        }
    }

    pub fn clear_scroll_anchor(&self) {
        self.pending_scroll_anchor.borrow_mut().take();
        self.suppress_next_removal_animation.set(true);
    }

    /// Captures the currently anchored card `(paste_id, offset_within_card)` and raw scroll offset
    /// when scrolled away from index 0, so prepending a newly copied item keeps the viewport steady
    /// AND deleting even the leftmost visible card preserves the scroll offset instead of jumping
    /// back to index 0.
    pub fn capture_scroll_anchor_if_scrolled(&self) {
        if self.pending_scroll_anchor.borrow().is_some() {
            return;
        }
        let hadj = self.scrolled.hadjustment();
        let view_left = hadj.value();
        let is_rtl = self.cards_row.direction() == gtk4::TextDirection::Rtl;
        if is_at_logical_start(view_left, hadj.upper(), hadj.page_size(), is_rtl) {
            return;
        }
        let handles = self.handles.borrow();
        let mut anchor = ScrollAnchor {
            anchor_id: None,
            offset_within_card: 0.0,
            fallback_view_left: view_left,
        };
        for handle in handles.iter() {
            if let Some(bounds) = handle.root.compute_bounds(&self.strip_inner) {
                let card_right = f64::from(bounds.x() + bounds.width());
                if card_right > view_left {
                    anchor.anchor_id = Some(handle.paste_id);
                    anchor.offset_within_card = view_left - f64::from(bounds.x());
                    break;
                }
            }
        }
        *self.pending_scroll_anchor.borrow_mut() = Some(anchor);
    }

    /// Replaces the rendered card widgets in the horizontal row and schedules scroll-anchor restore.
    pub fn set_cards(
        self: &Rc<Self>,
        new_handles: Vec<RenderedCardHandle>,
        card_callbacks: CardCallbacks,
    ) {
        let suppress_anim = self.suppress_next_removal_animation.replace(false);
        let prev_ids: Vec<i64> = self.handles.borrow().iter().map(|h| h.paste_id).collect();
        let next_ids: Vec<i64> = new_handles.iter().map(|h| h.paste_id).collect();
        let removal_slide = if suppress_anim {
            None
        } else {
            compute_removal_slide_target(&prev_ids, &next_ids)
        };

        self.smooth_wheel.cancel();
        self.removal_anim_epoch
            .set(self.removal_anim_epoch.get().wrapping_add(1));
        self.clear_dragging_visual();
        self.pending_drag.borrow_mut().take();
        self.virtual_mode.set(false);
        *self.items.borrow_mut() = Vec::new();
        *self.card_builder.borrow_mut() = None;
        self.mounted_start.set(0);
        self.apply_virtual_spacers(0, 0, 0);
        *self.card_callbacks.borrow_mut() = Some(card_callbacks);
        while let Some(child) = self.cards_row.first_child() {
            self.cards_row.remove(&child);
        }
        for handle in &new_handles {
            self.cards_row.append(&handle.root);
        }
        *self.handles.borrow_mut() = VecDeque::from(new_handles);
        // Force fresh viewport-active & prefetch diff on the newly mounted cards.
        self.last_active_range.set((0, 0));
        self.last_prefetch_range.set((0, 0));
        self.last_mounted_range.set((0, 0));
        if let Some((target_idx, removed_slots)) = removal_slide {
            self.animate_removal_slide(target_idx, removed_slots);
        }
        self.schedule_scroll_anchor_restore();
        self.on_scroll_changed();
    }

    /// Smoothly slides cards after a deleted slot left by `removed_slots * card_stride` using an
    /// ease-out cubic margin animation on the first surviving card after the deletion point.
    pub(super) fn animate_removal_slide(self: &Rc<Self>, target_idx: usize, removed_slots: usize) {
        let animations_enabled =
            gtk4::Settings::default().is_none_or(|settings| settings.is_gtk_enable_animations());
        if !animations_enabled {
            return;
        }
        let target_widget = {
            let local_idx = target_idx.checked_sub(self.mounted_start.get());
            let handles = self.handles.borrow();
            local_idx
                .and_then(|idx| handles.get(idx))
                .map(|h| h.root.clone())
        };
        let Some(target_widget) = target_widget else {
            return;
        };
        let stride = i64::from(self.metrics.get().card_stride().max(1));
        let start_margin =
            (stride.saturating_mul(removed_slots as i64)).min(i64::from(i32::MAX)) as i32;
        if start_margin <= 0 {
            return;
        }
        let epoch = self.removal_anim_epoch.get();
        let start_time = glib::monotonic_time();
        target_widget.set_margin_start(start_margin);
        let strip_weak = Rc::downgrade(self);
        target_widget.add_tick_callback(move |widget, _| {
            let Some(strip) = strip_weak.upgrade() else {
                widget.set_margin_start(0);
                return glib::ControlFlow::Break;
            };
            if strip.removal_anim_epoch.get() != epoch {
                widget.set_margin_start(0);
                return glib::ControlFlow::Break;
            }
            let elapsed = (glib::monotonic_time() - start_time).max(0);
            if elapsed >= REMOVAL_SLIDE_DURATION_US {
                widget.set_margin_start(0);
                return glib::ControlFlow::Break;
            }
            let t = (elapsed as f64 / REMOVAL_SLIDE_DURATION_US as f64).clamp(0.0, 1.0);
            let eased = 1.0 - (1.0 - t).powi(3);
            let current_margin = ((1.0 - eased) * f64::from(start_margin)).round() as i32;
            widget.set_margin_start(current_margin.max(0));
            glib::ControlFlow::Continue
        });
    }

    pub(super) fn schedule_scroll_anchor_restore(self: &Rc<Self>) {
        if self.pending_scroll_anchor.borrow().is_none() || self.scroll_restore_scheduled.get() {
            return;
        }
        self.scroll_restore_scheduled.set(true);
        let strip = self.clone();
        glib::idle_add_local_once(move || {
            strip.scroll_restore_scheduled.set(false);
            let Some(anchor) = strip.pending_scroll_anchor.borrow_mut().take() else {
                return;
            };
            let hadj = strip.scrolled.hadjustment();
            let max_val = (hadj.upper() - hadj.page_size()).max(0.0);
            let target = anchor
                .anchor_id
                .and_then(|anchor_id| {
                    let mounted_x = {
                        let handles = strip.handles.borrow();
                        handles
                            .iter()
                            .find(|h| h.paste_id == anchor_id)
                            .and_then(|h| h.root.compute_bounds(&strip.strip_inner))
                            .map(|bounds| f64::from(bounds.x()))
                    };
                    if let Some(x) = mounted_x {
                        return Some(x + anchor.offset_within_card);
                    }
                    if strip.virtual_mode.get() {
                        let items = strip.items.borrow();
                        let idx = items.iter().position(|c| c.id == anchor_id)?;
                        let metrics = strip.metrics.get();
                        let is_rtl = strip.cards_row.direction() == gtk4::TextDirection::Rtl;
                        let (left, _) = compute_card_physical_x_bounds(
                            idx,
                            items.len(),
                            hadj.upper(),
                            hadj.page_size(),
                            f64::from(metrics.padding),
                            f64::from(metrics.card_size),
                            f64::from(metrics.card_stride().max(1)),
                            is_rtl,
                        );
                        return Some(left + anchor.offset_within_card);
                    }
                    None
                })
                .unwrap_or(anchor.fallback_view_left);
            hadj.set_value(target.clamp(0.0, max_val));
        });
    }

    pub(super) fn sync_viewport_activity(&self) {
        let total = self.total_item_count();
        let handles = self.handles.borrow();
        let mounted_start = self.mounted_start.get();
        if total == 0 || !self.window_visible.get() {
            self.last_active_range.set((0, 0));
            for handle in handles.iter() {
                handle.set_viewport_active(false);
            }
            return;
        }
        let (first_visible, last_visible) = self.logical_visible_range(total, true);

        let next_start = first_visible.saturating_sub(1).min(total);
        let next_end = last_visible.saturating_add(2).min(total);
        let (prev_start, prev_end) = self.last_active_range.replace((next_start, next_end));

        if self.virtual_mode.get() || (prev_start == 0 && prev_end == 0) {
            for (local_idx, handle) in handles.iter().enumerate() {
                let logical_idx = mounted_start + local_idx;
                handle.set_viewport_active(logical_idx >= next_start && logical_idx < next_end);
            }
            return;
        }

        // Delta-diff for non-virtual mode: pause only cards that left `[prev_start, prev_end)`
        // and resume only cards that newly entered `[next_start, next_end)`.
        for (idx, handle) in handles
            .iter()
            .enumerate()
            .take(prev_end.min(handles.len()))
            .skip(prev_start.min(handles.len()))
        {
            if idx < next_start || idx >= next_end {
                handle.set_viewport_active(false);
            }
        }
        for (idx, handle) in handles
            .iter()
            .enumerate()
            .take(next_end.min(handles.len()))
            .skip(next_start.min(handles.len()))
        {
            if idx < prev_start || idx >= prev_end {
                handle.set_viewport_active(true);
            }
        }
    }

    pub(super) fn sync_trailing_spinner_state(&self) {
        if !self.trailing_spinner_slot.is_visible() || !self.window_visible.get() {
            self.trailing_spinner.stop();
            return;
        }
        let hadj = self.scrolled.hadjustment();
        let page = hadj.page_size();
        if page <= 0.0 {
            self.trailing_spinner.stop();
            return;
        }
        // Compute intersection directly from `hadjustment`'s current `(value, page_size, upper)`
        // rather than `compute_bounds(&self.scrolled)`, which lags by one layout pass inside
        // `value-changed` because `GtkViewport` only queues allocation on adjustment changes.
        let total = self.total_item_count();
        let metrics = self.metrics.get();
        let is_rtl = self.cards_row.direction() == gtk4::TextDirection::Rtl;
        let in_viewport =
            is_trailing_slot_in_viewport(hadj.value(), page, hadj.upper(), metrics, total, is_rtl);
        if in_viewport {
            self.trailing_spinner.start();
        } else {
            self.trailing_spinner.stop();
        }
    }

    pub(super) fn sync_prefetch_range(&self) {
        if !self.window_visible.get() {
            return;
        }
        let total = self.total_item_count();
        if total > 0 {
            let prefetch = self.current_prefetch_range(total);
            let mounted = self.mounted_range();
            let prefetch_changed = self.last_prefetch_range.replace(prefetch) != prefetch;
            let mounted_changed = self.last_mounted_range.replace(mounted) != mounted;
            if prefetch_changed || mounted_changed {
                (self.callbacks.on_viewport_range_changed)(prefetch.0, prefetch.1);
            }
        }
    }

    pub(super) fn on_scroll_changed(&self) {
        self.sync_virtual_window();

        let metrics = self.metrics.get();
        let total = self.total_item_count();
        let (window, effective_scroll_x, page, is_rtl) =
            self.compute_strip_window(total, VIRTUAL_STRIP_DEFAULT_OVERSCAN_CARDS, false);

        let visible_count = metrics.visible_card_count(page as i32);
        let first_visible = window.visible_start as usize;

        // `ToStartView` appears when scrolled past 3 screens (`firstVisibleItemIndex >= visibleSize * 3`).
        let show_to_start = visible_count > 0 && first_visible >= visible_count * 3;
        if self.to_start_button.is_visible() != show_to_start {
            self.to_start_button.set_visible(show_to_start);
        }

        self.sync_viewport_activity();
        self.sync_trailing_spinner_state();
        self.sync_prefetch_range();

        // Unified auto-pagination policy: load next page within 1 viewport width of logical end.
        let has_more = total > 0 && self.trailing_spinner_slot.is_visible();
        if should_trigger_virtual_pagination(
            effective_scroll_x,
            page,
            window.content_width,
            has_more,
            is_rtl,
        ) {
            (self.callbacks.on_need_load_more)();
        }

        (self.callbacks.on_scrolled)();
    }
}
