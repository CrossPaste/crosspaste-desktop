use std::sync::Arc;

use crosspaste_app::paste::DroppedPastePayload;
use crosspaste_app::paste::plugin::type_plugin::PasteWriteScope;
use crosspaste_core::paste::search_content::create_search_content;
use crosspaste_core::paste::{PasteItem, reader};
use crosspaste_storage::paste::PasteSearch;

use crate::editor::{self, PasteEditOutcome, PasteEditSession};
use crate::error::UiError;
use crate::history::{HistoryListener, SubscriptionHandle};
use crate::model::{
    HistoryQuery, HistorySnapshot, PasteDetailViewModel, PasteTagViewModel, PasteWriteMode,
    PasteWriteOutcome,
};
use crate::rich_text::RichTextDocument;
use crate::shortcuts::ShortcutPasteKind;

use super::{AppHost, parse_linux_desktop_source_name};

impl AppHost {
    /// Returns distinct non-deleted source app names recorded on this device.
    pub fn distinct_paste_sources(&self) -> Result<Vec<String>, UiError> {
        let (paste_dao, _) = self.daos()?;
        Ok(paste_dao.get_distinct_sources()?)
    }

    /// Resolves a cached PNG icon path for `source` under this device's icon directory (or legacy
    /// shared icon directory), if present on disk.
    pub fn resolve_source_icon_path(&self, source: &str) -> Result<Option<String>, UiError> {
        let (paste_dao, _) = self.daos()?;
        Ok(crosspaste_storage::paste::SourceIcon::find_cached_path(
            paste_dao.user_data_path_provider(),
            &self.app_instance_id,
            source,
        )
        .map(|path| path.to_string_lossy().into_owned()))
    }

    /// Resolves the clipboard source name from a freedesktop `.desktop` file (matching Kotlin
    /// `LinuxAppWindowManager.resolveAppSource`): parses `[Desktop Entry]` `StartupWMClass=`
    /// falling back to the filename without `.desktop`, and best-effort caches the referenced
    /// application PNG icon under this device's source-icon directory on Linux.
    pub fn resolve_linux_desktop_source(&self, desktop_path: &std::path::Path) -> Option<String> {
        let file_name = desktop_path.file_name()?.to_str()?;
        if !file_name
            .get(file_name.len().saturating_sub(".desktop".len())..)
            .is_some_and(|suffix| suffix.eq_ignore_ascii_case(".desktop"))
        {
            return None;
        }
        let content = std::fs::read_to_string(desktop_path).ok()?;
        let app_name = parse_linux_desktop_source_name(&content, file_name);
        if app_name.trim().is_empty() {
            return None;
        }
        #[cfg(target_os = "linux")]
        if let Ok((paste_dao, _)) = self.daos()
            && let Some(icon) = crosspaste_storage::paste::SourceIcon::new(
                paste_dao.user_data_path_provider(),
                &self.app_instance_id,
                &app_name,
            )
            && matches!(icon.is_cached(), Ok(false))
            && let Some(bytes) =
                crosspaste_platform::linux::app_icon::read_desktop_file_icon_png_default(
                    desktop_path,
                )
        {
            let _ = icon.store(&bytes);
        }
        Some(app_name)
    }

    /// Lists distinct running desktop application identifiers exposed by the active platform
    /// clipboard/window resolver (for example Wayland compositor IPC or
    /// `zwlr_foreign_toplevel_management_v1` on Linux).
    pub fn list_running_app_names(&self) -> Vec<String> {
        let pasteboard = {
            let guard = self
                .service_host
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard
                .as_ref()
                .and_then(|host| host.app())
                .and_then(|app| app.pasteboard_service().cloned())
        };
        pasteboard
            .map(|service| service.running_app_names())
            .unwrap_or_default()
    }

    /// Probes whether another application currently owns a fullscreen window according to the
    /// active platform resolver (e.g. Wayland foreign-toplevel / Hyprland / Sway), distinguishing
    /// transient IPC errors from sessions that do not expose fullscreen state.
    pub fn platform_fullscreen_state(&self) -> crosspaste_platform::pasteboard::FullscreenState {
        let pasteboard = {
            let guard = self
                .service_host
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard
                .as_ref()
                .and_then(|host| host.app())
                .and_then(|app| app.pasteboard_service().cloned())
        };
        pasteboard
            .map(|service| service.fullscreen_state())
            .unwrap_or(crosspaste_platform::pasteboard::FullscreenState::Unsupported)
    }

    /// Executes a one-shot bounded history or search query using `(created_at_ms, id)` pagination.
    pub fn query_history_page(&self, query: HistoryQuery) -> Result<HistorySnapshot, UiError> {
        let history = self.history_service()?;
        history.query_page(query)
    }

    /// Subscribes to live, watch-coalesced snapshots of the bounded history window.
    ///
    /// Dropping or calling [`SubscriptionHandle::cancel`] stops delivery and releases `listener`.
    pub fn subscribe_history(
        &self,
        initial_query: HistoryQuery,
        listener: Arc<dyn HistoryListener>,
    ) -> Result<SubscriptionHandle, UiError> {
        let history = self.history_service()?;
        history.subscribe(initial_query, listener)
    }

    /// Writes the selected paste to the system clipboard (marked `local_only` so CrossPaste does
    /// not re-capture its own write). When `update_create_time` is `true`, the item's timestamp
    /// is bumped to the top of history.
    pub fn copy_paste(
        &self,
        paste_id: i64,
        mode: PasteWriteMode,
        update_create_time: bool,
    ) -> Result<PasteWriteOutcome, UiError> {
        let (paste_dao, pasteboard, runtime) = {
            let guard = self
                .service_host
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let host = guard.as_ref().ok_or(UiError::HostStopped)?;
            let app = host.app().ok_or(UiError::HostStopped)?;
            let runtime = host.runtime_handle().ok_or(UiError::HostStopped)?;
            (
                app.paste_dao().clone(),
                app.pasteboard_service().cloned(),
                runtime,
            )
        };

        let paste = paste_dao
            .get_no_delete_paste_data(paste_id)?
            .ok_or(UiError::PasteNotFound { paste_id })?;
        let pasteboard = pasteboard.ok_or(UiError::PasteboardUnavailable)?;
        let scope = match mode {
            PasteWriteMode::Default => None,
            PasteWriteMode::PrimaryOnly => Some(PasteWriteScope::PrimaryCategory),
        };

        let written = runtime.block_on(pasteboard.try_write_pasteboard(&paste, true, scope));
        if !written {
            return Err(UiError::ClipboardWriteFailed(format!(
                "paste {paste_id} could not be written to the system clipboard"
            )));
        }

        if update_create_time {
            paste_dao.update_create_time(paste_id)?;
        }

        Ok(PasteWriteOutcome {
            paste_id,
            written_to_clipboard: true,
            ready_to_paste: true,
        })
    }

    /// Prepares a global paste shortcut (`paste_plain_text`, `paste_primary_type`,
    /// `paste_local_last`, `paste_remote_last`) matching Kotlin `DesktopShortKeysAction`:
    /// resolves the target paste, writes it to the system clipboard with `local_only = true`,
    /// updates its `create_time`, and returns `Ok(Some(outcome))` so the native shell can wait
    /// for shortcut modifiers to release and simulate the configured paste keystroke.
    ///
    /// Returns `Ok(None)` when there is no matching paste (including when the live system
    /// clipboard does not correspond to a captured/written paste for `PlainText`/`PrimaryType`,
    /// or when the current paste has no `PasteItem::Text` for `PlainText`).
    pub fn prepare_shortcut_paste(
        &self,
        kind: ShortcutPasteKind,
    ) -> Result<Option<PasteWriteOutcome>, UiError> {
        let (paste_dao, pasteboard, runtime) = {
            let guard = self
                .service_host
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let host = guard.as_ref().ok_or(UiError::HostStopped)?;
            let app = host.app().ok_or(UiError::HostStopped)?;
            let runtime = host.runtime_handle().ok_or(UiError::HostStopped)?;
            (
                app.paste_dao().clone(),
                app.pasteboard_service().cloned(),
                runtime,
            )
        };

        let pasteboard = match pasteboard {
            Some(pb) => pb,
            None => {
                return match kind {
                    ShortcutPasteKind::PlainText | ShortcutPasteKind::PrimaryType => Ok(None),
                    ShortcutPasteKind::LocalLast | ShortcutPasteKind::RemoteLast => {
                        let local = matches!(kind, ShortcutPasteKind::LocalLast);
                        let has_target = !paste_dao
                            .search_paste_data(&PasteSearch {
                                local: Some(local),
                                ..PasteSearch::new(Vec::new(), 1)
                            })?
                            .is_empty();
                        if has_target {
                            Err(UiError::PasteboardUnavailable)
                        } else {
                            Ok(None)
                        }
                    }
                };
            }
        };

        let target = match kind {
            ShortcutPasteKind::PlainText | ShortcutPasteKind::PrimaryType => {
                match runtime.block_on(pasteboard.current_paste_id()) {
                    Some(id) => paste_dao.get_no_delete_paste_data(id)?,
                    None => None,
                }
            }
            ShortcutPasteKind::LocalLast => paste_dao
                .search_paste_data(&PasteSearch {
                    local: Some(true),
                    ..PasteSearch::new(Vec::new(), 1)
                })?
                .into_iter()
                .next(),
            ShortcutPasteKind::RemoteLast => paste_dao
                .search_paste_data(&PasteSearch {
                    local: Some(false),
                    ..PasteSearch::new(Vec::new(), 1)
                })?
                .into_iter()
                .next(),
        };

        let Some(paste) = target else {
            return Ok(None);
        };

        let written = match kind {
            ShortcutPasteKind::PlainText => {
                let Some(item) = paste
                    .appear_items()
                    .find(|item| matches!(item, PasteItem::Text(_)))
                else {
                    return Ok(None);
                };
                runtime.block_on(pasteboard.try_write_pasteboard_item_with_id(
                    Some(paste.id),
                    item,
                    true,
                ))
            }
            ShortcutPasteKind::PrimaryType => runtime.block_on(pasteboard.try_write_pasteboard(
                &paste,
                true,
                Some(PasteWriteScope::PrimaryCategory),
            )),
            ShortcutPasteKind::LocalLast | ShortcutPasteKind::RemoteLast => {
                runtime.block_on(pasteboard.try_write_pasteboard(&paste, true, None))
            }
        };

        if !written {
            return Err(UiError::ClipboardWriteFailed(format!(
                "paste {} could not be written to the system clipboard",
                paste.id
            )));
        }

        paste_dao.update_create_time(paste.id)?;

        Ok(Some(PasteWriteOutcome {
            paste_id: paste.id,
            written_to_clipboard: true,
            ready_to_paste: true,
        }))
    }

    /// Prepares the selected paste for immediate pasting from the history panel: writes it to the
    /// clipboard with `local_only = true` while keeping history order stable (`update_create_time
    /// = false`). On success, the native shell may close the panel, restore focus, and dispatch
    /// the paste keystroke (or leave it on the clipboard when Accessibility permission is absent).
    pub fn paste_selected(
        &self,
        paste_id: i64,
        mode: PasteWriteMode,
    ) -> Result<PasteWriteOutcome, UiError> {
        self.copy_paste(paste_id, mode, false)
    }

    /// Loads full on-demand details for a single clipboard item, including full text, HTML/RTF
    /// source, resolved file paths, image pixel dimensions, and linked tag IDs.
    pub fn get_paste_detail(&self, paste_id: i64) -> Result<PasteDetailViewModel, UiError> {
        let (paste_dao, tag_dao) = self.daos()?;
        let paste = paste_dao
            .get_no_delete_paste_data(paste_id)?
            .ok_or(UiError::PasteNotFound { paste_id })?;
        let tag_ids = tag_dao.get_paste_tags(paste_id)?;
        Ok(PasteDetailViewModel::from_paste_data(
            &paste,
            tag_ids,
            paste_dao.user_data_path_provider(),
        ))
    }

    /// Marks the paste deleted (matching Kotlin `DesktopPasteMenuService.deletePasteData`),
    /// removing it from history and triggering live subscription updates.
    pub fn delete_paste(&self, paste_id: i64) -> Result<(), UiError> {
        let (paste_dao, drain_notifier) = {
            let guard = self
                .service_host
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let host = guard.as_ref().ok_or(UiError::HostStopped)?;
            let app = host.app().ok_or(UiError::HostStopped)?;
            (app.paste_dao().clone(), app.clean_delete_drain_notifier())
        };
        paste_dao.mark_delete_paste_data(paste_id)?;
        drain_notifier.notify_one();
        Ok(())
    }

    /// Updates a paste's user-edited display title (`extraInfo.name`) using CAS against the
    /// stored appear item (matching Kotlin `UpdatePasteItemHelper.updateName`), retrying up to
    /// 3 times if concurrent metadata writes (such as OpenGraph titles) raced with the edit.
    pub fn update_paste_title(&self, paste_id: i64, title: String) -> Result<(), UiError> {
        let trimmed = title.trim();
        if trimmed.is_empty() {
            return Err(UiError::InvalidInput("paste title cannot be empty".into()));
        }
        let (paste_dao, _) = self.daos()?;
        for _ in 0..3 {
            let paste = paste_dao
                .get_loaded_paste_data(paste_id)?
                .ok_or(UiError::PasteNotFound { paste_id })?;
            let Some(mut updated_item) = paste.paste_appear_item.clone() else {
                return Err(UiError::PasteNotFound { paste_id });
            };
            updated_item.set_user_edit_name(trimmed.to_owned());
            crate::guide::strip_guide_index_from_item(&mut updated_item);
            let body_content = reader::get_search_content(&updated_item);
            let mut search_parts: Vec<&str> = vec![trimmed];
            if let Some(body) = body_content.as_deref() {
                search_parts.push(body);
            }
            let search_content = create_search_content(paste.source.as_deref(), search_parts);
            if paste_dao.update_paste_appear_item_if_unchanged(
                &paste,
                &updated_item,
                &search_content,
                0,
            )? {
                return Ok(());
            }
        }
        Err(UiError::Database(format!(
            "concurrent update prevented saving title for paste {paste_id}"
        )))
    }

    /// Loads a `LOADED` text or HTML paste into a [`PasteEditSession`] for the Bubble Editor.
    pub fn load_paste_for_edit(&self, paste_id: i64) -> Result<PasteEditSession, UiError> {
        let (paste_dao, _) = self.daos()?;
        editor::load_paste_for_edit(&paste_dao, paste_id)
    }

    /// Saves edited plain-text content for a `Text` paste with optimistic concurrency.
    pub fn update_paste_text_content(
        &self,
        paste_id: i64,
        text: String,
        original_content_hash: String,
    ) -> Result<PasteEditOutcome, UiError> {
        let (paste_dao, _) = self.daos()?;
        editor::update_paste_text_content(&paste_dao, paste_id, text, &original_content_hash)
    }

    /// Saves edited rich-text content for an `Html` paste by serializing `document` to clean HTML
    /// and committing with optimistic concurrency via `SqlPasteDao::update_paste_content`.
    pub fn update_paste_rich_text_content(
        &self,
        paste_id: i64,
        document: RichTextDocument,
        original_content_hash: String,
    ) -> Result<PasteEditOutcome, UiError> {
        let (paste_dao, _) = self.daos()?;
        editor::update_paste_rich_text_content(
            &paste_dao,
            paste_id,
            &document,
            &original_content_hash,
        )
    }

    /// Saves a recolored `Color` paste using optimistic concurrency against `original_color_argb`
    /// (matching Kotlin `PasteContentEditor.updateColor`).
    pub fn update_paste_color(
        &self,
        paste_id: i64,
        new_color_argb: i32,
        original_color_argb: i32,
    ) -> Result<PasteEditOutcome, UiError> {
        let (paste_dao, _) = self.daos()?;
        editor::update_paste_color(&paste_dao, paste_id, new_color_argb, original_color_argb)
    }

    /// Materializes a `LOADED` RTF paste into `<storage>/temp/<paste_id>.rtf` (matching Kotlin
    /// `DesktopUISupport.openRtf`) and returns the file path for opening in the OS default app.
    pub fn prepare_rtf_temp_file(&self, paste_id: i64) -> Result<String, UiError> {
        let (paste_dao, _) = self.daos()?;
        let paste = paste_dao
            .get_loaded_paste_data(paste_id)?
            .ok_or(UiError::PasteNotFound { paste_id })?;
        let rtf_content = paste
            .paste_appear_item
            .as_ref()
            .and_then(|item| match item {
                PasteItem::Rtf(rtf) => Some(rtf.rtf.as_str()),
                _ => None,
            })
            .or_else(|| {
                paste
                    .paste_collection
                    .paste_items
                    .iter()
                    .find_map(|item| match item {
                        PasteItem::Rtf(rtf) => Some(rtf.rtf.as_str()),
                        _ => None,
                    })
            })
            .ok_or_else(|| UiError::InvalidInput(format!("paste {paste_id} has no RTF content")))?;

        let temp_dir = paste_dao
            .user_data_path_provider()
            .resolve(crosspaste_storage::path::AppFileType::Temp);
        std::fs::create_dir_all(&temp_dir).map_err(|e| UiError::Database(e.to_string()))?;
        let temp_meta =
            std::fs::symlink_metadata(&temp_dir).map_err(|e| UiError::Database(e.to_string()))?;
        if temp_meta.file_type().is_symlink() || !temp_meta.is_dir() {
            return Err(UiError::Database(format!(
                "refusing to write RTF temp file into non-directory: {}",
                temp_dir.display()
            )));
        }
        let file_path = temp_dir.join(format!("{paste_id}.rtf"));
        if let Ok(meta) = std::fs::symlink_metadata(&file_path)
            && (meta.file_type().is_symlink() || !meta.is_file())
        {
            return Err(UiError::Database(format!(
                "refusing to open non-regular RTF temp file: {}",
                file_path.display()
            )));
        }

        let staging_path = temp_dir.join(format!("{paste_id}.{}.rtf.tmp", uuid::Uuid::new_v4()));
        let write_result = (|| -> std::io::Result<()> {
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&staging_path)?;
            std::io::Write::write_all(&mut file, rtf_content.as_bytes())?;
            file.sync_all()?;
            std::fs::rename(&staging_path, &file_path)?;
            Ok(())
        })();
        if let Err(err) = write_result {
            let _ = std::fs::remove_file(&staging_path);
            return Err(UiError::Database(err.to_string()));
        }
        Ok(file_path.to_string_lossy().into_owned())
    }

    /// Records OCR-extracted text as a local paste attributed to CrossPaste (`source = "CrossPaste"`)
    /// and writes it to the system clipboard with `local_only = true`, matching Kotlin
    /// `ExtractTextMenuContributor.extractText`.
    ///
    /// Returns `Ok(None)` when `text` is blank or discarded by release plugins, or
    /// `Ok(Some(PasteWriteOutcome))` reporting both the created `paste_id` and whether the system
    /// clipboard write actually succeeded.
    pub fn record_extracted_text(
        &self,
        text: String,
    ) -> Result<Option<PasteWriteOutcome>, UiError> {
        if text.trim().is_empty() {
            return Ok(None);
        }
        let _lifecycle = self
            .storage_lifecycle_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let (app_instance_id, release_service, pasteboard, runtime) = {
            let guard = self
                .service_host
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let host = guard.as_ref().ok_or(UiError::HostStopped)?;
            let app = host.app().ok_or(UiError::HostStopped)?;
            let runtime = host.runtime_handle().ok_or(UiError::HostStopped)?;
            (
                app.app_info().app_instance_id.clone(),
                app.paste_release_service().clone(),
                app.pasteboard_service().cloned(),
                runtime,
            )
        };

        let paste_item = PasteItem::Text(crosspaste_core::paste::create::text(
            vec!["Unicode String".to_owned()],
            text,
            None,
        ));
        let Some(paste_id) = release_service.create_local_paste_data(
            &app_instance_id,
            paste_item.clone(),
            crosspaste_core::app_info::APP_NAME,
        )?
        else {
            return Ok(None);
        };

        let written = if let Some(pasteboard) = pasteboard {
            let ok = runtime.block_on(pasteboard.try_write_pasteboard_item_with_id(
                Some(paste_id),
                &paste_item,
                true,
            ));
            if !ok {
                tracing::warn!(paste_id, "Failed to write extracted text to pasteboard");
            }
            ok
        } else {
            false
        };
        Ok(Some(PasteWriteOutcome {
            paste_id,
            written_to_clipboard: written,
            ready_to_paste: written,
        }))
    }

    /// Copies the paste to the system clipboard (`local_only = true`) and marks it for delayed
    /// deletion (`cut_paste_data`), scheduling physical managed-file cleanup + row deletion once
    /// the undo window expires (matching Kotlin `DesktopPasteMenuService.cutPasteData`).
    ///
    /// Duplicate cuts on the same paste are ignored atomically inside `cut_paste_data`.
    pub fn cut_paste(
        &self,
        paste_id: i64,
        undo_delay_ms: i64,
    ) -> Result<PasteWriteOutcome, UiError> {
        let outcome = self.copy_paste(paste_id, PasteWriteMode::Default, false)?;
        let delay = undo_delay_ms.max(1_000);
        let (delayed_delete, runtime) = {
            let guard = self
                .service_host
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let host = guard.as_ref().ok_or(UiError::HostStopped)?;
            let app = host.app().ok_or(UiError::HostStopped)?;
            let runtime = host.runtime_handle().ok_or(UiError::HostStopped)?;
            (app.delayed_delete().clone(), runtime)
        };
        delayed_delete.schedule_cut(paste_id, delay, &runtime)?;
        Ok(outcome)
    }

    /// Cancels a pending cut by atomically transitioning its `PREPARING` delayed-delete task to
    /// `SUCCESS` and restoring the paste to `LOADED` inside a single SQLite write transaction.
    ///
    /// Returns [`UiError::PasteNotFound`] if the undo window has already expired and cleanup
    /// claimed execution, so the UI never reports a false cancellation after files are deleted.
    pub fn cancel_cut(&self, paste_id: i64) -> Result<(), UiError> {
        let delayed_delete = {
            let guard = self
                .service_host
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let host = guard.as_ref().ok_or(UiError::HostStopped)?;
            let app = host.app().ok_or(UiError::HostStopped)?;
            app.delayed_delete().clone()
        };
        let cancelled = delayed_delete.cancel_cut(paste_id)?;
        if !cancelled {
            return Err(UiError::PasteNotFound { paste_id });
        }
        Ok(())
    }

    /// Returns all tags ordered by `sortOrder ASC`.
    pub fn list_tags(&self) -> Result<Vec<PasteTagViewModel>, UiError> {
        let (_, tag_dao) = self.daos()?;
        Ok(tag_dao
            .get_all_tags()?
            .into_iter()
            .map(PasteTagViewModel::from)
            .collect())
    }

    /// Creates a new tag placed at the end of the sort order.
    pub fn create_tag(&self, name: String, color: i64) -> Result<PasteTagViewModel, UiError> {
        let (_, tag_dao) = self.daos()?;
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(UiError::InvalidInput("tag name cannot be empty".into()));
        }
        let id = tag_dao.create_paste_tag(trimmed, color)?;
        let tag = tag_dao
            .get_all_tags()?
            .into_iter()
            .find(|tag| tag.id == id)
            .map(PasteTagViewModel::from)
            .unwrap_or(PasteTagViewModel {
                id,
                name: trimmed.to_owned(),
                color,
                sort_order: 0,
            });
        Ok(tag)
    }

    /// Renames an existing tag. Rejects blank names rather than silently deleting the tag.
    pub fn rename_tag(&self, tag_id: i64, name: String) -> Result<(), UiError> {
        let (_, tag_dao) = self.daos()?;
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(UiError::InvalidInput("tag name cannot be empty".into()));
        }
        tag_dao.update_paste_tag_name(tag_id, trimmed)?;
        Ok(())
    }

    /// Updates a tag's ARGB color swatch.
    pub fn update_tag_color(&self, tag_id: i64, color: i64) -> Result<(), UiError> {
        let (_, tag_dao) = self.daos()?;
        tag_dao.update_paste_tag_color(tag_id, color)?;
        Ok(())
    }

    /// Deletes a tag and unlinks it from all pastes.
    pub fn delete_tag(&self, tag_id: i64) -> Result<(), UiError> {
        let (_, tag_dao) = self.daos()?;
        tag_dao.delete_paste_tag(tag_id)?;
        Ok(())
    }

    /// Updates tag sort order (`1..=N` in the given order).
    pub fn reorder_tags(&self, ordered_ids: Vec<i64>) -> Result<(), UiError> {
        let (_, tag_dao) = self.daos()?;
        tag_dao.update_paste_tags_sort_order(&ordered_ids)?;
        Ok(())
    }

    /// Returns the tag IDs linked to a single paste.
    pub fn get_paste_tags(&self, paste_id: i64) -> Result<Vec<i64>, UiError> {
        let (_, tag_dao) = self.daos()?;
        Ok(tag_dao.get_paste_tags(paste_id)?)
    }

    /// Toggles the link between `paste_id` and `tag_id` inside a single write transaction,
    /// rejecting deleted/non-existent pastes or tags so orphaned links cannot be inserted.
    pub fn toggle_paste_tag(&self, paste_id: i64, tag_id: i64) -> Result<Vec<i64>, UiError> {
        let (_, tag_dao) = self.daos()?;
        match tag_dao.switch_pin_paste_tag_checked(paste_id, tag_id)? {
            crosspaste_storage::paste::SwitchPinOutcome::Updated(tag_ids) => Ok(tag_ids),
            crosspaste_storage::paste::SwitchPinOutcome::PasteNotFound => {
                Err(UiError::PasteNotFound { paste_id })
            }
            crosspaste_storage::paste::SwitchPinOutcome::TagNotFound => {
                Err(UiError::TagNotFound { tag_id })
            }
        }
    }

    /// Consumes files, images, URLs, or text dropped onto a native window (matching Kotlin
    /// `DragTargetContentView`), recording a new history item and queueing auto-sync.
    pub fn consume_dropped_content(
        &self,
        payload: DroppedPastePayload,
    ) -> Result<Option<i64>, UiError> {
        let _lifecycle = self
            .storage_lifecycle_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let guard = self
            .service_host
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let host = guard.as_ref().ok_or(UiError::HostStopped)?;
        let app = host.app().ok_or(UiError::HostStopped)?;
        Ok(app.consume_dropped_content(payload)?)
    }
}
