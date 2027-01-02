//! Port of Kotlin `PasteCollector`: the items one capture collects, per representation and
//! plugin, the LOADING row they are first stored in, and the hand-off to the release.
//!
//! A plugin that fails (a file that cannot be copied or hashed) records the error for its
//! representation (`collectError`); when every representation failed, the row is deleted
//! instead of released.

use std::collections::HashSet;

use crosspaste_core::paste::native_formats::NativeFormatEntry;
use crosspaste_core::paste::properties::SYNC_TO_DOWNLOAD;
use crosspaste_core::paste::{PasteCollection, PasteData, PasteItem, PasteType, paste_state};
use crosspaste_storage::paste::SqlPasteDao;
use indexmap::IndexMap;
use serde_json::Value;
use tracing::error;

use crate::config::ContentTypeFlags;

use super::PasteSourceContext;
use super::paste_release_service::PasteReleaseService;

pub struct PasteCollector<'a> {
    pre_collectors: Vec<IndexMap<&'static str, PasteItem>>,
    update_collectors: Vec<HashSet<&'static str>>,
    update_errors: Vec<bool>,
    app_instance_id: &'a str,
    dao: &'a SqlPasteDao,
    release_service: &'a PasteReleaseService,
    source_context: PasteSourceContext,
}

impl<'a> PasteCollector<'a> {
    pub fn new(
        item_count: usize,
        app_instance_id: &'a str,
        dao: &'a SqlPasteDao,
        release_service: &'a PasteReleaseService,
        source_context: PasteSourceContext,
    ) -> Self {
        Self {
            pre_collectors: vec![IndexMap::new(); item_count],
            update_collectors: vec![HashSet::new(); item_count],
            update_errors: vec![false; item_count],
            app_instance_id,
            dao,
            release_service,
            source_context,
        }
    }

    pub fn need_pre_collection_item(&self, item_index: usize, plugin: &'static str) -> bool {
        !self.pre_collectors[item_index].contains_key(plugin)
    }

    pub fn need_update_collect_item(&self, item_index: usize, plugin: &'static str) -> bool {
        !self.update_collectors[item_index].contains(plugin)
    }

    pub fn pre_collect_item(&mut self, item_index: usize, plugin: &'static str, item: PasteItem) {
        self.pre_collectors[item_index].insert(plugin, item);
    }

    pub fn pre_collected_item(
        &self,
        item_index: usize,
        plugin: &'static str,
    ) -> Option<&PasteItem> {
        self.pre_collectors[item_index].get(plugin)
    }

    /// Replaces a pre-collected item; nothing happens when none was collected.
    pub fn update_collect_item(
        &mut self,
        item_index: usize,
        plugin: &'static str,
        update: impl FnOnce(&PasteItem) -> PasteItem,
    ) {
        if let Some(item) = self.pre_collectors[item_index].get_mut(plugin) {
            self.update_collectors[item_index].insert(plugin);
            *item = update(item);
        }
    }

    /// Kotlin `collectError`: the representation at `item_index` failed to load.
    pub fn collect_error(&mut self, paste_id: i64, item_index: usize, error: &std::io::Error) {
        error!("Failed to collect item {item_index} of pasteId {paste_id}: {error}");
        self.update_errors[item_index] = true;
    }

    fn items(&self) -> Vec<PasteItem> {
        self.pre_collectors
            .iter()
            .flat_map(|collector| collector.values().cloned())
            .collect()
    }

    /// The LOADING row of the placeholders, or `None` when nothing was collected.
    pub fn create_pre_paste_data(&self) -> Result<Option<i64>, crosspaste_storage::Error> {
        if self.pre_collectors.iter().all(IndexMap::is_empty) {
            return Ok(None);
        }
        let paste_data = PasteData {
            app_instance_id: self.app_instance_id.to_owned(),
            paste_collection: PasteCollection {
                paste_items: self.items(),
            },
            paste_type: PasteType::INVALID.code,
            source: self.source_context.source.clone(),
            size: 0,
            hash: String::new(),
            paste_state: paste_state::LOADING,
            remote: self.source_context.remote,
            ..PasteData::default()
        };
        self.dao.create_paste_data(&paste_data, None).map(Some)
    }

    /// Releases the collected items, or deletes the row when nothing was collected, every
    /// collected representation failed, or the release failed.
    ///
    /// Returns `Some(id)` when the paste was released as `LOADED`, or `None` when it was deleted
    /// or discarded as a duplicate.
    pub fn complete_collect(&self, id: i64) -> Option<i64> {
        self.complete_collect_with_filter(id, None)
    }

    /// Like [`Self::complete_collect`], forwarding an optional per-type local recording filter
    /// to [`PasteReleaseService::release_local_paste_data_with_filter`].
    pub fn complete_collect_with_filter(
        &self,
        id: i64,
        content_types: Option<ContentTypeFlags>,
    ) -> Option<i64> {
        self.complete_collect_with_native_formats(id, content_types, &[])
    }

    /// Like [`Self::complete_collect_with_filter`], also attaching captured allowlisted native
    /// Office/WPS/iWork clipboard formats onto the released primary item.
    pub fn complete_collect_with_native_formats(
        &self,
        id: i64,
        content_types: Option<ContentTypeFlags>,
        native_formats: &[NativeFormatEntry],
    ) -> Option<i64> {
        let mut active =
            (0..self.pre_collectors.len()).filter(|&i| !self.pre_collectors[i].is_empty());
        let none_active = active.clone().next().is_none();
        if none_active || active.all(|i| self.update_errors[i]) {
            self.mark_delete_paste_data(id);
            return None;
        }
        let mut items = self.items();
        if self.source_context.drag_and_drop {
            for item in &mut items {
                if let PasteItem::Files(files) | PasteItem::Images(files) = item {
                    let extra = files.extra_info.get_or_insert_with(Default::default);
                    extra.insert(SYNC_TO_DOWNLOAD.to_owned(), Value::Bool(true));
                }
            }
        }
        match self.release_service.release_local_paste_data_with_options(
            id,
            items,
            self.source_context.target_selection.clone(),
            content_types,
            native_formats,
        ) {
            Ok(released_id) => released_id,
            Err(e) => {
                error!("Failed to complete paste {id}: {e}");
                self.mark_delete_paste_data(id);
                None
            }
        }
    }

    fn mark_delete_paste_data(&self, id: i64) {
        if let Err(e) = self.dao.mark_delete_paste_data(id) {
            error!("Failed to mark delete paste {id}: {e}");
        }
    }
}

/// Ports of Kotlin `PasteCollectorTest`, against an in-memory database instead of mocks. The
/// "release throws" case is not ported: the release only fails when the database does, and the
/// delete that follows would fail with it.
#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crosspaste_core::app_info::AppInfo;
    use crosspaste_core::paste::create;
    use crosspaste_storage::Database;
    use crosspaste_storage::path::UserDataPathProvider;

    use super::*;

    const PLUGIN: &str = "TestPasteTypePlugin";

    struct Fixture {
        dao: Arc<SqlPasteDao>,
        release: PasteReleaseService,
    }

    fn fixture() -> Fixture {
        let database = Arc::new(Database::open_in_memory().unwrap());
        let app_info = AppInfo {
            app_instance_id: "test-instance".into(),
            app_version: "1.0.0".into(),
            app_revision: "abc".into(),
            user_name: "testUser".into(),
            pairing_version: None,
            max_transport_version: None,
            tls_cert_spki_sha256: None,
        };
        let storage = Arc::new(UserDataPathProvider::new(
            std::env::temp_dir().join("crosspaste-test-unused-storage"),
        ));
        let dao = Arc::new(SqlPasteDao::new(app_info, database, storage.clone()));
        let release = PasteReleaseService::new(dao.clone(), storage, Vec::new());
        Fixture { dao, release }
    }

    fn collector<'a>(fixture: &'a Fixture, count: usize) -> PasteCollector<'a> {
        PasteCollector::new(
            count,
            "test-instance",
            &fixture.dao,
            &fixture.release,
            PasteSourceContext::default(),
        )
    }

    fn text(value: &str) -> PasteItem {
        PasteItem::Text(create::text(Vec::new(), value.into(), None))
    }

    fn state(fixture: &Fixture, id: i64) -> Option<i32> {
        fixture
            .dao
            .get_delete_paste_data(id)
            .unwrap()
            .map(|p| p.paste_state)
            .or_else(|| {
                fixture
                    .dao
                    .get_no_delete_paste_data(id)
                    .unwrap()
                    .map(|p| p.paste_state)
            })
    }

    #[test]
    fn pre_collection_is_tracked_per_index_and_plugin() {
        let fixture = fixture();
        let mut collector = collector(&fixture, 3);
        assert!(collector.need_pre_collection_item(0, PLUGIN));
        collector.pre_collect_item(1, PLUGIN, text("item2"));
        assert!(collector.need_pre_collection_item(0, PLUGIN));
        assert!(!collector.need_pre_collection_item(1, PLUGIN));
        assert!(collector.need_pre_collection_item(2, PLUGIN));
    }

    #[test]
    fn an_update_applies_to_a_pre_collected_item_only() {
        let fixture = fixture();
        let mut collector = collector(&fixture, 1);
        assert!(collector.need_update_collect_item(0, PLUGIN));
        collector.update_collect_item(0, PLUGIN, |item| item.clone());
        assert!(collector.need_update_collect_item(0, PLUGIN));
        collector.pre_collect_item(0, PLUGIN, text("original"));
        collector.update_collect_item(0, PLUGIN, |_| text("updated"));
        assert!(!collector.need_update_collect_item(0, PLUGIN));
        assert_eq!(collector.items(), vec![text("updated")]);
    }

    #[test]
    fn the_loading_row_exists_only_with_items() {
        let fixture = fixture();
        assert_eq!(
            collector(&fixture, 1).create_pre_paste_data().unwrap(),
            None
        );
        let mut collector = PasteCollector::new(
            1,
            "test-instance",
            &fixture.dao,
            &fixture.release,
            PasteSourceContext {
                source: Some("source".into()),
                remote: false,
                target_selection: crate::sync::TargetSelection::AllEligible,
                drag_and_drop: false,
            },
        );
        collector.pre_collect_item(0, PLUGIN, text("test"));
        let id = collector.create_pre_paste_data().unwrap().unwrap();
        let row = fixture.dao.get_loading_paste_data(id).unwrap().unwrap();
        assert_eq!(row.source.as_deref(), Some("source"));
        assert_eq!(row.paste_type, PasteType::INVALID.code);
    }

    #[test]
    fn completing_without_items_deletes_the_row() {
        let fixture = fixture();
        let mut seed = collector(&fixture, 1);
        seed.pre_collect_item(0, PLUGIN, text("test"));
        let id = seed.create_pre_paste_data().unwrap().unwrap();
        collector(&fixture, 1).complete_collect(id);
        assert_eq!(state(&fixture, id), Some(paste_state::DELETED));
    }

    #[test]
    fn completing_when_every_item_failed_deletes_the_row() {
        let fixture = fixture();
        let mut collector = collector(&fixture, 2);
        collector.pre_collect_item(0, PLUGIN, text("test0"));
        collector.pre_collect_item(1, PLUGIN, text("test1"));
        let id = collector.create_pre_paste_data().unwrap().unwrap();
        let error = std::io::Error::other("boom");
        collector.collect_error(id, 0, &error);
        collector.collect_error(id, 1, &error);
        collector.complete_collect(id);
        assert_eq!(state(&fixture, id), Some(paste_state::DELETED));
    }

    #[test]
    fn completing_when_some_items_failed_releases_the_rest() {
        let fixture = fixture();
        let mut collector = collector(&fixture, 2);
        collector.pre_collect_item(0, PLUGIN, text("test0"));
        collector.pre_collect_item(1, PLUGIN, text("test1"));
        let id = collector.create_pre_paste_data().unwrap().unwrap();
        collector.collect_error(id, 0, &std::io::Error::other("boom"));
        collector.complete_collect(id);
        assert_eq!(state(&fixture, id), Some(paste_state::LOADED));
    }

    #[test]
    fn completing_with_items_releases_them() {
        let fixture = fixture();
        let mut collector = collector(&fixture, 2);
        collector.pre_collect_item(0, PLUGIN, text("test0"));
        collector.pre_collect_item(1, PLUGIN, text("test1"));
        let id = collector.create_pre_paste_data().unwrap().unwrap();
        collector.complete_collect(id);
        let row = fixture.dao.get_loaded_paste_data(id).unwrap().unwrap();
        assert_eq!(row.paste_appear_item, Some(text("test0")));
        assert_eq!(row.paste_collection.paste_items, vec![text("test1")]);
    }

    #[test]
    fn drag_and_drop_sets_sync_to_download_on_files_and_images_only() {
        let fixture = fixture();
        let make_files = || {
            PasteItem::Files(create::files(
                vec!["files".into()],
                None,
                vec!["test-instance/2026-11-26/1/a.txt".into()],
                IndexMap::new(),
                None,
            ))
        };
        let make_images = || {
            PasteItem::Images(create::files(
                vec!["images".into()],
                None,
                vec!["test-instance/2026-11-26/1/a.png".into()],
                IndexMap::new(),
                None,
            ))
        };

        // 1. Drag-and-drop sets `syncToDownload = true` on Files & Images, leaving Text untouched.
        let mut dropped = PasteCollector::new(
            3,
            "test-instance",
            &fixture.dao,
            &fixture.release,
            PasteSourceContext {
                source: Some("Finder".into()),
                remote: false,
                target_selection: crate::sync::TargetSelection::AllEligible,
                drag_and_drop: true,
            },
        );
        dropped.pre_collect_item(0, PLUGIN, make_files());
        dropped.pre_collect_item(1, PLUGIN, make_images());
        dropped.pre_collect_item(2, PLUGIN, text("note"));
        let drop_id = dropped.create_pre_paste_data().unwrap().unwrap();
        dropped.complete_collect(drop_id);

        let drop_row = fixture.dao.get_loaded_paste_data(drop_id).unwrap().unwrap();
        let PasteItem::Files(files) = drop_row.paste_appear_item.as_ref().unwrap() else {
            panic!("expected Files appear item");
        };
        assert_eq!(
            files
                .extra_info
                .as_ref()
                .and_then(|m| m.get(SYNC_TO_DOWNLOAD)),
            Some(&Value::Bool(true))
        );
        let PasteItem::Images(ref images) = drop_row.paste_collection.paste_items[0] else {
            panic!("expected Images collection item");
        };
        assert_eq!(
            images
                .extra_info
                .as_ref()
                .and_then(|m| m.get(SYNC_TO_DOWNLOAD)),
            Some(&Value::Bool(true))
        );
        let PasteItem::Text(ref txt) = drop_row.paste_collection.paste_items[1] else {
            panic!("expected Text collection item");
        };
        assert!(txt.extra_info.is_none());

        // 2. Ordinary clipboard capture does NOT set `syncToDownload`.
        let mut normal = collector(&fixture, 1);
        normal.pre_collect_item(0, PLUGIN, make_files());
        let normal_id = normal.create_pre_paste_data().unwrap().unwrap();
        normal.complete_collect(normal_id);
        let normal_row = fixture
            .dao
            .get_loaded_paste_data(normal_id)
            .unwrap()
            .unwrap();
        let PasteItem::Files(normal_files) = normal_row.paste_appear_item.as_ref().unwrap() else {
            panic!("expected Files appear item");
        };
        assert!(
            normal_files
                .extra_info
                .as_ref()
                .and_then(|m| m.get(SYNC_TO_DOWNLOAD))
                .is_none()
        );
    }
}
