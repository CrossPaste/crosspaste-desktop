//! Asynchronous media decoding/prefetching, virtualized card-strip rendering,
//! paste-card callbacks, and empty-state/filter visuals for [`ShellController`].

use super::*;

impl ShellController {
    pub(super) fn handle_media_result(self: &Rc<Self>, media: MediaResult) {
        if !self.window_visible.get() {
            return;
        }
        let palette = self.palette.get();
        match media {
            MediaResult::CardImage {
                path,
                target_w,
                target_h,
                decoded,
            } => {
                {
                    let mut cache = self.media_cache.borrow_mut();
                    cache.insert_decoded_image(path.clone(), target_w, target_h, decoded);
                }
                if self.window_visible.get() {
                    let metrics = self.metrics.get();
                    if self.matches_current_card_image_target(metrics, target_w, target_h) {
                        let cache_ref = self.media_cache.borrow();
                        if let Some(cached) = cache_ref.get_image_exact(&path, target_w, target_h) {
                            self.card_strip
                                .apply_card_image(&path, cached, &cache_ref, palette);
                        }
                    }
                }
            }
            MediaResult::SourceIcon {
                path,
                request_size_px,
                decoded,
            } => {
                {
                    let mut cache = self.media_cache.borrow_mut();
                    cache.insert_decoded_source_icon(path.clone(), request_size_px, decoded);
                }
                if self.window_visible.get() {
                    let cache_ref = self.media_cache.borrow();
                    if let Some(icon) = cache_ref.get_source_icon(&path, request_size_px) {
                        self.card_strip.apply_source_icon(&path, &icon, palette);
                    }
                }
            }
            MediaResult::FileMeta { paste_id, meta } => {
                let video_thumb = meta.video_thumb_path.clone();
                let needs_slow_video_thumb = meta.is_single_video && video_thumb.is_none();
                let metrics = self.metrics.get();
                let (vthumb_w, vthumb_h) = self.compact_card_image_target_px(metrics);
                {
                    let mut cache = self.media_cache.borrow_mut();
                    cache.insert_file_meta(paste_id, meta.clone());
                    if let Some(thumb_path) = video_thumb.as_ref()
                        && cache.mark_image_in_flight(thumb_path, vthumb_w, vthumb_h)
                    {
                        self.media_worker.request(MediaRequest::CardImage {
                            path: thumb_path.clone(),
                            target_w: vthumb_w,
                            target_h: vthumb_h,
                            allow_animation: false,
                        });
                    } else if needs_slow_video_thumb {
                        let primary_path = self
                            .store
                            .borrow()
                            .items()
                            .iter()
                            .find(|c| c.id == paste_id)
                            .and_then(|c| c.primary_file_path.clone());
                        if let Some(video_path) = primary_path
                            && cache.mark_video_thumb_in_flight(paste_id)
                        {
                            self.media_worker.request(MediaRequest::VideoThumb {
                                paste_id,
                                video_path,
                            });
                        }
                    }
                }
                if self.window_visible.get() {
                    let cache_ref = self.media_cache.borrow();
                    let cached_video_thumb = video_thumb
                        .as_deref()
                        .and_then(|p| cache_ref.get_image(p, vthumb_w, vthumb_h));
                    self.card_strip
                        .apply_file_meta(paste_id, &meta, cached_video_thumb, palette);
                }
            }
            MediaResult::VideoThumb {
                paste_id,
                video_thumb_path,
            } => {
                let metrics = self.metrics.get();
                let (vthumb_w, vthumb_h) = self.compact_card_image_target_px(metrics);
                {
                    let mut cache = self.media_cache.borrow_mut();
                    cache.insert_video_thumb(paste_id, video_thumb_path.clone());
                    if let Some(thumb_path) = video_thumb_path.as_ref()
                        && cache.mark_image_in_flight(thumb_path, vthumb_w, vthumb_h)
                    {
                        self.media_worker.request(MediaRequest::CardImage {
                            path: thumb_path.clone(),
                            target_w: vthumb_w,
                            target_h: vthumb_h,
                            allow_animation: false,
                        });
                    }
                }
                if self.window_visible.get() {
                    let cache_ref = self.media_cache.borrow();
                    if let Some(meta) = cache_ref.get_file_meta(paste_id) {
                        let cached_video_thumb = video_thumb_path
                            .as_deref()
                            .and_then(|p| cache_ref.get_image(p, vthumb_w, vthumb_h));
                        self.card_strip.apply_file_meta(
                            paste_id,
                            meta,
                            cached_video_thumb,
                            palette,
                        );
                    }
                }
            }
        }
    }

    fn card_image_target_px(&self, logical_w: i32, logical_h: i32) -> (u32, u32) {
        let scale = self.window.scale_factor().clamp(1, 3) as u32;
        (
            (logical_w.max(1) as u32).saturating_mul(scale),
            (logical_h.max(1) as u32).saturating_mul(scale),
        )
    }

    fn compact_card_image_target_px(&self, metrics: SearchWindowMetrics) -> (u32, u32) {
        self.card_image_target_px(
            metrics.card_size,
            (metrics.card_content_height - 60).max(64),
        )
    }

    fn card_image_target_for_kind(
        &self,
        metrics: SearchWindowMetrics,
        kind: PasteKind,
    ) -> (u32, u32) {
        if kind == PasteKind::Url {
            self.compact_card_image_target_px(metrics)
        } else {
            self.card_image_target_px(metrics.card_size, metrics.card_content_height)
        }
    }

    fn matches_current_card_image_target(
        &self,
        metrics: SearchWindowMetrics,
        target_w: u32,
        target_h: u32,
    ) -> bool {
        let full = self.card_image_target_px(metrics.card_size, metrics.card_content_height);
        let compact = self.compact_card_image_target_px(metrics);
        (target_w, target_h) == full || (target_w, target_h) == compact
    }

    /// Re-applies already-cached exact-target textures to visible cards after a display scale
    /// change (e.g. moving 2× → 1× → 2× where the 2× texture is already cached).
    pub(super) fn apply_cached_card_images_for_range(&self, start: usize, end: usize) {
        let items = self.store.borrow().items().to_vec();
        if items.is_empty() {
            return;
        }
        let metrics = self.metrics.get();
        let palette = self.palette.get();
        let win_start = start.min(items.len());
        let win_end = end.min(items.len());
        let compact_target = self.compact_card_image_target_px(metrics);
        let cache_ref = self.media_cache.borrow();
        for item in &items[win_start..win_end] {
            if let Some(path) = item.thumbnail_path.as_deref() {
                let (target_w, target_h) = self.card_image_target_for_kind(metrics, item.kind);
                if let Some(cached) = cache_ref.get_image_exact(path, target_w, target_h) {
                    self.card_strip
                        .apply_card_image(path, cached, &cache_ref, palette);
                }
            }
            if item.kind == PasteKind::File
                && let Some(meta) = cache_ref.get_file_meta(item.id)
                && let Some(vthumb) = meta.video_thumb_path.as_deref()
                && let Some(cached) =
                    cache_ref.get_image_exact(vthumb, compact_target.0, compact_target.1)
            {
                self.card_strip
                    .apply_card_image(vthumb, cached, &cache_ref, palette);
            }
        }
    }

    fn source_icon_request_px(&self, metrics: SearchWindowMetrics) -> u32 {
        let scale_factor = self.window.scale_factor().max(1) as u32;
        side_card_request_size(
            (metrics.card_title_height.max(1) as u32).saturating_mul(scale_factor),
        )
    }

    /// Updates active media sets strictly for cards inside the expanded viewport window
    /// `[start, end)` so off-screen textures and surfaces are eligible for byte-budgeted LRU
    /// eviction, while queuing off-thread decodes for newly entering cards.
    pub(super) fn prefetch_media_for_range(&self, start: usize, end: usize) {
        let items = self.store.borrow().items().to_vec();
        if items.is_empty() {
            let mut cache = self.media_cache.borrow_mut();
            cache.set_active_image_keys(HashSet::new());
            cache.set_active_source_icons(HashSet::new(), HashSet::new());
            return;
        }
        let metrics = self.metrics.get();
        let source_icon_request_px = self.source_icon_request_px(metrics);
        let compact_target = self.compact_card_image_target_px(metrics);
        let win_start = start.min(items.len());
        let win_end = end.min(items.len());
        let (mounted_start, mounted_end) = self.card_strip.mounted_range();
        let mounted_start = mounted_start.min(items.len());
        let mounted_end = mounted_end.min(items.len());

        let mut active_image_keys = HashSet::new();
        let mut active_source_icon_keys = HashSet::new();
        let mut active_source_icon_paths = HashSet::new();

        let mut cache = self.media_cache.borrow_mut();
        for (offset, item) in items[win_start..win_end].iter().enumerate() {
            let idx = win_start + offset;
            let is_mounted = idx >= mounted_start && idx < mounted_end;
            if let Some(path) = item.thumbnail_path.as_deref() {
                let (target_w, target_h) = self.card_image_target_for_kind(metrics, item.kind);
                if is_mounted {
                    active_image_keys.insert((path.to_owned(), target_w, target_h));
                }
                if cache.mark_image_in_flight(path, target_w, target_h) {
                    let allow_anim = item.kind == PasteKind::Image;
                    self.media_worker.request(MediaRequest::CardImage {
                        path: path.to_owned(),
                        target_w,
                        target_h,
                        allow_animation: allow_anim,
                    });
                }
            }
            if let Some(icon_path) = item.source_icon_path.as_deref() {
                active_source_icon_keys.insert((icon_path.to_owned(), source_icon_request_px));
                active_source_icon_paths.insert(icon_path.to_owned());
                if cache.mark_source_icon_in_flight(icon_path, source_icon_request_px) {
                    self.media_worker.request(MediaRequest::SourceIcon {
                        path: icon_path.to_owned(),
                        request_size_px: source_icon_request_px,
                    });
                }
            }
            if item.kind == PasteKind::File {
                if let Some(file_path) = item.primary_file_path.as_deref()
                    && cache.mark_file_meta_in_flight(item.id)
                {
                    self.media_worker.request(MediaRequest::FileMeta {
                        paste_id: item.id,
                        primary_path: file_path.to_owned(),
                        file_count: item.file_count.unwrap_or(1),
                    });
                }
                if let Some(meta) = cache.get_file_meta(item.id) {
                    if let Some(vthumb) = meta.video_thumb_path.as_deref() {
                        let vthumb_owned = vthumb.to_owned();
                        if is_mounted {
                            active_image_keys.insert((
                                vthumb_owned.clone(),
                                compact_target.0,
                                compact_target.1,
                            ));
                        }
                        if cache.mark_image_in_flight(
                            &vthumb_owned,
                            compact_target.0,
                            compact_target.1,
                        ) {
                            self.media_worker.request(MediaRequest::CardImage {
                                path: vthumb_owned,
                                target_w: compact_target.0,
                                target_h: compact_target.1,
                                allow_animation: false,
                            });
                        }
                    } else if meta.is_single_video
                        && let Some(file_path) = item.primary_file_path.as_deref()
                        && cache.mark_video_thumb_in_flight(item.id)
                    {
                        self.media_worker.request(MediaRequest::VideoThumb {
                            paste_id: item.id,
                            video_path: file_path.to_owned(),
                        });
                    }
                }
            } else if item.kind == PasteKind::Rtf
                && item.rich_preview_rtf.is_none()
                && cached_large_rtf_doc(item.id, item.size_bytes).is_none()
                && self.shell_coordinator.is_host_running()
                && self
                    .large_rtf_in_flight
                    .borrow_mut()
                    .insert((item.id, item.size_bytes))
            {
                let coordinator = self.shell_coordinator.clone();
                let events = self.events.clone();
                let generation = self.large_rtf_generation.get();
                let paste_id = item.id;
                let size_bytes = item.size_bytes;
                std::thread::spawn(move || {
                    let doc = coordinator
                        .get_paste_detail(paste_id)
                        .ok()
                        .and_then(|detail| detail.rtf)
                        .and_then(|raw| parse_large_rtf_preview_off_thread(&raw));
                    events.post(UiEvent::LargeRtfPreviewLoaded {
                        generation,
                        paste_id,
                        size_bytes,
                        doc,
                    });
                });
            }
        }
        cache.set_active_image_keys(active_image_keys);
        cache.set_active_source_icons(active_source_icon_keys, active_source_icon_paths);
    }

    // ========================================================================
    // Rendering Horizontal Card Strip
    // ========================================================================

    fn format_single_relative_time(&self, created_at_ms: i64) -> Option<String> {
        let timestamps = [created_at_ms];
        self.shell_coordinator
            .format_relative_times(&timestamps)
            .into_iter()
            .next()
            .map(|rt| rt.label)
    }

    fn build_virtual_card_builder(self: &Rc<Self>, card_callbacks: CardCallbacks) -> CardBuilderFn {
        let shell_weak = Rc::downgrade(self);
        Rc::new(move |index, card| {
            let Some(shell) = shell_weak.upgrade() else {
                let metrics = SearchWindowMetrics::default();
                let palette = crosspaste_ui_core::theme_palette(false);
                let ctx = CardRenderContext {
                    card,
                    index,
                    is_selected: false,
                    show_top9: false,
                    window_visible: Rc::new(Cell::new(false)),
                    metrics,
                    palette,
                    relative_time_text: None,
                    sync_progress: None,
                    is_downloading_original: false,
                    cached_image: None,
                    cached_source_icon: None,
                    cached_file_meta: None,
                    cached_video_thumb: None,
                    callbacks: &card_callbacks,
                };
                return build_paste_card(&ctx);
            };
            let metrics = shell.metrics.get();
            let palette = shell.palette.get();
            let show_top9 = shell.ctrl_held.get();
            let source_icon_request_px = shell.source_icon_request_px(metrics);
            let relative_time = shell.format_single_relative_time(card.created_at_ms);

            let (is_selected, sync_progress, is_downloading_original) = {
                let store_ref = shell.store.borrow();
                (
                    store_ref.selected_ids().contains(&card.id),
                    store_ref.sync_progress_map().get(&card.id).copied(),
                    store_ref.is_downloading_original(card.id),
                )
            };
            let (card_img_w, card_img_h) = shell.card_image_target_for_kind(metrics, card.kind);
            let (vthumb_w, vthumb_h) = shell.compact_card_image_target_px(metrics);
            let cache_ref = shell.media_cache.borrow();
            let cached_image = card
                .thumbnail_path
                .as_deref()
                .and_then(|p| cache_ref.get_image(p, card_img_w, card_img_h));
            let cached_source_icon = card
                .source_icon_path
                .as_deref()
                .and_then(|p| cache_ref.get_source_icon(p, source_icon_request_px));
            let cached_file_meta = cache_ref.get_file_meta(card.id);
            let cached_video_thumb = cached_file_meta
                .and_then(|m| m.video_thumb_path.as_deref())
                .and_then(|p| cache_ref.get_image(p, vthumb_w, vthumb_h));
            let ctx = CardRenderContext {
                card,
                index,
                is_selected,
                show_top9,
                window_visible: shell.window_visible.clone(),
                metrics,
                palette,
                relative_time_text: relative_time.as_deref(),
                sync_progress,
                is_downloading_original,
                cached_image,
                cached_source_icon: cached_source_icon.as_ref(),
                cached_file_meta,
                cached_video_thumb,
                callbacks: &card_callbacks,
            };
            build_paste_card(&ctx)
        })
    }

    pub(super) fn render_history(self: &Rc<Self>) {
        if !self.window_visible.get() {
            return;
        }
        let items = self.store.borrow().items().to_vec();
        let selected_ids = self.store.borrow().selected_ids().to_vec();
        let has_more = self.store.borrow().has_more();
        let show_top9 = self.ctrl_held.get();

        let can_append =
            self.render_epoch.get() == self.last_render_epoch.get() && !items.is_empty();
        let append_from = if can_append {
            self.card_strip.can_append_prefix(&items)
        } else {
            None
        };

        if append_from.is_none() {
            self.card_strip.capture_scroll_anchor_if_scrolled();
        }

        let (prefetch_start, prefetch_end) = self.card_strip.current_prefetch_range(items.len());
        self.prefetch_media_for_range(prefetch_start, prefetch_end);

        let card_callbacks = self.build_card_callbacks();
        let card_builder = self.build_virtual_card_builder(card_callbacks.clone());

        self.card_strip
            .set_trailing_loading(has_more && !items.is_empty());
        if let Some(existing_len) = append_from {
            let extra_items = items[existing_len..].to_vec();
            self.card_strip
                .append_virtual_items(extra_items, card_builder, card_callbacks);
            self.card_strip.sync_selection(&selected_ids, None);
            self.card_strip.set_top9_visible(show_top9);
        } else {
            self.last_render_epoch.set(self.render_epoch.get());
            self.card_strip
                .set_virtual_items(items, card_builder, card_callbacks);
        }
        self.refresh_empty_state();
    }

    fn build_card_callbacks(self: &Rc<Self>) -> CardCallbacks {
        let shell_press = self.clone();
        let shell_dbl = self.clone();
        let shell_copy = self.clone();
        let shell_cut = self.clone();
        let shell_edit = self.clone();
        let shell_open = self.clone();
        let shell_del = self.clone();
        let shell_dl = self.clone();
        let shell_ren = self.clone();
        let shell_edit_ended = self.clone();
        let shell_ptag = self.clone();
        let shell_sync = self.clone();
        let shell_ocr = self.clone();
        let shell_run_plugin = self.clone();
        let shell_gplugins = self.clone();
        let shell_gdetail = self.clone();
        let shell_gptags = self.clone();
        let shell_atags = self.clone();
        let shell_devs = self.clone();
        let shell_tr = self.clone();
        let shell_tra = self.clone();

        CardCallbacks {
            on_press: Rc::new(move |paste_id, shift| {
                // Move GTK focus onto the card strip so pressing Enter immediately pastes the
                // clicked card instead of remaining trapped inside the search entry.
                shell_press.set_focus_zone(FocusZone::PasteList, false);
                let changed = shell_press
                    .store
                    .borrow_mut()
                    .click_select_id(paste_id, shift);
                if changed {
                    let selected = shell_press.store.borrow().selected_ids().to_vec();
                    shell_press.card_strip.sync_selection(&selected, None);
                }
            }),
            on_double_tap: Rc::new(move |paste_id, shift| {
                if !shift {
                    let validated = shell_dbl.store.borrow().paste_id_for_action(paste_id);
                    if let Some(valid_id) = validated {
                        shell_dbl.store.borrow_mut().select_id(valid_id);
                        shell_dbl.trigger_paste_ids(vec![valid_id], PasteWriteMode::Default);
                    }
                }
            }),
            on_copy: Rc::new(move |paste_id| {
                if let Some(valid_id) = shell_copy.store.borrow().paste_id_for_action(paste_id) {
                    shell_copy.spawn_copy_only(valid_id);
                }
            }),
            on_cut: Rc::new(move |paste_id| {
                shell_cut.spawn_cut_paste(paste_id);
            }),
            on_edit: Rc::new(move |paste_id| {
                shell_edit.handle_edit_or_open(paste_id, true);
            }),
            on_open: Rc::new(move |paste_id| {
                shell_open.handle_edit_or_open(paste_id, false);
            }),
            on_extract_text: Rc::new(move |paste_id| {
                shell_ocr.spawn_extract_text(paste_id);
            }),
            on_run_plugin: Rc::new(move |directory_path, paste_id, action_id| {
                shell_run_plugin.spawn_run_plugin(directory_path, paste_id, action_id);
            }),
            on_delete: Rc::new(move |paste_id| {
                shell_del.spawn_delete_paste(paste_id);
            }),
            on_download_original: Rc::new(move |paste_id| {
                shell_dl.spawn_download_cloud_original_image(paste_id);
            }),
            on_rename_title: Rc::new(move |paste_id, title| {
                shell_ren.spawn_update_paste_title(paste_id, title);
            }),
            on_title_edit_ended: Rc::new(move || {
                shell_edit_ended.card_strip.schedule_virtual_window_sync();
            }),
            on_toggle_paste_tag: Rc::new(move |paste_id, tag_id| {
                shell_ptag.spawn_toggle_paste_tag(paste_id, tag_id);
            }),
            on_sync_to_device: Rc::new(move |paste_id, device_id| {
                shell_sync.spawn_sync_paste_to_device(paste_id, device_id);
            }),
            get_paste_detail: Rc::new(move |paste_id| {
                shell_gdetail
                    .shell_coordinator
                    .get_paste_detail(paste_id)
                    .ok()
            }),
            get_paste_tags: Rc::new(move |paste_id| {
                shell_gptags.shell_coordinator.get_paste_tags(paste_id)
            }),
            get_all_tags: Rc::new(move || shell_atags.tags.borrow().clone()),
            get_connected_devices: Rc::new(move || {
                shell_devs.shell_coordinator.list_connected_devices()
            }),
            get_runnable_plugins: Rc::new(move |kind| {
                shell_gplugins.runnable_plugins_for_kind(kind)
            }),
            translate: Rc::new(move |key| shell_tr.translate(key)),
            translate_arg: Rc::new(move |key, arg_name, arg_val| {
                shell_tra.translate_with_arg(key, arg_name, arg_val)
            }),
        }
    }

    pub(super) fn refresh_empty_state(&self) {
        let store = self.store.borrow();
        let is_empty = store.items().is_empty();
        if !is_empty {
            self.card_strip.set_empty_state(false, "", false);
            return;
        }
        let has_active_filters = !store.search_text().trim().is_empty()
            || !store.pending_search_text().trim().is_empty()
            || store.kind_filter().is_some()
            || store.tag_filter().is_some();
        let (msg, show_clear) = if let Some(err) = store.error_message() {
            (err.to_owned(), false)
        } else if store.is_loading() {
            (self.translate("loading"), false)
        } else if has_active_filters {
            (self.translate("no_matching_items"), true)
        } else {
            (self.translate("no_pasteboard_activity_detected_yet"), false)
        };
        self.card_strip.set_empty_state(true, &msg, show_clear);
    }

    pub(super) fn clear_all_search_filters(self: &Rc<Self>) {
        self.top_bar.reset_composing();
        self.top_bar.set_search_text_silently("");
        self.top_bar.set_active_kind(None);
        let tags = self.tags.borrow().clone();
        self.top_bar.set_tags(tags, None);
        self.card_strip.clear_scroll_anchor();
        {
            let mut store = self.store.borrow_mut();
            store.set_search_text(String::new());
            store.set_kind_filter(None);
            store.set_tag_filter(None);
        }
        self.card_strip.scroll_to_start();
        self.refresh_empty_state();
    }

    pub(super) fn is_card_title_editing(&self) -> bool {
        // In GTK4, focusing a `GtkEntry` places keyboard focus on its internal `GtkText` child,
        // while `cp-card-title-entry` sits on the parent `GtkEntry`. Walk up the ancestor chain.
        let mut current = gtk4::prelude::GtkWindowExt::focus(&self.window);
        while let Some(widget) = current {
            if widget.has_css_class("cp-card-title-entry") {
                return true;
            }
            current = widget.parent();
        }
        false
    }
}
