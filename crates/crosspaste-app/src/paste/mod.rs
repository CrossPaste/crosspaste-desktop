//! Local clipboard capture: the shared layer that turns what a platform's [`Pasteboard`] read
//! into a stored paste.
//!
//! The flow follows Kotlin's: [`PasteboardService`] monitors clipboard changes and decides
//! whether a change is recorded, [`TransferableConsumer`] gives each representation to its type
//! plugin, [`PasteCollector`] creates the LOADING row and collects the items, and
//! [`PasteReleaseService`] runs the process plugins and makes the row LOADED.
//!
//! [`Pasteboard`]: crosspaste_platform::pasteboard::Pasteboard
//! [`PasteboardService`]: pasteboard_service::PasteboardService
//! [`TransferableConsumer`]: transferable_consumer::TransferableConsumer
//! [`PasteCollector`]: paste_collector::PasteCollector
//! [`PasteReleaseService`]: paste_release_service::PasteReleaseService

pub mod capture_policy;
pub mod content_editor;
pub mod export_import;
pub mod image_handler;
pub mod paste_collector;
pub mod paste_release_service;
pub mod paste_service;
pub mod pasteboard_service;
pub mod plugin;
pub mod source_exclusion;
pub mod transferable_consumer;
pub mod transferable_producer;

#[cfg(all(test, target_os = "macos"))]
mod capture_golden_tests;

use std::collections::HashSet;

pub use crosspaste_platform::image::system_image_writer;
pub use crosspaste_platform::pasteboard::system_pasteboard;
pub use pasteboard_service::{PasteboardConfig, PasteboardService};

/// Kotlin `PasteSourceContext` for a local capture: the application the content came from and
/// the peers it should sync to (`None` = all eligible peers; `Some(empty)` = skip syncing, e.g.
/// Universal Clipboard content when only Apple peers are paired).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PasteSourceContext {
    pub source: Option<String>,
    pub remote: bool,
    pub target_app_instance_ids: Option<HashSet<String>>,
    /// Matches Kotlin `PasteSourceContext.dragAndDrop`: marks dropped file/image items with
    /// `extraInfo.syncToDownload = true` so paired peers save them to the Downloads destination.
    pub drag_and_drop: bool,
}

/// Content dropped onto a native shell window (`DragTargetContentView`) to be recorded into
/// clipboard history and synced to paired devices.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DroppedPastePayload {
    pub source: Option<String>,
    pub file_paths: Vec<std::path::PathBuf>,
    pub text: Option<String>,
    pub html: Option<String>,
    pub rtf: Option<String>,
    pub url: Option<String>,
    pub image_bytes: Option<Vec<u8>>,
}

impl DroppedPastePayload {
    pub fn into_pasteboard_contents(self) -> crosspaste_platform::pasteboard::PasteboardContents {
        use crosspaste_platform::pasteboard::{PasteboardContents, Representation};

        let mut representations = Vec::new();
        if !self.file_paths.is_empty() {
            representations.push(Representation::Files(self.file_paths));
        }
        if let Some(bytes) = self.image_bytes
            && !bytes.is_empty()
        {
            representations.push(Representation::Image(bytes));
        }
        if let Some(html) = self.html
            && !html.is_empty()
        {
            representations.push(Representation::Html(html));
        }
        if let Some(rtf) = self.rtf
            && !rtf.is_empty()
        {
            representations.push(Representation::Rtf(rtf));
        }
        if let Some(url) = self.url
            && !url.is_empty()
        {
            representations.push(Representation::Url(url));
        }
        if let Some(text) = self.text
            && !text.is_empty()
        {
            representations.push(Representation::Text(text));
        }
        PasteboardContents { representations }
    }
}

/// Bridges [`crosspaste_plugin::PluginPasteSink`] onto the desktop application's
/// [`PasteReleaseService`] and optional [`PasteboardService`].
pub struct AppPluginPasteSink {
    paste_release_service: std::sync::Arc<paste_release_service::PasteReleaseService>,
    pasteboard_service: Option<std::sync::Arc<PasteboardService>>,
}

impl AppPluginPasteSink {
    pub fn new(
        paste_release_service: std::sync::Arc<paste_release_service::PasteReleaseService>,
        pasteboard_service: Option<std::sync::Arc<PasteboardService>>,
    ) -> Self {
        Self {
            paste_release_service,
            pasteboard_service,
        }
    }
}

impl crosspaste_plugin::PluginPasteSink for AppPluginPasteSink {
    fn create_local_paste(
        &self,
        app_instance_id: &str,
        paste_item: crosspaste_core::paste::PasteItem,
        source: &str,
    ) -> Result<Option<i64>, String> {
        self.paste_release_service
            .create_local_paste_data(app_instance_id, paste_item, source)
            .map_err(|error| error.to_string())
    }

    fn write_clipboard(
        &self,
        paste_id: i64,
        paste_item: crosspaste_core::paste::PasteItem,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send + '_>> {
        Box::pin(async move {
            let Some(pasteboard) = &self.pasteboard_service else {
                return false;
            };
            pasteboard
                .try_write_pasteboard_item_with_id(Some(paste_id), &paste_item, true)
                .await
        })
    }
}

#[cfg(test)]
mod plugin_sink_tests {
    use std::sync::Arc;

    use crosspaste_core::app_info::AppInfo;
    use crosspaste_core::paste::{PasteItem, create, reader, type_ids};
    use crosspaste_plugin::PluginPasteSink;
    use crosspaste_storage::Database;
    use crosspaste_storage::paste::SqlPasteDao;
    use crosspaste_storage::path::UserDataPathProvider;

    use super::AppPluginPasteSink;
    use super::paste_release_service::PasteReleaseService;
    use super::plugin::process_plugin::process_plugins;

    #[tokio::test]
    async fn app_plugin_paste_sink_persists_within_limit_and_discards_oversized() {
        let dir = tempfile::tempdir().unwrap();
        let database = Arc::new(Database::open_in_memory().unwrap());
        let provider = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let app_info = AppInfo {
            app_instance_id: "app".to_owned(),
            app_version: "3.0.0".to_owned(),
            app_revision: "rev".to_owned(),
            user_name: "user".to_owned(),
            pairing_version: None,
            max_transport_version: None,
            tls_cert_spki_sha256: None,
        };
        let paste_dao = Arc::new(SqlPasteDao::new(app_info, database, provider.clone()));
        let release = Arc::new(PasteReleaseService::new(
            paste_dao.clone(),
            provider.clone(),
            process_plugins(8, provider),
        ));
        let sink = AppPluginPasteSink::new(release, None);

        let small = PasteItem::Text(create::text(
            vec![type_ids::UNICODE_STRING.to_owned()],
            "HELLO".to_owned(),
            None,
        ));
        let id = sink
            .create_local_paste("app", small.clone(), "CrossPaste")
            .unwrap()
            .expect("within limit should persist");
        let saved = paste_dao.get_loaded_paste_data(id).unwrap().unwrap();
        assert_eq!(saved.source.as_deref(), Some("CrossPaste"));
        assert_eq!(
            saved.paste_appear_item.as_ref().map(reader::get_summary),
            Some("HELLO".to_owned())
        );

        let oversized = PasteItem::Text(create::text(
            vec![type_ids::UNICODE_STRING.to_owned()],
            "this output is definitely larger than eight bytes".to_owned(),
            None,
        ));
        assert_eq!(
            sink.create_local_paste("app", oversized, "CrossPaste")
                .unwrap(),
            None
        );
        assert!(!sink.write_clipboard(id, small).await);
    }
}
