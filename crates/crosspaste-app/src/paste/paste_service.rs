//! Application-layer paste, tag, clipboard-action, and storage-transfer service.
//!
//! Encapsulates `crosspaste-storage` DAOs and path resolution behind domain-oriented commands and
//! queries so presentation crates (`crosspaste-ui-core`) depend only on `crosspaste-app` rather
//! than reaching across layers into SQLite storage internals.

use std::borrow::Cow;
use std::collections::HashSet;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use crosspaste_core::paste::native_formats::strip_native_formats;
use crosspaste_core::paste::{
    PasteCoordinate, PasteData, PasteItem, PasteTag, create, paste_state,
};
use crosspaste_platform::desktop_entry::{
    parse_linux_desktop_source_name, read_desktop_file_icon_png,
};
use crosspaste_storage::paste::files::{
    external_folder_name, get_file_paths, url_rendering_file_path,
};
use crosspaste_storage::paste::{
    PasteCursor, PasteResourceInfo, PasteSearch, RawPasteSnapshot, SourceIcon, SqlPasteDao,
    SqlPasteTagDao, SwitchPinOutcome, TagLinkOutcome,
};
use crosspaste_storage::path::{AppFileType, UserDataPathProvider};
use tokio::runtime::Handle;
use tokio::sync::{Notify, watch};

use crate::clean::DelayedDeleteCoordinator;
use crate::paste::content_editor::{
    self, EditPrecondition, PasteContentPatch, PasteEditOutcome, PasteEditRequest, PasteEditTarget,
    UnifiedEditOutcome,
};
use crate::paste::export_import::{
    PasteExportOutcome, PasteExportRequest, PasteImportOutcome, export_pastes, import_pastes,
};
use crate::paste::paste_release_service::PasteReleaseService;
use crate::paste::pasteboard_service::PasteboardService;
use crate::paste::plugin::type_plugin::PasteWriteScope;
use crate::rendering::OpenGraphScheduler;
use crate::sync::cloud::CloudSyncOutboundBridge;

/// Application-layer errors raised by [`PasteService`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasteServiceError {
    Database(String),
    PasteNotFound { paste_id: i64 },
    TagNotFound { tag_id: i64 },
    InvalidInput(String),
    PasteboardUnavailable,
    ClipboardWriteFailed(String),
}

impl fmt::Display for PasteServiceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Database(msg) => write!(f, "database error: {msg}"),
            Self::PasteNotFound { paste_id } => write!(f, "paste {paste_id} was not found"),
            Self::TagNotFound { tag_id } => write!(f, "tag {tag_id} was not found"),
            Self::InvalidInput(msg) => write!(f, "invalid input: {msg}"),
            Self::PasteboardUnavailable => write!(f, "system clipboard is unavailable"),
            Self::ClipboardWriteFailed(msg) => {
                write!(f, "failed to write paste to clipboard: {msg}")
            }
        }
    }
}

impl std::error::Error for PasteServiceError {}

impl From<crosspaste_storage::Error> for PasteServiceError {
    fn from(error: crosspaste_storage::Error) -> Self {
        Self::Database(error.to_string())
    }
}

/// Application-layer facade over managed storage path/asset lookup so presentation view-model
/// builders do not depend on `crosspaste-storage` directly.
#[derive(Clone)]
pub struct PasteAssetResolver {
    paths: Arc<UserDataPathProvider>,
}

impl PasteAssetResolver {
    pub fn new(paths: Arc<UserDataPathProvider>) -> Self {
        Self { paths }
    }

    pub fn from_root(root: PathBuf) -> Self {
        Self {
            paths: Arc::new(UserDataPathProvider::new(root)),
        }
    }

    pub fn find_source_icon_path(&self, app_instance_id: &str, source: &str) -> Option<PathBuf> {
        SourceIcon::find_cached_path(&self.paths, app_instance_id, source)
    }

    pub fn cache_source_icon_if_missing(
        &self,
        app_instance_id: &str,
        source: &str,
        png_bytes: &[u8],
    ) {
        if let Some(icon) = SourceIcon::new(&self.paths, app_instance_id, source)
            && matches!(icon.is_cached(), Ok(false))
        {
            let _ = icon.store(png_bytes);
        }
    }

    pub fn resolve_file_paths(&self, item: &PasteItem) -> Vec<PathBuf> {
        get_file_paths(item, &self.paths)
    }

    pub fn url_rendering_file_path(
        &self,
        item: &PasteItem,
        coordinate: &PasteCoordinate,
    ) -> Option<PathBuf> {
        url_rendering_file_path(item, coordinate, &self.paths)
    }

    pub fn external_folder_name(&self, item: &PasteItem) -> Option<String> {
        external_folder_name(item, &self.paths)
    }

    pub fn temp_dir(&self) -> PathBuf {
        self.paths.resolve(AppFileType::Temp)
    }
}

/// Stable `(created_at_ms, id)` keyset cursor for history queries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PastePageCursor {
    pub created_at_ms: i64,
    pub id: i64,
}

impl From<PasteCursor> for PastePageCursor {
    fn from(cursor: PasteCursor) -> Self {
        Self {
            created_at_ms: cursor.created_at_ms,
            id: cursor.id,
        }
    }
}

impl From<PastePageCursor> for PasteCursor {
    fn from(cursor: PastePageCursor) -> Self {
        Self {
            created_at_ms: cursor.created_at_ms,
            id: cursor.id,
        }
    }
}

/// Structured query for a bounded history page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PastePageQuery {
    pub search_terms: Vec<String>,
    pub local: Option<bool>,
    pub paste_type_codes: Vec<i32>,
    pub include_unknown_paste_type: bool,
    pub tag_id: Option<i64>,
    pub limit: i64,
    pub after: Option<PastePageCursor>,
}

impl PastePageQuery {
    pub fn is_unfiltered_recent(&self) -> bool {
        self.search_terms.is_empty()
            && self.local.is_none()
            && self.paste_type_codes.is_empty()
            && !self.include_unknown_paste_type
            && self.tag_id.is_none()
    }
}

/// One bounded page of stored clipboard items and an optional continuation cursor.
#[derive(Debug, Clone)]
pub struct PasteDataPage {
    pub items: Vec<PasteData>,
    pub next_cursor: Option<PastePageCursor>,
}

/// Structured query for a bounded, sortable history listing (used by CLI `/cli/history`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasteHistoryQuery {
    pub search_terms: Vec<String>,
    pub paste_type_codes: Vec<i32>,
    pub tag_id: Option<i64>,
    pub sort_newest_first: bool,
    pub limit: i64,
}

/// History listing page with resolved per-paste tag presence and total count.
#[derive(Debug, Clone)]
pub struct PasteHistoryPage {
    pub items: Vec<PasteData>,
    pub tagged_paste_ids: HashSet<i64>,
    pub total: i64,
}

/// Stored paste row together with its linked tag IDs.
#[derive(Debug, Clone)]
pub struct PasteDetailRecord {
    pub paste: PasteData,
    pub tag_ids: Vec<i64>,
}

/// Controls which clipboard representations are written when copying/pasting an item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasteWriteRequestScope {
    Default,
    PrimaryOnly,
}

/// Target selection for global paste shortcuts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasteShortcutTarget {
    PlainText,
    PrimaryType,
    LocalLast,
    RemoteLast,
}

/// Result of writing a paste item to the OS clipboard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasteClipboardOutcome {
    pub paste_id: i64,
    pub written_to_clipboard: bool,
}

/// Aggregate storage counts and byte sizes across stored pastes (mirrors `PasteResourceInfo`).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct StorageStatistics {
    pub paste_count: i64,
    pub paste_size: i64,
    pub text_count: i64,
    pub text_size: i64,
    pub color_count: i64,
    pub color_size: i64,
    pub url_count: i64,
    pub url_size: i64,
    pub html_count: i64,
    pub html_size: i64,
    pub rtf_count: i64,
    pub rtf_size: i64,
    pub image_count: i64,
    pub image_size: i64,
    pub file_count: i64,
    pub file_size: i64,
}

impl From<PasteResourceInfo> for StorageStatistics {
    fn from(info: PasteResourceInfo) -> Self {
        Self {
            paste_count: info.paste_count,
            paste_size: info.paste_size,
            text_count: info.text_count,
            text_size: info.text_size,
            color_count: info.color_count,
            color_size: info.color_size,
            url_count: info.url_count,
            url_size: info.url_size,
            html_count: info.html_count,
            html_size: info.html_size,
            rtf_count: info.rtf_count,
            rtf_size: info.rtf_size,
            image_count: info.image_count,
            image_size: info.image_size,
            file_count: info.file_count,
            file_size: info.file_size,
        }
    }
}

/// Cohesive application-layer service owning paste queries, edits, tags, clipboard writes,
/// delayed-delete coordination, and archive export/import.
pub struct PasteService {
    app_instance_id: String,
    paste_dao: Arc<SqlPasteDao>,
    paste_tag_dao: Arc<SqlPasteTagDao>,
    assets: PasteAssetResolver,
    paste_release_service: Arc<PasteReleaseService>,
    pasteboard_service: Option<Arc<PasteboardService>>,
    delayed_delete: Arc<DelayedDeleteCoordinator>,
    clean_delete_drain_notifier: Arc<Notify>,
    open_graph_scheduler: Option<Arc<OpenGraphScheduler>>,
    cloud_bridge: OnceLock<Arc<dyn CloudSyncOutboundBridge>>,
}

impl PasteService {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        app_instance_id: impl Into<String>,
        paste_dao: Arc<SqlPasteDao>,
        paste_tag_dao: Arc<SqlPasteTagDao>,
        user_data_path_provider: Arc<UserDataPathProvider>,
        paste_release_service: Arc<PasteReleaseService>,
        pasteboard_service: Option<Arc<PasteboardService>>,
        delayed_delete: Arc<DelayedDeleteCoordinator>,
        clean_delete_drain_notifier: Arc<Notify>,
    ) -> Self {
        let assets = PasteAssetResolver::new(user_data_path_provider);
        Self {
            app_instance_id: app_instance_id.into(),
            paste_dao,
            paste_tag_dao,
            assets,
            paste_release_service,
            pasteboard_service,
            delayed_delete,
            clean_delete_drain_notifier,
            open_graph_scheduler: None,
            cloud_bridge: OnceLock::new(),
        }
    }

    pub fn attach_cloud_bridge(&self, cloud_bridge: Arc<dyn CloudSyncOutboundBridge>) {
        let _ = self.cloud_bridge.set(cloud_bridge);
    }

    pub fn with_open_graph_scheduler(mut self, scheduler: Arc<OpenGraphScheduler>) -> Self {
        self.open_graph_scheduler = Some(scheduler);
        self
    }

    pub fn enqueue_open_graph(&self, paste_id: i64) {
        if let Some(ref scheduler) = self.open_graph_scheduler {
            scheduler.enqueue(paste_id);
        }
    }

    pub fn notify_delete_drain(&self) {
        self.clean_delete_drain_notifier.notify_one();
    }

    pub fn has_pasteboard(&self) -> bool {
        self.pasteboard_service.is_some()
    }

    pub fn asset_resolver(&self) -> &PasteAssetResolver {
        &self.assets
    }

    pub fn query_page(&self, query: &PastePageQuery) -> Result<PasteDataPage, PasteServiceError> {
        let after = query.after.map(PasteCursor::from);
        let page = if query.is_unfiltered_recent() {
            self.paste_dao.get_paste_data_page(query.limit, after)?
        } else {
            let search = PasteSearch {
                search_terms: query.search_terms.clone(),
                local: query.local,
                paste_type_list: query.paste_type_codes.clone(),
                include_unknown_paste_type: query.include_unknown_paste_type,
                sort: true,
                tag: query.tag_id,
                limit: query.limit,
            };
            self.paste_dao.search_paste_data_page(&search, after)?
        };
        Ok(PasteDataPage {
            items: page.items,
            next_cursor: page.next_cursor.map(PastePageCursor::from),
        })
    }

    pub fn subscribe_changes(&self) -> watch::Receiver<u64> {
        self.paste_dao.subscribe_changes()
    }

    pub fn distinct_sources(&self) -> Result<Vec<String>, PasteServiceError> {
        Ok(self.paste_dao.get_distinct_sources()?)
    }

    pub fn resolve_source_icon_path(&self, source: &str) -> Option<String> {
        self.assets
            .find_source_icon_path(&self.app_instance_id, source)
            .map(|path| path.to_string_lossy().into_owned())
    }

    pub fn resolve_linux_desktop_source(&self, desktop_path: &Path) -> Option<String> {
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
        if let Some(bytes) = read_desktop_file_icon_png(desktop_path) {
            self.assets
                .cache_source_icon_if_missing(&self.app_instance_id, &app_name, &bytes);
        }
        Some(app_name)
    }

    pub fn search_history(
        &self,
        query: &PasteHistoryQuery,
    ) -> Result<PasteHistoryPage, PasteServiceError> {
        let has_search_terms = !query.search_terms.is_empty();
        let search = PasteSearch {
            search_terms: query.search_terms.clone(),
            local: None,
            paste_type_list: query.paste_type_codes.clone(),
            include_unknown_paste_type: false,
            sort: query.sort_newest_first,
            tag: query.tag_id,
            limit: query.limit,
        };
        let items = self.paste_dao.search_paste_data(&search)?;
        let ids: Vec<i64> = items.iter().map(|r| r.id).collect();
        let tagged_paste_ids = self.paste_tag_dao.get_tagged_paste_ids(&ids)?;
        let total = if has_search_terms {
            items.len() as i64
        } else {
            self.paste_dao.get_active_count()?
        };
        Ok(PasteHistoryPage {
            items,
            tagged_paste_ids,
            total,
        })
    }

    pub fn recent_pastes(&self, limit: i64) -> Result<Vec<PasteData>, PasteServiceError> {
        Ok(self.paste_dao.get_paste_data_list(limit)?)
    }

    pub fn active_paste_count(&self) -> Result<i64, PasteServiceError> {
        Ok(self.paste_dao.get_active_count()?)
    }

    pub fn get_paste(&self, paste_id: i64) -> Result<Option<PasteData>, PasteServiceError> {
        Ok(self.paste_dao.get_no_delete_paste_data(paste_id)?)
    }

    pub fn get_latest_loaded_paste_detail(
        &self,
    ) -> Result<Option<PasteDetailRecord>, PasteServiceError> {
        let Some(paste) = self.paste_dao.get_latest_loaded_paste_data()? else {
            return Ok(None);
        };
        let tag_ids = self.paste_tag_dao.get_paste_tags(paste.id)?;
        Ok(Some(PasteDetailRecord { paste, tag_ids }))
    }

    pub fn get_paste_detail(&self, paste_id: i64) -> Result<PasteDetailRecord, PasteServiceError> {
        let paste = self
            .paste_dao
            .get_no_delete_paste_data(paste_id)?
            .ok_or(PasteServiceError::PasteNotFound { paste_id })?;
        let tag_ids = self.paste_tag_dao.get_paste_tags(paste_id)?;
        Ok(PasteDetailRecord { paste, tag_ids })
    }

    pub fn get_loaded_paste(&self, paste_id: i64) -> Result<Option<PasteData>, PasteServiceError> {
        Ok(self.paste_dao.get_loaded_paste_data(paste_id)?)
    }

    /// Total byte size across all non-deleted paste records (matching Kotlin
    /// `PasteDao.getSize(true)`).
    pub fn active_paste_size_bytes(&self) -> Result<i64, PasteServiceError> {
        Ok(self.paste_dao.get_size(true)?)
    }

    pub fn insert_loaded_paste(&self, paste: &PasteData) -> Result<i64, PasteServiceError> {
        Ok(self
            .paste_dao
            .create_paste_data(paste, Some(paste_state::LOADED))?)
    }

    pub fn search_by_source(&self, source: &str) -> Result<Vec<PasteData>, PasteServiceError> {
        Ok(self.paste_dao.search_by_source(source)?)
    }

    pub fn search_by_source_snapshots(
        &self,
        source: &str,
    ) -> Result<Vec<RawPasteSnapshot>, PasteServiceError> {
        Ok(self.paste_dao.search_by_source_snapshots(source)?)
    }

    pub fn update_appear_item_if_unchanged(
        &self,
        paste: &PasteData,
        new_item: &PasteItem,
        search_content: &str,
        added_size: i64,
    ) -> Result<bool, PasteServiceError> {
        Ok(self.paste_dao.update_paste_appear_item_if_unchanged(
            paste,
            new_item,
            search_content,
            added_size,
        )?)
    }

    pub fn update_appear_item_if_unchanged_raw(
        &self,
        snapshot: &RawPasteSnapshot,
        new_item: &PasteItem,
        search_content: &str,
        added_size: i64,
    ) -> Result<bool, PasteServiceError> {
        Ok(self.paste_dao.update_paste_appear_item_if_unchanged_raw(
            snapshot,
            new_item,
            search_content,
            added_size,
        )?)
    }

    pub fn delete_paste(&self, paste_id: i64) -> Result<(), PasteServiceError> {
        let paste_before = if self.cloud_bridge.get().is_some() {
            self.paste_dao.get_no_delete_paste_data(paste_id)?
        } else {
            None
        };
        self.paste_dao.mark_delete_paste_data(paste_id)?;
        if let (Some(bridge), Some(paste)) = (self.cloud_bridge.get(), paste_before.as_ref()) {
            bridge.on_user_delete_paste(paste);
        }
        self.clean_delete_drain_notifier.notify_one();
        Ok(())
    }

    /// Atomically soft-deletes an active (`LOADING` or `LOADED`) paste and wakes the background
    /// delete-task drainer. Returns `Ok(false)` if the paste does not exist or is already deleted.
    pub fn delete_paste_if_active(&self, paste_id: i64) -> Result<bool, PasteServiceError> {
        let paste_before = if self.cloud_bridge.get().is_some() {
            self.paste_dao.get_no_delete_paste_data(paste_id)?
        } else {
            None
        };
        let deleted = self.paste_dao.mark_delete_active_paste_data(paste_id)?;
        if deleted {
            if let (Some(bridge), Some(paste)) = (self.cloud_bridge.get(), paste_before.as_ref()) {
                bridge.on_user_delete_paste(paste);
            }
            self.clean_delete_drain_notifier.notify_one();
        }
        Ok(deleted)
    }

    /// Unified guarded in-place paste editor supporting content edits (`Text`, `Html`, `Rtf`,
    /// `Url`, `Color`), title edits (`userEditName`), or both atomically with raw-JSON CAS,
    /// stale URL rendering cache cleanup, and OpenGraph preview refresh scheduling.
    pub fn edit_paste(
        &self,
        paste_id: i64,
        request: PasteEditRequest<'_>,
    ) -> Result<UnifiedEditOutcome, PasteServiceError> {
        let content_edited = request.content.is_some();
        let outcome = content_editor::apply_paste_edit(&self.paste_dao, paste_id, request)?;
        if let UnifiedEditOutcome::Updated(ref applied) = outcome {
            if content_edited {
                self.notify_cloud_content_edited(paste_id);
            }
            if applied.url_changed {
                self.enqueue_open_graph(paste_id);
            }
        }
        Ok(outcome)
    }

    pub fn update_paste_title(&self, paste_id: i64, title: &str) -> Result<(), PasteServiceError> {
        let trimmed = title.trim();
        if trimmed.is_empty() {
            return Err(PasteServiceError::InvalidInput(
                "paste title cannot be empty".into(),
            ));
        }
        for _ in 0..3 {
            match self.edit_paste(
                paste_id,
                PasteEditRequest {
                    content: None,
                    title: Some(trimmed),
                    precondition: EditPrecondition::None,
                },
            )? {
                UnifiedEditOutcome::Updated(_) => return Ok(()),
                UnifiedEditOutcome::NotFound
                | UnifiedEditOutcome::Loading(_)
                | UnifiedEditOutcome::NotEditable { .. } => {
                    return Err(PasteServiceError::PasteNotFound { paste_id });
                }
                UnifiedEditOutcome::Conflict(_) => continue,
                UnifiedEditOutcome::InvalidContent { reason } => {
                    return Err(PasteServiceError::InvalidInput(reason));
                }
            }
        }
        Err(PasteServiceError::Database(format!(
            "concurrent update prevented saving title for paste {paste_id}"
        )))
    }

    pub fn load_paste_for_edit(&self, paste_id: i64) -> Result<PasteEditTarget, PasteServiceError> {
        content_editor::load_paste_for_edit(&self.paste_dao, paste_id)
    }

    pub fn update_paste_text_content(
        &self,
        paste_id: i64,
        new_text: String,
        original_content_hash: &str,
    ) -> Result<PasteEditOutcome, PasteServiceError> {
        Ok(self
            .edit_paste(
                paste_id,
                PasteEditRequest {
                    content: Some(PasteContentPatch::Text(Cow::Owned(new_text))),
                    title: None,
                    precondition: EditPrecondition::Hash(original_content_hash),
                },
            )?
            .into())
    }

    pub fn update_paste_html_content(
        &self,
        paste_id: i64,
        new_html: String,
        plain_text_companion: String,
        original_content_hash: &str,
    ) -> Result<PasteEditOutcome, PasteServiceError> {
        Ok(self
            .edit_paste(
                paste_id,
                PasteEditRequest {
                    content: Some(PasteContentPatch::Html {
                        html: Cow::Owned(new_html),
                        plain_text_companion: Some(Cow::Owned(plain_text_companion)),
                    }),
                    title: None,
                    precondition: EditPrecondition::Hash(original_content_hash),
                },
            )?
            .into())
    }

    pub fn update_paste_color(
        &self,
        paste_id: i64,
        new_color_argb: i32,
        original_color_argb: i32,
    ) -> Result<PasteEditOutcome, PasteServiceError> {
        Ok(self
            .edit_paste(
                paste_id,
                PasteEditRequest {
                    content: Some(PasteContentPatch::ColorArgb(new_color_argb)),
                    title: None,
                    precondition: EditPrecondition::ColorArgb(original_color_argb),
                },
            )?
            .into())
    }

    fn notify_cloud_content_edited(&self, paste_id: i64) {
        if let Some(bridge) = self.cloud_bridge.get()
            && let Ok(Some(paste)) = self.paste_dao.get_no_delete_paste_data(paste_id)
        {
            bridge.on_local_paste_content_edited(&paste);
        }
    }

    pub fn prepare_rtf_temp_file(&self, paste_id: i64) -> Result<String, PasteServiceError> {
        let paste = self
            .paste_dao
            .get_loaded_paste_data(paste_id)?
            .ok_or(PasteServiceError::PasteNotFound { paste_id })?;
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
            .ok_or_else(|| {
                PasteServiceError::InvalidInput(format!("paste {paste_id} has no RTF content"))
            })?;

        let temp_dir = self.assets.temp_dir();
        std::fs::create_dir_all(&temp_dir)
            .map_err(|e| PasteServiceError::Database(e.to_string()))?;
        let temp_meta = std::fs::symlink_metadata(&temp_dir)
            .map_err(|e| PasteServiceError::Database(e.to_string()))?;
        if temp_meta.file_type().is_symlink() || !temp_meta.is_dir() {
            return Err(PasteServiceError::Database(format!(
                "refusing to write RTF temp file into non-directory: {}",
                temp_dir.display()
            )));
        }
        let file_path = temp_dir.join(format!("{paste_id}.rtf"));
        if let Ok(meta) = std::fs::symlink_metadata(&file_path)
            && (meta.file_type().is_symlink() || !meta.is_file())
        {
            return Err(PasteServiceError::Database(format!(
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
            return Err(PasteServiceError::Database(err.to_string()));
        }
        Ok(file_path.to_string_lossy().into_owned())
    }

    pub fn copy_paste(
        &self,
        paste_id: i64,
        scope: PasteWriteRequestScope,
        update_create_time: bool,
        runtime: &Handle,
    ) -> Result<PasteClipboardOutcome, PasteServiceError> {
        let mut paste = self
            .paste_dao
            .get_no_delete_paste_data(paste_id)?
            .ok_or(PasteServiceError::PasteNotFound { paste_id })?;
        if paste.is_cloud_original_pending()
            && let Some(bridge) = self.cloud_bridge.get()
        {
            paste = runtime
                .block_on(bridge.ensure_original_image_loaded(&paste))
                .ok_or_else(|| {
                    PasteServiceError::ClipboardWriteFailed(format!(
                        "failed to download original cloud image for paste {paste_id}"
                    ))
                })?;
        }
        let pasteboard = self
            .pasteboard_service
            .as_ref()
            .ok_or(PasteServiceError::PasteboardUnavailable)?;
        let write_scope = match scope {
            PasteWriteRequestScope::Default => None,
            PasteWriteRequestScope::PrimaryOnly => Some(PasteWriteScope::PrimaryCategory),
        };

        let written = runtime.block_on(pasteboard.try_write_pasteboard(&paste, true, write_scope));
        if !written {
            tracing::warn!(
                paste_id,
                ?scope,
                paste_type = paste.paste_type,
                "Failed to write paste to system clipboard"
            );
            return Err(PasteServiceError::ClipboardWriteFailed(format!(
                "paste {paste_id} could not be written to the system clipboard"
            )));
        }

        if update_create_time {
            self.paste_dao.update_create_time(paste_id)?;
        }

        tracing::debug!(
            paste_id,
            ?scope,
            update_create_time,
            paste_type = paste.paste_type,
            "Wrote paste to system clipboard"
        );
        Ok(PasteClipboardOutcome {
            paste_id,
            written_to_clipboard: true,
        })
    }

    /// Ensures full-resolution original image file(s) are downloaded locally for `paste_id` when
    /// it currently displays an inline cloud thumbnail (`cloudOriginalPending == true`).
    pub async fn ensure_cloud_original_image_loaded(
        &self,
        paste_id: i64,
    ) -> Result<Option<PasteData>, PasteServiceError> {
        let dao = self.paste_dao.clone();
        let paste = tokio::task::spawn_blocking(move || dao.get_no_delete_paste_data(paste_id))
            .await
            .map_err(|e| PasteServiceError::Database(e.to_string()))??
            .ok_or(PasteServiceError::PasteNotFound { paste_id })?;
        if !paste.is_cloud_original_pending() {
            return Ok(Some(paste));
        }
        let Some(bridge) = self.cloud_bridge.get() else {
            return Ok(None);
        };
        Ok(bridge.ensure_original_image_loaded(&paste).await)
    }

    /// Async counterpart to [`Self::copy_paste`] for Tokio HTTP/IPC handlers, avoiding nested
    /// `Handle::block_on` calls while preserving identical clipboard-write semantics.
    pub async fn copy_paste_async(
        &self,
        paste_id: i64,
        scope: PasteWriteRequestScope,
        update_create_time: bool,
    ) -> Result<PasteClipboardOutcome, PasteServiceError> {
        let dao = self.paste_dao.clone();
        let mut paste = tokio::task::spawn_blocking(move || dao.get_no_delete_paste_data(paste_id))
            .await
            .map_err(|e| PasteServiceError::Database(e.to_string()))??
            .ok_or(PasteServiceError::PasteNotFound { paste_id })?;
        if paste.is_cloud_original_pending()
            && let Some(bridge) = self.cloud_bridge.get()
        {
            paste = bridge
                .ensure_original_image_loaded(&paste)
                .await
                .ok_or_else(|| {
                    PasteServiceError::ClipboardWriteFailed(format!(
                        "failed to download original cloud image for paste {paste_id}"
                    ))
                })?;
        }
        self.copy_loaded_paste_async(&paste, scope, update_create_time)
            .await
    }

    /// Writes an already-loaded [`PasteData`] to the system clipboard and optionally bumps its
    /// `createTime`, avoiding a redundant database read when the caller already resolved the row.
    pub async fn copy_loaded_paste_async(
        &self,
        paste: &PasteData,
        scope: PasteWriteRequestScope,
        update_create_time: bool,
    ) -> Result<PasteClipboardOutcome, PasteServiceError> {
        let paste_id = paste.id;
        let pasteboard = self
            .pasteboard_service
            .as_ref()
            .ok_or(PasteServiceError::PasteboardUnavailable)?;
        let write_scope = match scope {
            PasteWriteRequestScope::Default => None,
            PasteWriteRequestScope::PrimaryOnly => Some(PasteWriteScope::PrimaryCategory),
        };

        if !pasteboard
            .try_write_pasteboard(paste, true, write_scope)
            .await
        {
            tracing::warn!(
                paste_id,
                ?scope,
                paste_type = paste.paste_type,
                "Failed to write paste to system clipboard"
            );
            return Err(PasteServiceError::ClipboardWriteFailed(format!(
                "paste {paste_id} could not be written to the system clipboard"
            )));
        }

        if update_create_time {
            let dao = self.paste_dao.clone();
            if let Err(err) = tokio::task::spawn_blocking(move || dao.update_create_time(paste_id))
                .await
                .map_err(|e| e.to_string())
                .and_then(|r| r.map_err(|e| e.to_string()))
            {
                tracing::warn!(
                    %err,
                    paste_id,
                    "Failed to bump paste createTime after writing system clipboard"
                );
            }
        }

        tracing::debug!(
            paste_id,
            ?scope,
            update_create_time,
            paste_type = paste.paste_type,
            "Wrote paste to system clipboard"
        );
        Ok(PasteClipboardOutcome {
            paste_id,
            written_to_clipboard: true,
        })
    }

    /// Persists a local paste item through `PasteReleaseService` and optionally writes it to the
    /// OS clipboard. Returns `Ok(None)` when process plugins discard the item.
    pub async fn create_local_paste_async(
        &self,
        paste_item: PasteItem,
        source: &str,
        write_to_clipboard: bool,
    ) -> Result<Option<PasteClipboardOutcome>, PasteServiceError> {
        let release = self.paste_release_service.clone();
        let app_instance_id = self.app_instance_id.clone();
        let source = source.to_owned();
        let item_for_release = paste_item.clone();
        let paste_id = tokio::task::spawn_blocking(move || {
            release.create_local_paste_data(&app_instance_id, item_for_release, &source)
        })
        .await
        .map_err(|e| PasteServiceError::Database(e.to_string()))??;
        let Some(paste_id) = paste_id else {
            return Ok(None);
        };

        let written_to_clipboard =
            if write_to_clipboard && let Some(pasteboard) = &self.pasteboard_service {
                pasteboard
                    .try_write_pasteboard_item_with_id(Some(paste_id), &paste_item, true)
                    .await
            } else {
                false
            };

        Ok(Some(PasteClipboardOutcome {
            paste_id,
            written_to_clipboard,
        }))
    }

    pub fn prepare_shortcut_paste(
        &self,
        kind: PasteShortcutTarget,
        runtime: &Handle,
    ) -> Result<Option<PasteClipboardOutcome>, PasteServiceError> {
        let Some(pasteboard) = self.pasteboard_service.as_ref() else {
            return match kind {
                PasteShortcutTarget::PlainText | PasteShortcutTarget::PrimaryType => Ok(None),
                PasteShortcutTarget::LocalLast | PasteShortcutTarget::RemoteLast => {
                    let local = matches!(kind, PasteShortcutTarget::LocalLast);
                    let has_target = !self
                        .paste_dao
                        .search_paste_data(&PasteSearch {
                            local: Some(local),
                            ..PasteSearch::new(Vec::new(), 1)
                        })?
                        .is_empty();
                    if has_target {
                        Err(PasteServiceError::PasteboardUnavailable)
                    } else {
                        Ok(None)
                    }
                }
            };
        };

        let target = match kind {
            PasteShortcutTarget::PlainText | PasteShortcutTarget::PrimaryType => {
                match runtime.block_on(pasteboard.current_paste_id()) {
                    Some(id) => self.paste_dao.get_no_delete_paste_data(id)?,
                    None => None,
                }
            }
            PasteShortcutTarget::LocalLast => self
                .paste_dao
                .search_paste_data(&PasteSearch {
                    local: Some(true),
                    ..PasteSearch::new(Vec::new(), 1)
                })?
                .into_iter()
                .next(),
            PasteShortcutTarget::RemoteLast => self
                .paste_dao
                .search_paste_data(&PasteSearch {
                    local: Some(false),
                    ..PasteSearch::new(Vec::new(), 1)
                })?
                .into_iter()
                .next(),
        };

        let Some(mut paste) = target else {
            return Ok(None);
        };

        if !matches!(kind, PasteShortcutTarget::PlainText)
            && paste.is_cloud_original_pending()
            && let Some(bridge) = self.cloud_bridge.get()
        {
            paste = runtime
                .block_on(bridge.ensure_original_image_loaded(&paste))
                .ok_or_else(|| {
                    PasteServiceError::ClipboardWriteFailed(format!(
                        "failed to download original cloud image for paste {}",
                        paste.id
                    ))
                })?;
        }

        let written = match kind {
            PasteShortcutTarget::PlainText => {
                let Some(PasteItem::Text(text_item)) = paste
                    .appear_items()
                    .find(|item| matches!(item, PasteItem::Text(_)))
                else {
                    return Ok(None);
                };
                // Plain-text paste must never replay preserved Office/WPS/iWork native formats
                // attached to a primary `PasteItem::Text`.
                let mut plain_item = text_item.clone();
                plain_item.extra_info = strip_native_formats(plain_item.extra_info.as_ref());
                runtime.block_on(pasteboard.try_write_pasteboard_item_with_id(
                    Some(paste.id),
                    &PasteItem::Text(plain_item),
                    true,
                ))
            }
            PasteShortcutTarget::PrimaryType => runtime.block_on(pasteboard.try_write_pasteboard(
                &paste,
                true,
                Some(PasteWriteScope::PrimaryCategory),
            )),
            PasteShortcutTarget::LocalLast | PasteShortcutTarget::RemoteLast => {
                runtime.block_on(pasteboard.try_write_pasteboard(&paste, true, None))
            }
        };

        if !written {
            tracing::warn!(
                ?kind,
                paste_id = paste.id,
                paste_type = paste.paste_type,
                "Failed to write shortcut paste to system clipboard"
            );
            return Err(PasteServiceError::ClipboardWriteFailed(format!(
                "paste {} could not be written to the system clipboard",
                paste.id
            )));
        }

        self.paste_dao.update_create_time(paste.id)?;

        tracing::debug!(
            ?kind,
            paste_id = paste.id,
            paste_type = paste.paste_type,
            "Prepared shortcut paste on system clipboard"
        );
        Ok(Some(PasteClipboardOutcome {
            paste_id: paste.id,
            written_to_clipboard: true,
        }))
    }

    pub fn record_extracted_text(
        &self,
        text: String,
        runtime: &Handle,
    ) -> Result<Option<PasteClipboardOutcome>, PasteServiceError> {
        if text.trim().is_empty() {
            return Ok(None);
        }
        let paste_item =
            PasteItem::Text(create::text(vec!["Unicode String".to_owned()], text, None));
        let Some(paste_id) = self.paste_release_service.create_local_paste_data(
            &self.app_instance_id,
            paste_item.clone(),
            crosspaste_core::app_info::APP_NAME,
        )?
        else {
            return Ok(None);
        };

        let written = if let Some(pasteboard) = &self.pasteboard_service {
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
        tracing::debug!(paste_id, written, "Recorded extracted text paste");
        Ok(Some(PasteClipboardOutcome {
            paste_id,
            written_to_clipboard: written,
        }))
    }

    pub fn schedule_cut(
        &self,
        paste_id: i64,
        delay_ms: i64,
        runtime: &Handle,
    ) -> Result<(), PasteServiceError> {
        self.delayed_delete
            .schedule_cut(paste_id, delay_ms, runtime)?;
        tracing::debug!(paste_id, delay_ms, "Scheduled delayed cut delete");
        Ok(())
    }

    pub fn cancel_cut(&self, paste_id: i64) -> Result<(), PasteServiceError> {
        let cancelled = self.delayed_delete.cancel_cut(paste_id)?;
        if !cancelled {
            return Err(PasteServiceError::PasteNotFound { paste_id });
        }
        tracing::debug!(paste_id, "Cancelled delayed cut delete");
        Ok(())
    }

    pub fn storage_statistics(
        &self,
        tagged_only: bool,
    ) -> Result<StorageStatistics, PasteServiceError> {
        let filter = if tagged_only { Some(true) } else { None };
        let info = self.paste_dao.get_paste_resource_info(filter)?;
        Ok(StorageStatistics::from(info))
    }

    pub fn export_pastes(
        &self,
        request: &PasteExportRequest,
        on_progress: impl FnMut(f32),
    ) -> PasteExportOutcome {
        export_pastes(&self.paste_dao, request, on_progress)
    }

    pub fn import_pastes(
        &self,
        archive_path: &Path,
        on_progress: impl FnMut(f32),
    ) -> PasteImportOutcome {
        let outcome = import_pastes(&self.paste_dao, archive_path, on_progress);
        // Reclaim any rows that failed mid-import and were marked deleted.
        self.clean_delete_drain_notifier.notify_one();
        outcome
    }

    pub fn list_tags(&self) -> Result<Vec<PasteTag>, PasteServiceError> {
        Ok(self.paste_tag_dao.get_all_tags()?)
    }

    pub fn create_tag(&self, name: &str, color: i64) -> Result<PasteTag, PasteServiceError> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(PasteServiceError::InvalidInput(
                "tag name cannot be empty".into(),
            ));
        }
        self.create_tag_validated(trimmed, color)
    }

    /// Creates a tag using the next default palette color while preserving non-blank leading or
    /// trailing whitespace verbatim (matching CLI / Kotlin `POST /cli/tags` round-trip semantics).
    pub fn create_tag_with_default_color(&self, name: &str) -> Result<PasteTag, PasteServiceError> {
        if name.trim().is_empty() {
            return Err(PasteServiceError::InvalidInput(
                "tag name cannot be empty".into(),
            ));
        }
        let next_sort = self.paste_tag_dao.get_max_sort_order()? + 1;
        let color = PasteTag::color_for(next_sort);
        self.create_tag_validated(name, color)
    }

    fn create_tag_validated(&self, name: &str, color: i64) -> Result<PasteTag, PasteServiceError> {
        let id = self.paste_tag_dao.create_paste_tag(name, color)?;
        let tag = self
            .paste_tag_dao
            .get_all_tags()?
            .into_iter()
            .find(|tag| tag.id == id)
            .unwrap_or(PasteTag {
                id,
                name: name.to_owned(),
                color,
                sort_order: 0,
            });
        Ok(tag)
    }

    pub fn rename_tag(&self, tag_id: i64, name: &str) -> Result<(), PasteServiceError> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(PasteServiceError::InvalidInput(
                "tag name cannot be empty".into(),
            ));
        }
        self.paste_tag_dao.update_paste_tag_name(tag_id, trimmed)?;
        Ok(())
    }

    pub fn update_tag_color(&self, tag_id: i64, color: i64) -> Result<(), PasteServiceError> {
        self.paste_tag_dao.update_paste_tag_color(tag_id, color)?;
        Ok(())
    }

    pub fn delete_tag(&self, tag_id: i64) -> Result<(), PasteServiceError> {
        self.paste_tag_dao.delete_paste_tag(tag_id)?;
        Ok(())
    }

    pub fn reorder_tags(&self, ordered_ids: &[i64]) -> Result<(), PasteServiceError> {
        self.paste_tag_dao
            .update_paste_tags_sort_order(ordered_ids)?;
        Ok(())
    }

    pub fn get_paste_tags(&self, paste_id: i64) -> Result<Vec<i64>, PasteServiceError> {
        Ok(self.paste_tag_dao.get_paste_tags(paste_id)?)
    }

    pub fn toggle_paste_tag(
        &self,
        paste_id: i64,
        tag_id: i64,
    ) -> Result<Vec<i64>, PasteServiceError> {
        match self
            .paste_tag_dao
            .switch_pin_paste_tag_checked(paste_id, tag_id)?
        {
            SwitchPinOutcome::Updated(tag_ids) => Ok(tag_ids),
            SwitchPinOutcome::PasteNotFound => Err(PasteServiceError::PasteNotFound { paste_id }),
            SwitchPinOutcome::TagNotFound => Err(PasteServiceError::TagNotFound { tag_id }),
        }
    }

    pub fn bind_paste_tag(
        &self,
        paste_id: i64,
        tag_id: i64,
    ) -> Result<TagLinkOutcome, PasteServiceError> {
        Ok(self
            .paste_tag_dao
            .bind_paste_tag_checked(paste_id, tag_id)?)
    }

    pub fn unbind_paste_tag(
        &self,
        paste_id: i64,
        tag_id: i64,
    ) -> Result<TagLinkOutcome, PasteServiceError> {
        Ok(self
            .paste_tag_dao
            .unbind_paste_tag_checked(paste_id, tag_id)?)
    }
}
