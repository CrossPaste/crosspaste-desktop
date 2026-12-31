use std::sync::Arc;

use crosspaste_app::paste::DroppedPastePayload;
use crosspaste_app::paste::paste_service::{PasteShortcutTarget, PasteWriteRequestScope};

use crate::editor::{self, PasteEditOutcome, PasteEditSession};
use crate::error::UiError;
use crate::history::{HistoryListener, SubscriptionHandle};
use crate::model::{
    HistoryQuery, HistorySnapshot, PasteDetailViewModel, PasteTagViewModel, PasteWriteMode,
    PasteWriteOutcome,
};
use crate::rich_text::RichTextDocument;
use crate::shortcuts::ShortcutPasteKind;

use super::AppHost;

impl AppHost {
    /// Returns distinct non-deleted source app names recorded on this device.
    pub fn distinct_paste_sources(&self) -> Result<Vec<String>, UiError> {
        let _storage_guard = self
            .storage_lifecycle_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Ok(self.paste_service()?.distinct_sources()?)
    }

    /// Resolves a cached PNG icon path for `source` under this device's icon directory (or legacy
    /// shared icon directory), if present on disk.
    pub fn resolve_source_icon_path(&self, source: &str) -> Result<Option<String>, UiError> {
        Ok(self.paste_service()?.resolve_source_icon_path(source))
    }

    /// Resolves the clipboard source name from a freedesktop `.desktop` file (matching Kotlin
    /// `LinuxAppWindowManager.resolveAppSource`): parses `[Desktop Entry]` `StartupWMClass=`
    /// falling back to the filename without `.desktop`, and best-effort caches the referenced
    /// application PNG icon under this device's source-icon directory on Linux.
    pub fn resolve_linux_desktop_source(&self, desktop_path: &std::path::Path) -> Option<String> {
        if let Ok(paste_service) = self.paste_service() {
            return paste_service.resolve_linux_desktop_source(desktop_path);
        }
        let file_name = desktop_path.file_name()?.to_str()?;
        if !file_name
            .get(file_name.len().saturating_sub(".desktop".len())..)
            .is_some_and(|suffix| suffix.eq_ignore_ascii_case(".desktop"))
        {
            return None;
        }
        let content = std::fs::read_to_string(desktop_path).ok()?;
        let app_name = super::parse_linux_desktop_source_name(&content, file_name);
        (!app_name.trim().is_empty()).then_some(app_name)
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
        let _storage_guard = self
            .storage_lifecycle_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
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
        let _storage_guard = self
            .storage_lifecycle_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.copy_paste_locked(paste_id, mode, update_create_time)
    }

    fn copy_paste_locked(
        &self,
        paste_id: i64,
        mode: PasteWriteMode,
        update_create_time: bool,
    ) -> Result<PasteWriteOutcome, UiError> {
        let (paste_service, runtime) = self.paste_service_and_runtime()?;
        let scope = match mode {
            PasteWriteMode::Default => PasteWriteRequestScope::Default,
            PasteWriteMode::PrimaryOnly => PasteWriteRequestScope::PrimaryOnly,
        };
        let outcome = paste_service.copy_paste(paste_id, scope, update_create_time, &runtime)?;
        Ok(PasteWriteOutcome {
            paste_id: outcome.paste_id,
            written_to_clipboard: outcome.written_to_clipboard,
            ready_to_paste: outcome.written_to_clipboard,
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
        let _storage_guard = self
            .storage_lifecycle_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let (paste_service, runtime) = self.paste_service_and_runtime()?;
        let target = match kind {
            ShortcutPasteKind::PlainText => PasteShortcutTarget::PlainText,
            ShortcutPasteKind::PrimaryType => PasteShortcutTarget::PrimaryType,
            ShortcutPasteKind::LocalLast => PasteShortcutTarget::LocalLast,
            ShortcutPasteKind::RemoteLast => PasteShortcutTarget::RemoteLast,
        };
        Ok(paste_service
            .prepare_shortcut_paste(target, &runtime)?
            .map(|outcome| PasteWriteOutcome {
                paste_id: outcome.paste_id,
                written_to_clipboard: outcome.written_to_clipboard,
                ready_to_paste: outcome.written_to_clipboard,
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
        let _storage_guard = self
            .storage_lifecycle_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let paste_service = self.paste_service()?;
        let detail = paste_service.get_paste_detail(paste_id)?;
        Ok(PasteDetailViewModel::from_paste_data(
            &detail.paste,
            detail.tag_ids,
            paste_service.asset_resolver(),
        ))
    }

    /// Marks the paste deleted (matching Kotlin `DesktopPasteMenuService.deletePasteData`),
    /// removing it from history and triggering live subscription updates.
    pub fn delete_paste(&self, paste_id: i64) -> Result<(), UiError> {
        let _storage_guard = self
            .storage_lifecycle_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Ok(self.paste_service()?.delete_paste(paste_id)?)
    }

    /// Updates a paste's user-edited display title (`extraInfo.name`) using CAS against the
    /// stored appear item (matching Kotlin `UpdatePasteItemHelper.updateName`), retrying up to
    /// 3 times if concurrent metadata writes (such as OpenGraph titles) raced with the edit.
    pub fn update_paste_title(&self, paste_id: i64, title: String) -> Result<(), UiError> {
        let _storage_guard = self
            .storage_lifecycle_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Ok(self.paste_service()?.update_paste_title(paste_id, &title)?)
    }

    /// Loads a `LOADED` text or HTML paste into a [`PasteEditSession`] for the Bubble Editor.
    pub fn load_paste_for_edit(&self, paste_id: i64) -> Result<PasteEditSession, UiError> {
        let _storage_guard = self
            .storage_lifecycle_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let paste_service = self.paste_service()?;
        editor::load_paste_for_edit(&paste_service, paste_id)
    }

    /// Saves edited plain-text content for a `Text` paste with optimistic concurrency.
    pub fn update_paste_text_content(
        &self,
        paste_id: i64,
        text: String,
        original_content_hash: String,
    ) -> Result<PasteEditOutcome, UiError> {
        let _storage_guard = self
            .storage_lifecycle_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let paste_service = self.paste_service()?;
        editor::update_paste_text_content(&paste_service, paste_id, text, &original_content_hash)
    }

    /// Saves edited rich-text content for an `Html` paste by serializing `document` to clean HTML
    /// and committing with optimistic concurrency via `PasteService::update_paste_html_content`.
    pub fn update_paste_rich_text_content(
        &self,
        paste_id: i64,
        document: RichTextDocument,
        original_content_hash: String,
    ) -> Result<PasteEditOutcome, UiError> {
        let _storage_guard = self
            .storage_lifecycle_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let paste_service = self.paste_service()?;
        editor::update_paste_rich_text_content(
            &paste_service,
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
        let _storage_guard = self
            .storage_lifecycle_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let paste_service = self.paste_service()?;
        editor::update_paste_color(
            &paste_service,
            paste_id,
            new_color_argb,
            original_color_argb,
        )
    }

    /// Materializes a `LOADED` RTF paste into `<storage>/temp/<paste_id>.rtf` (matching Kotlin
    /// `DesktopUISupport.openRtf`) and returns the file path for opening in the OS default app.
    pub fn prepare_rtf_temp_file(&self, paste_id: i64) -> Result<String, UiError> {
        let _storage_guard = self
            .storage_lifecycle_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Ok(self.paste_service()?.prepare_rtf_temp_file(paste_id)?)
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
        let (paste_service, runtime) = self.paste_service_and_runtime()?;
        Ok(paste_service
            .record_extracted_text(text, &runtime)?
            .map(|outcome| PasteWriteOutcome {
                paste_id: outcome.paste_id,
                written_to_clipboard: outcome.written_to_clipboard,
                ready_to_paste: outcome.written_to_clipboard,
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
        let _storage_guard = self
            .storage_lifecycle_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let outcome = self.copy_paste_locked(paste_id, PasteWriteMode::Default, false)?;
        let delay = undo_delay_ms.max(1_000);
        let (paste_service, runtime) = self.paste_service_and_runtime()?;
        paste_service.schedule_cut(paste_id, delay, &runtime)?;
        Ok(outcome)
    }

    /// Cancels a pending cut by atomically transitioning its `PREPARING` delayed-delete task to
    /// `SUCCESS` and restoring the paste to `LOADED` inside a single SQLite write transaction.
    ///
    /// Returns [`UiError::PasteNotFound`] if the undo window has already expired and cleanup
    /// claimed execution, so the UI never reports a false cancellation after files are deleted.
    pub fn cancel_cut(&self, paste_id: i64) -> Result<(), UiError> {
        let _storage_guard = self
            .storage_lifecycle_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Ok(self.paste_service()?.cancel_cut(paste_id)?)
    }

    /// Returns all tags ordered by `sortOrder ASC`.
    pub fn list_tags(&self) -> Result<Vec<PasteTagViewModel>, UiError> {
        let _storage_guard = self
            .storage_lifecycle_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Ok(self
            .paste_service()?
            .list_tags()?
            .into_iter()
            .map(PasteTagViewModel::from)
            .collect())
    }

    /// Creates a new tag placed at the end of the sort order.
    pub fn create_tag(&self, name: String, color: i64) -> Result<PasteTagViewModel, UiError> {
        let _storage_guard = self
            .storage_lifecycle_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Ok(PasteTagViewModel::from(
            self.paste_service()?.create_tag(&name, color)?,
        ))
    }

    /// Renames an existing tag. Rejects blank names rather than silently deleting the tag.
    pub fn rename_tag(&self, tag_id: i64, name: String) -> Result<(), UiError> {
        let _storage_guard = self
            .storage_lifecycle_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Ok(self.paste_service()?.rename_tag(tag_id, &name)?)
    }

    /// Updates a tag's ARGB color swatch.
    pub fn update_tag_color(&self, tag_id: i64, color: i64) -> Result<(), UiError> {
        let _storage_guard = self
            .storage_lifecycle_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Ok(self.paste_service()?.update_tag_color(tag_id, color)?)
    }

    /// Deletes a tag and unlinks it from all pastes.
    pub fn delete_tag(&self, tag_id: i64) -> Result<(), UiError> {
        let _storage_guard = self
            .storage_lifecycle_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Ok(self.paste_service()?.delete_tag(tag_id)?)
    }

    /// Updates tag sort order (`1..=N` in the given order).
    pub fn reorder_tags(&self, ordered_ids: Vec<i64>) -> Result<(), UiError> {
        let _storage_guard = self
            .storage_lifecycle_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Ok(self.paste_service()?.reorder_tags(&ordered_ids)?)
    }

    /// Returns the tag IDs linked to a single paste.
    pub fn get_paste_tags(&self, paste_id: i64) -> Result<Vec<i64>, UiError> {
        let _storage_guard = self
            .storage_lifecycle_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Ok(self.paste_service()?.get_paste_tags(paste_id)?)
    }

    /// Toggles the link between `paste_id` and `tag_id` inside a single write transaction,
    /// rejecting deleted/non-existent pastes or tags so orphaned links cannot be inserted.
    pub fn toggle_paste_tag(&self, paste_id: i64, tag_id: i64) -> Result<Vec<i64>, UiError> {
        let _storage_guard = self
            .storage_lifecycle_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Ok(self.paste_service()?.toggle_paste_tag(paste_id, tag_id)?)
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

    pub(super) fn paste_service_and_runtime(
        &self,
    ) -> Result<
        (
            Arc<crosspaste_app::paste::paste_service::PasteService>,
            tokio::runtime::Handle,
        ),
        UiError,
    > {
        let guard = self
            .service_host
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let host = guard.as_ref().ok_or(UiError::HostStopped)?;
        let app = host.app().ok_or(UiError::HostStopped)?;
        let runtime = host.runtime_handle().ok_or(UiError::HostStopped)?;
        Ok((app.paste_service().clone(), runtime))
    }
}
