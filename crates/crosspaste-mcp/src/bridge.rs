//! Application-layer bridge for MCP server operations that extend beyond local SQLite storage.

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;

use crosspaste_core::app_info::AppInfo;
use crosspaste_platform::image::ImageWriter;
use crosspaste_storage::paste::{SqlPasteDao, SqlPasteTagDao};
use crosspaste_storage::path::UserDataPathProvider;
use crosspaste_storage::sync::SqlSyncRuntimeInfoDao;

/// Boxed future returned by [`McpAppBridge::sync_paste_to_device`].
pub type McpSyncFuture<'a> = Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>>;

/// Application-layer hooks supplied by `crosspaste-app` so `crosspaste-mcp` can trigger peer
/// delivery, background cleanup draining, OpenGraph refreshes, and live size-limit checks
/// without inverting crate dependencies.
pub trait McpAppBridge: Send + Sync {
    /// Sends one local, loaded paste to a specific connected peer device.
    fn sync_paste_to_device<'a>(
        &'a self,
        paste_id: i64,
        is_file_type: bool,
        device_id: &'a str,
    ) -> McpSyncFuture<'a>;

    /// Wakes the background delete-task drainer after a paste is soft-deleted.
    fn on_paste_deleted(&self) {}

    /// Schedules an OpenGraph preview refresh after a URL paste's URL changes.
    fn on_url_paste_edited(&self, _paste_id: i64) {}

    /// Live non-file paste payload limit in bytes (`None` skips the app-config cap).
    fn max_non_file_paste_bytes(&self) -> Option<i64> {
        None
    }

    /// Additional CrossPaste-owned directories (such as the config/key-store `user_dir` and
    /// SQLite `data_dir` when distinct from `UserDataPathProvider::storage_root`) that MCP
    /// `add_to_clipboard(file/image)` must refuse to reference.
    fn protected_paths(&self) -> Vec<PathBuf> {
        Vec::new()
    }
}

/// Dependencies required to construct [`crate::DesktopMcpServer`].
pub struct McpServerDeps {
    pub app_info: AppInfo,
    pub paste_dao: Arc<SqlPasteDao>,
    pub paste_tag_dao: Arc<SqlPasteTagDao>,
    pub sync_runtime_info_dao: Arc<SqlSyncRuntimeInfoDao>,
    pub path_provider: Arc<UserDataPathProvider>,
    pub image_writer: Arc<dyn ImageWriter>,
    pub app_bridge: Option<Arc<dyn McpAppBridge>>,
}
