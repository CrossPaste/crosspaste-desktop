//! The local half of Kotlin `PasteReleaseService.releaseLocalPasteData`: a collected capture
//! runs through the process plugins and its LOADING row becomes LOADED, retiring older rows of
//! the same content and queueing automatic sync to connected peers.
//!
//! Not yet: the rendering task and `CurrentPaste` (UI), which come with those features.

use std::collections::HashSet;
use std::hash::{BuildHasher, RandomState};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crosspaste_core::paste::native_formats::{
    NativeFormatEntry, encode_native_formats, native_formats_budget_for_item,
};
use crosspaste_core::paste::search_content::create_search_content;
use crosspaste_core::paste::{PasteCollection, PasteData, PasteItem, reader};
use crosspaste_storage::paste::SqlPasteDao;
use crosspaste_storage::paste::files::{clear_paste_item, get_file_paths};
use crosspaste_storage::path::UserDataPathProvider;
use tracing::{debug, info};

use crate::config::ContentTypeFlags;
use crate::ports::{LocalPasteSyncSink, OpenGraphSink};
use crate::sync::TargetSelection;

use super::plugin::process_plugin::PasteProcessPlugin;

/// Kotlin `IMAGE_DEDUP_WINDOW`: identical local images created this close together are one
/// clipboard operation that fired several events.
pub const IMAGE_DEDUP_WINDOW_MILLIS: i64 = 5_000;

const IMAGE_DEDUP_STRIPES: usize = 32;

pub struct PasteReleaseService {
    dao: Arc<SqlPasteDao>,
    user_data_path_provider: Arc<UserDataPathProvider>,
    plugins: Vec<Box<dyn PasteProcessPlugin>>,
    /// Kotlin `imageDedupMutex`, blocking: releases run on blocking threads.
    image_dedup_mutex: Vec<Mutex<()>>,
    hasher: RandomState,
    paste_sync: Option<Arc<dyn LocalPasteSyncSink>>,
    open_graph: Option<Arc<dyn OpenGraphSink>>,
}

fn files(item: &PasteItem) -> Option<&crosspaste_core::paste::FilesPasteItem> {
    match item {
        PasteItem::Files(files) | PasteItem::Images(files) => Some(files),
        _ => None,
    }
}

impl PasteReleaseService {
    pub fn new(
        dao: Arc<SqlPasteDao>,
        user_data_path_provider: Arc<UserDataPathProvider>,
        plugins: Vec<Box<dyn PasteProcessPlugin>>,
    ) -> Self {
        Self {
            dao,
            user_data_path_provider,
            plugins,
            image_dedup_mutex: (0..IMAGE_DEDUP_STRIPES).map(|_| Mutex::new(())).collect(),
            hasher: RandomState::new(),
            paste_sync: None,
            open_graph: None,
        }
    }

    pub fn with_open_graph<S: OpenGraphSink + 'static>(mut self, open_graph: Arc<S>) -> Self {
        self.open_graph = Some(open_graph);
        self
    }

    pub fn with_paste_sync<S: LocalPasteSyncSink + 'static>(mut self, sync: Arc<S>) -> Self {
        self.paste_sync = Some(sync);
        self
    }

    /// Kotlin `PasteReleaseService.createLocalPasteData`: inserts a LOADING row for a single local
    /// item attributed to `source` and immediately runs it through [`Self::release_local_paste_data`].
    ///
    /// Returns `Ok(None)` when the release pipeline discarded all items (for example, an oversized
    /// non-file item dropped by `DiscardOversizedNonFilePlugin`).
    pub fn create_local_paste_data(
        &self,
        app_instance_id: &str,
        paste_item: PasteItem,
        source: &str,
    ) -> Result<Option<i64>, crosspaste_storage::Error> {
        let paste = PasteData {
            app_instance_id: app_instance_id.to_owned(),
            paste_collection: PasteCollection {
                paste_items: vec![paste_item.clone()],
            },
            paste_type: crosspaste_core::paste::PasteType::INVALID.code,
            source: Some(source.to_owned()),
            size: 0,
            hash: String::new(),
            paste_state: crosspaste_core::paste::paste_state::LOADING,
            create_time: crosspaste_core::time::now_epoch_millis(),
            ..PasteData::default()
        };
        let id = self.dao.create_paste_data(&paste, None)?;
        self.release_local_paste_data(id, vec![paste_item], TargetSelection::AllEligible)
    }

    /// Finishes the LOADING row `id` with `items`. When the row was deleted meanwhile, the
    /// files the items copied are deleted; an empty result after the plugins deletes the row.
    /// `target_selection` expresses the strongly typed outbound sync targets;
    /// [`TargetSelection::ExcludePlatforms`] stays dispatchable even when zero LAN peers survive
    /// so future non-Apple cloud peers are never suppressed.
    pub fn release_local_paste_data(
        &self,
        id: i64,
        items: Vec<PasteItem>,
        target_selection: TargetSelection,
    ) -> Result<Option<i64>, crosspaste_storage::Error> {
        self.release_local_paste_data_with_filter(id, items, target_selection, None)
    }

    /// Like [`Self::release_local_paste_data`], optionally stripping items whose [`PasteType`] is
    /// disabled in `content_types` after process plugins finish (and cleaning up any managed
    /// files belonging to dropped items).
    pub fn release_local_paste_data_with_filter(
        &self,
        id: i64,
        items: Vec<PasteItem>,
        target_selection: TargetSelection,
        content_types: Option<ContentTypeFlags>,
    ) -> Result<Option<i64>, crosspaste_storage::Error> {
        self.release_local_paste_data_with_options(id, items, target_selection, content_types, &[])
    }

    /// Like [`Self::release_local_paste_data_with_filter`], additionally attaching allowlisted
    /// native Office/WPS/iWork clipboard formats onto the released primary item when applicable.
    pub fn release_local_paste_data_with_options(
        &self,
        id: i64,
        items: Vec<PasteItem>,
        target_selection: TargetSelection,
        content_types: Option<ContentTypeFlags>,
        native_formats: &[NativeFormatEntry],
    ) -> Result<Option<i64>, crosspaste_storage::Error> {
        let Some(paste_data) = self.dao.get_loading_paste_data(id)? else {
            self.discard_collected_items_of_deleted_row(id, &items)?;
            return Ok(None);
        };
        let coordinate = paste_data.paste_coordinate();
        let source = paste_data.source.as_deref();
        let mut items = items;
        for plugin in &self.plugins {
            items = plugin.process(&coordinate, items, source);
        }
        if let Some(filter) = content_types {
            let mut kept = Vec::with_capacity(items.len());
            for item in items {
                if filter.allows_paste_type(item.paste_type()) {
                    kept.push(item);
                } else {
                    clear_paste_item(&item, true, &self.user_data_path_provider);
                }
            }
            items = kept;
        }
        if items.is_empty() {
            self.dao.mark_delete_paste_data(id)?;
            return Ok(None);
        }

        let size = items.iter().map(PasteItem::size).sum();
        let max_non_file_bytes = self
            .plugins
            .iter()
            .filter_map(|plugin| plugin.non_file_limit_bytes())
            .min();
        // The first item is the appear item, the rest the collection.
        let mut first = items.remove(0);
        let attachable_primary = matches!(
            &first,
            PasteItem::Html(_) | PasteItem::Rtf(_) | PasteItem::Text(_)
        ) || matches!(&first, PasteItem::Images(f) if f.base_path.is_none());
        if !native_formats.is_empty() && attachable_primary {
            let budget = native_formats_budget_for_item(&first, max_non_file_bytes);
            if budget > 0
                && let Some(encoded) = encode_native_formats(native_formats, budget)
            {
                first.set_native_formats(encoded);
            }
        }
        let collection = PasteCollection { paste_items: items };
        let hash = first.hash().to_owned();
        let paste_type = first.paste_type();
        let ref_files = files(&first).filter(|f| f.base_path.is_some());

        let is_local_non_ref_image = !paste_data.remote
            && matches!(first, PasteItem::Images(_))
            && ref_files.is_none()
            && !hash.is_empty();
        let changed = if is_local_non_ref_image {
            let stripe = self.hasher.hash_one(format!("{}:{hash}", paste_type.code)) as usize
                % self.image_dedup_mutex.len();
            let _guard = self.image_dedup_mutex[stripe]
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let kept = self.dao.get_recent_same_hash_local_paste_id(
                &hash,
                paste_type.code,
                paste_data.create_time - IMAGE_DEDUP_WINDOW_MILLIS,
                paste_data.create_time + IMAGE_DEDUP_WINDOW_MILLIS,
                id,
            )?;
            if let Some(kept) = kept {
                info!(
                    "Discarding duplicate local image paste id={id}, keeping recent record id={kept}"
                );
                self.dao.discard_loaded_duplicate(
                    id,
                    &first,
                    &collection,
                    paste_type.code,
                    size,
                    &hash,
                )?;
                return Ok(Some(kept));
            }
            self.persist_loaded(&paste_data, &first, &collection, size)?
        } else {
            self.persist_loaded(&paste_data, &first, &collection, size)?
        };

        if changed {
            let has_url_item = matches!(first, PasteItem::Url(_))
                || collection
                    .paste_items
                    .iter()
                    .any(|item| matches!(item, PasteItem::Url(_)));
            if has_url_item && let Some(open_graph) = &self.open_graph {
                open_graph.enqueue_open_graph(id);
            }
            if !paste_data.remote
                && target_selection.can_dispatch()
                && let Some(sync) = &self.paste_sync
            {
                sync.enqueue_local_sync(id, target_selection);
            }
            let retired = match files(&first) {
                // Files kept in managed storage are never retired by content: another row's
                // files may be in use (Kotlin #2693).
                Some(_) if ref_files.is_none() => Vec::new(),
                Some(_) => {
                    let referenced = self.canonical_file_paths(&first);
                    self.dao
                        .mark_delete_same_hash_unless(id, paste_type.code, &hash, |row| {
                            self.owns_any_file(row, &referenced)
                        })?
                }
                None => self.dao.mark_delete_same_hash(id, paste_type.code, &hash)?,
            };
            debug!("Released paste {id}; retired the same content in tasks {retired:?}");
            return Ok(Some(id));
        }
        Ok(None)
    }

    fn persist_loaded(
        &self,
        paste_data: &PasteData,
        first: &PasteItem,
        collection: &PasteCollection,
        size: i64,
    ) -> Result<bool, crosspaste_storage::Error> {
        let search_content = create_search_content(
            paste_data.source.as_deref(),
            reader::get_search_content(first).as_deref(),
        );
        self.dao.update_paste_data_to_loaded(
            paste_data.id,
            first,
            collection,
            first.paste_type().code,
            &search_content,
            size,
            first.hash(),
        )
    }

    /// Kotlin `PasteFiles.canonicalFilePaths`: the item's files, resolved through links where
    /// they exist.
    fn canonical_file_paths(&self, item: &PasteItem) -> HashSet<PathBuf> {
        get_file_paths(item, &self.user_data_path_provider)
            .into_iter()
            .map(|path| std::fs::canonicalize(&path).unwrap_or(path))
            .collect()
    }

    /// Kotlin `ownsAnyFile`: copying a file out of managed storage (after "reveal in file
    /// manager") makes a reference to files another row owns. Deleting that owner would delete
    /// the files the new row refers to, so it is kept.
    fn owns_any_file(&self, row: &PasteData, referenced: &HashSet<PathBuf>) -> bool {
        row.paste_appear_item
            .iter()
            .chain(&row.paste_collection.paste_items)
            .filter(|item| files(item).is_some_and(|f| f.base_path.is_none()))
            .any(|item| {
                self.canonical_file_paths(item)
                    .iter()
                    .any(|path| referenced.contains(path))
            })
    }

    /// Kotlin `discardCollectedItemsOfDeletedRow`: the row was deleted while it was still being
    /// collected, so its delete task found only the placeholder items and none of the files
    /// copied since.
    fn discard_collected_items_of_deleted_row(
        &self,
        id: i64,
        items: &[PasteItem],
    ) -> Result<(), crosspaste_storage::Error> {
        if self.dao.get_no_delete_paste_data(id)?.is_some() {
            return Ok(());
        }
        for item in items {
            clear_paste_item(item, true, &self.user_data_path_provider);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crosspaste_core::app_info::AppInfo;
    use crosspaste_core::paste::{PasteData, PasteType, create, paste_state};
    use crosspaste_storage::Database;
    use crosspaste_storage::path::UserDataPathProvider;

    use super::*;
    use crate::paste::plugin::process_plugin::process_plugins;

    fn service() -> (Arc<SqlPasteDao>, PasteReleaseService) {
        service_in(std::env::temp_dir().join("crosspaste-test-unused-storage"))
    }

    fn service_in(storage_root: std::path::PathBuf) -> (Arc<SqlPasteDao>, PasteReleaseService) {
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
        let storage = Arc::new(UserDataPathProvider::new(storage_root));
        let dao = Arc::new(SqlPasteDao::new(app_info, database, storage.clone()));
        let release = PasteReleaseService::new(
            dao.clone(),
            storage.clone(),
            process_plugins(1 << 20, storage),
        );
        (dao, release)
    }

    fn loading_row(dao: &SqlPasteDao) -> i64 {
        let paste = PasteData {
            app_instance_id: "test-instance".into(),
            paste_type: PasteType::INVALID.code,
            source: Some("Notes".into()),
            paste_state: paste_state::LOADING,
            ..PasteData::default()
        };
        dao.create_paste_data(&paste, None).unwrap()
    }

    fn text(value: &str) -> PasteItem {
        PasteItem::Text(create::text(
            vec!["Unicode String".into()],
            value.into(),
            None,
        ))
    }

    #[test]
    fn a_release_loads_the_row_and_retires_the_same_content() {
        let (dao, release) = service();
        let first = loading_row(&dao);
        release
            .release_local_paste_data(first, vec![text("#FF0000")], TargetSelection::AllEligible)
            .unwrap();
        let row = dao.get_loaded_paste_data(first).unwrap().unwrap();
        // TextToColor added a color, which Sort put first.
        assert_eq!(row.paste_type(), PasteType::COLOR);
        assert_eq!(row.paste_collection.paste_items, vec![text("#FF0000")]);
        assert_eq!(row.paste_search_content.as_deref(), Some("Notes FF0000FF"));

        let second = loading_row(&dao);
        release
            .release_local_paste_data(second, vec![text("#FF0000")], TargetSelection::AllEligible)
            .unwrap();
        assert!(dao.get_loaded_paste_data(second).unwrap().is_some());
        assert!(dao.get_delete_paste_data(first).unwrap().is_some());
    }

    #[test]
    fn nothing_left_deletes_the_row_and_a_row_no_longer_loading_is_left_alone() {
        let (dao, release) = service();
        let empty = loading_row(&dao);
        release
            .release_local_paste_data(empty, vec![text("")], TargetSelection::AllEligible)
            .unwrap();
        assert!(dao.get_delete_paste_data(empty).unwrap().is_some());

        let deleted = loading_row(&dao);
        dao.mark_delete_paste_data(deleted).unwrap();
        release
            .release_local_paste_data(deleted, vec![text("late")], TargetSelection::AllEligible)
            .unwrap();
        assert!(dao.get_loaded_paste_data(deleted).unwrap().is_none());
    }

    // Ports of Kotlin `PasteReleaseServiceImageDedupTest` (without the sync and rendering tasks,
    // which come with auto-sync and the UI).

    use crosspaste_core::paste::{FileInfoTree, PasteCollection};
    use crosspaste_core::time::now_epoch_millis;
    use indexmap::IndexMap;

    fn image_item(base_path: Option<&std::path::Path>, relative: &str) -> PasteItem {
        PasteItem::Images(create::files(
            vec!["image/png".into()],
            base_path.map(|p| p.to_string_lossy().into_owned()),
            vec![relative.into()],
            IndexMap::from([(
                "a.png".to_owned(),
                FileInfoTree::File {
                    size: 10,
                    hash: "file-hash".into(),
                },
            )]),
            None,
        ))
    }

    fn managed_image() -> PasteItem {
        image_item(None, "img/a.png")
    }

    fn loaded_record(dao: &SqlPasteDao, item: PasteItem, create_time: i64, remote: bool) -> i64 {
        let paste = PasteData {
            app_instance_id: if remote {
                "remote-device"
            } else {
                "test-instance"
            }
            .into(),
            paste_type: item.paste_type().code,
            size: item.size(),
            hash: item.hash().to_owned(),
            paste_appear_item: Some(item),
            paste_collection: PasteCollection::default(),
            create_time,
            paste_state: paste_state::LOADED,
            remote,
            ..PasteData::default()
        };
        dao.create_paste_data(&paste, None).unwrap()
    }

    fn loading_record_at(dao: &SqlPasteDao, create_time: i64) -> i64 {
        let paste = PasteData {
            app_instance_id: "test-instance".into(),
            paste_type: PasteType::INVALID.code,
            create_time,
            paste_state: paste_state::LOADING,
            ..PasteData::default()
        };
        dao.create_paste_data(&paste, None).unwrap()
    }

    fn is_loaded(dao: &SqlPasteDao, id: i64) -> bool {
        dao.get_loaded_paste_data(id).unwrap().is_some()
    }

    fn is_deleted(dao: &SqlPasteDao, id: i64) -> bool {
        dao.get_delete_paste_data(id).unwrap().is_some()
    }

    #[test]
    fn a_duplicate_local_image_within_the_window_is_discarded_keeping_the_first() {
        let (dao, release) = service();
        let kept = loaded_record(&dao, managed_image(), now_epoch_millis(), false);
        let id = loading_record_at(&dao, now_epoch_millis());
        release
            .release_local_paste_data(id, vec![managed_image()], TargetSelection::AllEligible)
            .unwrap();
        let discarded = dao.get_delete_paste_data(id).unwrap().unwrap();
        let Some(PasteItem::Images(item)) = discarded.paste_appear_item else {
            panic!("the final item is stored so the delete task finds its files");
        };
        assert_eq!(item.relative_path_list, ["img/a.png"]);
        assert_eq!(discarded.hash, managed_image().hash());
        assert!(is_loaded(&dao, kept));
    }

    #[test]
    fn an_identical_image_outside_the_window_or_from_a_remote_is_kept() {
        let (dao, release) = service();
        let outside = now_epoch_millis() - IMAGE_DEDUP_WINDOW_MILLIS - 1000;
        let old = loaded_record(&dao, managed_image(), outside, false);
        let id = loading_record_at(&dao, now_epoch_millis());
        release
            .release_local_paste_data(id, vec![managed_image()], TargetSelection::AllEligible)
            .unwrap();
        assert!(is_loaded(&dao, id));
        assert!(
            is_loaded(&dao, old),
            "managed files are never retired by content"
        );

        let (dao, release) = service();
        loaded_record(&dao, managed_image(), now_epoch_millis(), true);
        let id = loading_record_at(&dao, now_epoch_millis());
        release
            .release_local_paste_data(id, vec![managed_image()], TargetSelection::AllEligible)
            .unwrap();
        assert!(is_loaded(&dao, id));
    }

    #[test]
    fn the_window_compares_record_create_times() {
        let now = now_epoch_millis();
        let (dao, release) = service();
        loaded_record(&dao, managed_image(), now - 8000, false);
        let id = loading_record_at(&dao, now - 7950);
        release
            .release_local_paste_data(id, vec![managed_image()], TargetSelection::AllEligible)
            .unwrap();
        assert!(is_deleted(&dao, id));

        let (dao, release) = service();
        loaded_record(&dao, managed_image(), now, false);
        let id = loading_record_at(&dao, now - 10_000);
        release
            .release_local_paste_data(id, vec![managed_image()], TargetSelection::AllEligible)
            .unwrap();
        assert!(is_loaded(&dao, id));
    }

    #[test]
    fn concurrent_duplicate_releases_keep_exactly_one_record() {
        let (dao, release) = service();
        let release = Arc::new(release);
        let ids = [
            loading_record_at(&dao, now_epoch_millis()),
            loading_record_at(&dao, now_epoch_millis()),
        ];
        let threads: Vec<_> = ids
            .iter()
            .map(|&id| {
                let release = release.clone();
                std::thread::spawn(move || {
                    release
                        .release_local_paste_data(
                            id,
                            vec![managed_image()],
                            TargetSelection::AllEligible,
                        )
                        .unwrap()
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
        let loaded: Vec<_> = ids.iter().filter(|&&id| is_loaded(&dao, id)).collect();
        assert_eq!(loaded.len(), 1);
    }

    #[test]
    fn a_reference_into_managed_storage_keeps_the_owner() {
        let dir = tempfile::tempdir().unwrap();
        let storage = dir.path().join("storage");
        let owned = storage.join("images/img/a.png");
        std::fs::create_dir_all(owned.parent().unwrap()).unwrap();
        std::fs::write(&owned, "png").unwrap();
        let (dao, release) = service_in(storage);
        let original = loaded_record(&dao, managed_image(), now_epoch_millis(), false);
        let id = loading_record_at(&dao, now_epoch_millis());
        release
            .release_local_paste_data(
                id,
                vec![image_item(owned.parent(), "a.png")],
                TargetSelection::AllEligible,
            )
            .unwrap();
        assert!(is_loaded(&dao, original));
        assert!(is_loaded(&dao, id));
        assert!(owned.exists());
    }

    #[test]
    fn a_reference_outside_managed_storage_retires_the_same_content() {
        let dir = tempfile::tempdir().unwrap();
        let downloads = dir.path().join("Downloads");
        std::fs::create_dir_all(&downloads).unwrap();
        std::fs::write(downloads.join("a.png"), "png").unwrap();
        let (dao, release) = service_in(dir.path().join("storage"));
        let original = loaded_record(&dao, managed_image(), now_epoch_millis(), false);
        let id = loading_record_at(&dao, now_epoch_millis());
        release
            .release_local_paste_data(
                id,
                vec![image_item(Some(&downloads), "a.png")],
                TargetSelection::AllEligible,
            )
            .unwrap();
        assert!(is_deleted(&dao, original));
    }

    #[test]
    fn files_collected_for_a_row_deleted_mid_collect_are_reclaimed() {
        let dir = tempfile::tempdir().unwrap();
        let (dao, release) = service_in(dir.path().to_path_buf());
        let id = loading_record_at(&dao, now_epoch_millis());
        dao.mark_delete_paste_data(id).unwrap();
        let copied = dir.path().join("images/img/a.png");
        std::fs::create_dir_all(copied.parent().unwrap()).unwrap();
        std::fs::write(&copied, "copied").unwrap();
        release
            .release_local_paste_data(id, vec![managed_image()], TargetSelection::AllEligible)
            .unwrap();
        assert!(
            !copied.exists(),
            "the copy made after the delete must not be orphaned"
        );
    }

    #[test]
    fn local_release_clamps_non_file_native_formats_while_keeping_images_cap() {
        use crosspaste_core::paste::native_formats::{decode_native_formats, format_ids};

        let dir = tempfile::tempdir().unwrap();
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
        let storage = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let dao = Arc::new(SqlPasteDao::new(app_info, database, storage.clone()));
        let release =
            PasteReleaseService::new(dao.clone(), storage.clone(), process_plugins(100, storage));

        let native = vec![
            NativeFormatEntry {
                id: format_ids::OFFICE_GVML.to_owned(),
                data: vec![1u8; 30],
            },
            NativeFormatEntry {
                id: format_ids::OFFICE_ART_TEXT.to_owned(),
                data: vec![2u8; 50],
            },
        ];

        // 1. 40-byte Text under 100-byte non-file cap leaves 60 bytes: 30B fits, 50B dropped.
        let text_id = loading_row(&dao);
        release
            .release_local_paste_data_with_options(
                text_id,
                vec![text(&"a".repeat(40))],
                TargetSelection::AllEligible,
                None,
                &native,
            )
            .unwrap();
        let text_row = dao.get_loaded_paste_data(text_id).unwrap().unwrap();
        assert_eq!(
            decode_native_formats(text_row.paste_appear_item.as_ref().unwrap().extra_info()),
            vec![native[0].clone()]
        );

        // 2. 100-byte Text exhausts the cap: nativeFormats omitted, Text item still stored.
        let full_text_id = loading_row(&dao);
        release
            .release_local_paste_data_with_options(
                full_text_id,
                vec![text(&"b".repeat(100))],
                TargetSelection::AllEligible,
                None,
                &native,
            )
            .unwrap();
        let full_text_row = dao.get_loaded_paste_data(full_text_id).unwrap().unwrap();
        assert!(
            full_text_row
                .paste_appear_item
                .as_ref()
                .unwrap()
                .extra_info()
                .is_none()
        );

        // 3. Managed Images primary is exempt from max_non_file_paste_size and keeps >100B native.
        let big_native = vec![NativeFormatEntry {
            id: format_ids::OFFICE_PPT_SLIDES.to_owned(),
            data: vec![3u8; 256],
        }];
        let image_id = loading_row(&dao);
        release
            .release_local_paste_data_with_options(
                image_id,
                vec![managed_image()],
                TargetSelection::AllEligible,
                None,
                &big_native,
            )
            .unwrap();
        let image_row = dao.get_loaded_paste_data(image_id).unwrap().unwrap();
        assert_eq!(
            decode_native_formats(image_row.paste_appear_item.as_ref().unwrap().extra_info()),
            big_native
        );
    }

    #[test]
    fn release_dispatches_exclude_apple_platforms_and_skips_none_or_empty_explicit() {
        struct RecordingSyncSink {
            calls: Mutex<Vec<(i64, TargetSelection)>>,
        }
        impl LocalPasteSyncSink for RecordingSyncSink {
            fn enqueue_local_sync(&self, paste_id: i64, target_selection: TargetSelection) {
                self.calls
                    .lock()
                    .unwrap()
                    .push((paste_id, target_selection));
            }
        }

        let (dao, release) = service();
        let sink = Arc::new(RecordingSyncSink {
            calls: Mutex::default(),
        });
        let release = release.with_paste_sync(sink.clone());

        // Apple Universal Clipboard exclusion MUST dispatch even when zero LAN peers are paired
        // so future non-Apple cloud peers are never suppressed.
        let apple_excluded_id = loading_row(&dao);
        release
            .release_local_paste_data(
                apple_excluded_id,
                vec![text("universal clipboard")],
                TargetSelection::exclude_apple_platforms(),
            )
            .unwrap();

        // TargetSelection::None and Explicit(empty) must NOT dispatch.
        let none_id = loading_row(&dao);
        release
            .release_local_paste_data(
                none_id,
                vec![text("rustdesk local only")],
                TargetSelection::None,
            )
            .unwrap();
        let empty_explicit_id = loading_row(&dao);
        release
            .release_local_paste_data(
                empty_explicit_id,
                vec![text("empty explicit")],
                TargetSelection::Explicit(HashSet::new()),
            )
            .unwrap();

        let recorded = sink.calls.lock().unwrap().clone();
        assert_eq!(
            recorded,
            vec![(
                apple_excluded_id,
                TargetSelection::exclude_apple_platforms()
            )]
        );
    }
}
