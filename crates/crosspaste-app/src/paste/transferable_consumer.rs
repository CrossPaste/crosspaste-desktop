//! Port of Kotlin `DesktopTransferableConsumer` (with the `TransferableConsumer` interface's
//! `preCollect` and `updatePasteData`): one capture, from what the platform read to the
//! released row. Kotlin keys the work by AWT flavor group; here each representation the
//! platform layer normalized is one group, read by the plugin that accepts it.

use std::sync::Arc;

use crosspaste_platform::pasteboard::{PasteboardContents, Representation};
use crosspaste_storage::paste::SqlPasteDao;

use super::PasteSourceContext;
use super::paste_collector::PasteCollector;
use super::paste_release_service::PasteReleaseService;
use super::plugin::type_plugin::{LoadContext, PasteTypePlugin};

pub struct TransferableConsumer {
    app_instance_id: String,
    dao: Arc<SqlPasteDao>,
    release_service: Arc<PasteReleaseService>,
    plugins: Vec<Arc<dyn PasteTypePlugin>>,
}

impl TransferableConsumer {
    pub fn new(
        app_instance_id: String,
        dao: Arc<SqlPasteDao>,
        release_service: Arc<PasteReleaseService>,
        plugins: Vec<Arc<dyn PasteTypePlugin>>,
    ) -> Self {
        Self {
            app_instance_id,
            dao,
            release_service,
            plugins,
        }
    }

    fn plugin(&self, representation: &Representation) -> Option<&dyn PasteTypePlugin> {
        self.plugins
            .iter()
            .find(|p| p.accepts(representation))
            .map(Arc::as_ref)
    }

    /// Records the contents as a paste. Blocks on the database and on HTML parsing.
    ///
    /// Returns `Ok(Some(paste_id))` when the paste was released as `LOADED`, or `Ok(None)` when
    /// nothing was captured or the row was discarded.
    pub fn consume(
        &self,
        contents: &PasteboardContents,
        source_context: PasteSourceContext,
    ) -> Result<Option<i64>, crosspaste_storage::Error> {
        let representations = &contents.representations;
        let mut collector = PasteCollector::new(
            representations.len(),
            &self.app_instance_id,
            &self.dao,
            &self.release_service,
            source_context,
        );

        for (index, representation) in representations.iter().enumerate() {
            let Some(plugin) = self.plugin(representation) else {
                continue;
            };
            if collector.need_pre_collection_item(index, plugin.name()) {
                collector.pre_collect_item(index, plugin.name(), plugin.create_pre_paste_item());
            }
        }

        let Some(id) = collector.create_pre_paste_data()? else {
            return Ok(None);
        };
        let context = LoadContext {
            paste_id: id,
            contents,
        };
        for (index, representation) in representations.iter().enumerate() {
            let Some(plugin) = self.plugin(representation) else {
                continue;
            };
            if !collector.need_update_collect_item(index, plugin.name()) {
                continue;
            }
            let Some(pre) = collector.pre_collected_item(index, plugin.name()) else {
                continue;
            };
            match plugin.load_representation(&context, pre, representation) {
                Ok(Some(item)) => collector.update_collect_item(index, plugin.name(), |_| item),
                Ok(None) => {}
                Err(error) => collector.collect_error(id, index, &error),
            }
        }
        Ok(collector.complete_collect(id))
    }
}

#[cfg(test)]
mod tests {
    use crosspaste_core::app_info::AppInfo;
    use crosspaste_core::paste::{PasteItem, PasteType, paste_state};
    use crosspaste_storage::Database;
    use crosspaste_storage::path::UserDataPathProvider;

    use super::*;
    use crate::paste::image_handler::tests::Recorder;
    use crate::paste::plugin::process_plugin::process_plugins;
    use crate::paste::plugin::type_plugin::{FilePluginDependencies, type_plugins};

    fn harness() -> (
        tempfile::TempDir,
        Arc<SqlPasteDao>,
        TransferableConsumer,
        Arc<Recorder>,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(UserDataPathProvider::new(dir.path().join("storage")));
        let database = Arc::new(Database::open_in_memory().unwrap());
        let app_info = AppInfo {
            app_instance_id: "app".into(),
            app_version: "1.0.0".into(),
            app_revision: "test".into(),
            user_name: "user".into(),
            pairing_version: None,
            max_transport_version: None,
            tls_cert_spki_sha256: None,
        };
        let dao = Arc::new(SqlPasteDao::new(app_info, database, storage.clone()));
        let release = Arc::new(PasteReleaseService::new(
            dao.clone(),
            storage.clone(),
            process_plugins(8 << 20, storage.clone()),
        ));
        let recorder = Arc::new(Recorder::default());
        let consumer = TransferableConsumer::new(
            "app".into(),
            dao.clone(),
            release,
            type_plugins(FilePluginDependencies {
                app_instance_id: "app".into(),
                max_backup_file_size: 1,
                user_data_path_provider: storage,
                image_writer: recorder.clone(),
            }),
        );
        (dir, dao, consumer, recorder)
    }

    #[test]
    fn consumes_files_and_images_and_records_copy_failures_end_to_end() {
        let (dir, dao, consumer, _) = harness();
        let src = dir.path().join("src");
        std::fs::create_dir_all(&src).unwrap();
        let pic = src.join("one.png");
        std::fs::write(&pic, b"png-bytes").unwrap();

        // Copied image file + icon image: icon is skipped, file is moved to `images/`.
        consumer
            .consume(
                &PasteboardContents {
                    representations: vec![
                        Representation::Text("one.png".into()),
                        Representation::Files(vec![pic]),
                        Representation::Image(b"icon".to_vec()),
                    ],
                },
                PasteSourceContext::default(),
            )
            .unwrap();
        let loaded = dao.get_paste_data_list(10).unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].paste_type(), PasteType::IMAGE);
        let Some(PasteItem::Images(img_files)) = &loaded[0].paste_appear_item else {
            panic!("expected image paste");
        };
        assert_eq!(img_files.identifiers, ["application/x-java-file-list"]);
        assert!(
            dir.path()
                .join("storage/images")
                .join(&img_files.relative_path_list[0])
                .is_file()
        );

        // Copied web image with single-img HTML: named from `<img src>`, HTML dropped.
        consumer
            .consume(
                &PasteboardContents {
                    representations: vec![
                        Representation::Html("<img src=\"https://example.com/a/cat.gif\">".into()),
                        Representation::Image(b"pixels".to_vec()),
                    ],
                },
                PasteSourceContext::default(),
            )
            .unwrap();
        let row = &dao.get_paste_data_list(10).unwrap()[0];
        assert_eq!(row.paste_type(), PasteType::IMAGE);
        assert!(row.paste_collection.paste_items.is_empty());

        // Missing file alone: `collect_error` marks the LOADING row deleted.
        let missing = src.join("missing.txt");
        consumer
            .consume(
                &PasteboardContents {
                    representations: vec![Representation::Files(vec![missing.clone()])],
                },
                PasteSourceContext::default(),
            )
            .unwrap();
        assert_eq!(dao.get_paste_data_list(10).unwrap().len(), 2);
        assert_eq!(
            dao.get_delete_paste_data(3).unwrap().unwrap().paste_state,
            paste_state::DELETED
        );

        // Missing file alongside text: the failed file stays a placeholder (dropped as invalid)
        // while the text still releases.
        consumer
            .consume(
                &PasteboardContents {
                    representations: vec![
                        Representation::Text("missing.txt".into()),
                        Representation::Files(vec![missing]),
                    ],
                },
                PasteSourceContext::default(),
            )
            .unwrap();
        let row = dao.get_loaded_paste_data(4).unwrap().unwrap();
        assert_eq!(row.paste_type(), PasteType::TEXT);
    }
}
