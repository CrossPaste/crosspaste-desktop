//! Port of Kotlin `DesktopTransferableProducer`: turns a stored [`PasteItem`] or [`PasteData`]
//! back into [`PasteboardContents`] for the platform clipboard, honoring [`PasteWriteScope`] and
//! writing items in reverse order so the primary item lands last and wins on any shared
//! representation.

use std::collections::HashMap;
use std::sync::Arc;

use crosspaste_core::paste::{PasteData, PasteItem, PasteType};
use crosspaste_platform::pasteboard::PasteboardContents;

use super::plugin::type_plugin::{PasteTypePlugin, PasteWriteScope, PasteboardWriteBuilder};

/// The clipboard payload produced for a write, paired with the `local_only` marker flag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasteboardWrite {
    pub contents: PasteboardContents,
    pub local_only: bool,
}

/// The two categories a paste write keeps apart: files (including images), and everything else.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Category {
    Files,
    Content,
}

fn category(item: &PasteItem) -> Category {
    match item {
        PasteItem::Files(_) | PasteItem::Images(_) => Category::Files,
        _ => Category::Content,
    }
}

pub struct TransferableProducer {
    plugins: HashMap<PasteType, Arc<dyn PasteTypePlugin>>,
}

impl TransferableProducer {
    pub fn new(plugins: Vec<Arc<dyn PasteTypePlugin>>) -> Self {
        let plugins = plugins
            .into_iter()
            .map(|plugin| (plugin.paste_type(), plugin))
            .collect();
        Self { plugins }
    }

    /// Produces a clipboard write for a single item (always in
    /// [`PasteWriteScope::PrimaryCategory`], as in Kotlin).
    #[allow(dead_code)] // Used by single-item clipboard writes once the UI is wired.
    pub fn produce_item(&self, item: &PasteItem, local_only: bool) -> Option<PasteboardWrite> {
        let mut builder = PasteboardWriteBuilder::default();
        if let Some(plugin) = self.plugins.get(&item.paste_type()) {
            plugin.build_transferable(item, PasteWriteScope::PrimaryCategory, &mut builder);
        }
        if builder.is_empty() {
            None
        } else {
            Some(PasteboardWrite {
                contents: builder.build(),
                local_only,
            })
        }
    }

    /// Produces a clipboard write for a paste, filtering by `scope` and applying items in reverse
    /// order so the primary item's representations take precedence.
    pub fn produce_paste(
        &self,
        paste: &PasteData,
        local_only: bool,
        scope: PasteWriteScope,
    ) -> Option<PasteboardWrite> {
        let appear_items: Vec<&PasteItem> = paste.appear_items().collect();
        let primary = *appear_items.first()?;
        let primary_category = category(primary);

        let items_to_write: Vec<&PasteItem> = match scope {
            PasteWriteScope::PrimaryCategory => appear_items
                .into_iter()
                .filter(|item| category(item) == primary_category)
                .collect(),
            PasteWriteScope::All => appear_items,
        };

        // Written in reverse so the primary item lands last: when two items put a value under
        // the same representation, the primary item's is the one that stays.
        let mut builder = PasteboardWriteBuilder::default();
        for item in items_to_write.into_iter().rev() {
            if let Some(plugin) = self.plugins.get(&item.paste_type()) {
                plugin.build_transferable(item, scope, &mut builder);
            }
        }

        if builder.is_empty() {
            None
        } else {
            Some(PasteboardWrite {
                contents: builder.build(),
                local_only,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Mutex;

    use crosspaste_core::paste::{PasteCollection, create, paste_state};
    use crosspaste_platform::pasteboard::Representation;
    use crosspaste_storage::path::UserDataPathProvider;
    use indexmap::IndexMap;

    use super::*;
    use crate::paste::image_handler::tests::Recorder as ImageRecorder;
    use crate::paste::plugin::type_plugin::{
        DesktopUrlTypePlugin, FilePluginDependencies, LoadContext, LoadResult, type_plugins,
    };

    #[derive(Debug, PartialEq, Eq)]
    struct Call {
        paste_type: PasteType,
        scope: PasteWriteScope,
    }

    struct RecordingPlugin {
        paste_type: PasteType,
        calls: Arc<Mutex<Vec<Call>>>,
    }

    impl PasteTypePlugin for RecordingPlugin {
        fn name(&self) -> &'static str {
            "RecordingPlugin"
        }

        fn paste_type(&self) -> PasteType {
            self.paste_type
        }

        fn accepts(&self, _: &Representation) -> bool {
            false
        }

        fn create_pre_paste_item(&self) -> PasteItem {
            unreachable!()
        }

        fn load_representation(
            &self,
            _: &LoadContext<'_>,
            _: &PasteItem,
            _: &Representation,
        ) -> LoadResult {
            unreachable!()
        }

        fn build_transferable(
            &self,
            item: &PasteItem,
            scope: PasteWriteScope,
            builder: &mut PasteboardWriteBuilder,
        ) {
            self.calls.lock().unwrap().push(Call {
                paste_type: item.paste_type(),
                scope,
            });
            builder.set_text(item.hash().to_owned());
            match self.paste_type {
                PasteType::URL => builder.set_url(item.hash().to_owned()),
                PasteType::FILE => builder.set_files(vec![PathBuf::from(item.hash())]),
                _ => {}
            }
        }
    }

    fn paste_data(appear: Option<PasteItem>, others: Vec<PasteItem>) -> PasteData {
        let paste_type = appear
            .as_ref()
            .or_else(|| others.first())
            .map_or(PasteType::TEXT.code, |item| item.paste_type().code);
        PasteData {
            id: 1,
            app_instance_id: "test-instance".into(),
            paste_appear_item: appear,
            paste_collection: PasteCollection {
                paste_items: others,
            },
            paste_type,
            paste_state: paste_state::LOADED,
            ..PasteData::default()
        }
    }

    fn text_item(text: &str) -> PasteItem {
        PasteItem::Text(create::text(
            vec!["Unicode String".into()],
            text.into(),
            None,
        ))
    }

    fn url_item(url: &str) -> PasteItem {
        PasteItem::Url(create::url(
            vec!["application/x-java-url".into()],
            url,
            None,
        ))
    }

    fn files_item(base_path: Option<String>, relative_paths: Vec<String>) -> PasteItem {
        PasteItem::Files(create::files(
            vec!["application/x-java-file-list".into()],
            base_path,
            relative_paths,
            IndexMap::new(),
            None,
        ))
    }

    fn images_item(base_path: Option<String>, relative_paths: Vec<String>) -> PasteItem {
        PasteItem::Images(create::files(
            vec!["image/x-java-image".into()],
            base_path,
            relative_paths,
            IndexMap::new(),
            None,
        ))
    }

    fn recording_producer() -> (TransferableProducer, Arc<Mutex<Vec<Call>>>) {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let plugins: Vec<Arc<dyn PasteTypePlugin>> =
            [PasteType::TEXT, PasteType::URL, PasteType::FILE]
                .into_iter()
                .map(|paste_type| {
                    Arc::new(RecordingPlugin {
                        paste_type,
                        calls: calls.clone(),
                    }) as Arc<dyn PasteTypePlugin>
                })
                .collect();
        (TransferableProducer::new(plugins), calls)
    }

    // ---- Ports of Kotlin DesktopTransferableProducerTest ----

    #[test]
    fn primary_category_writes_every_item_of_primary_category_primary_item_last() {
        let (producer, calls) = recording_producer();
        let text = text_item("hello");
        let url = url_item("https://example.com");
        let paste = paste_data(Some(text.clone()), vec![url.clone()]);

        let write = producer
            .produce_paste(&paste, false, PasteWriteScope::PrimaryCategory)
            .unwrap();
        assert_eq!(
            *calls.lock().unwrap(),
            vec![
                Call {
                    paste_type: PasteType::URL,
                    scope: PasteWriteScope::PrimaryCategory,
                },
                Call {
                    paste_type: PasteType::TEXT,
                    scope: PasteWriteScope::PrimaryCategory,
                },
            ]
        );
        assert!(
            write
                .contents
                .representations
                .contains(&Representation::Text(text.hash().to_owned()))
        );
        assert!(
            write
                .contents
                .representations
                .contains(&Representation::Url(url.hash().to_owned()))
        );
    }

    #[test]
    fn primary_category_drops_non_file_items_when_primary_is_file() {
        let (producer, calls) = recording_producer();
        let files = files_item(None, vec!["a.txt".into()]);
        let text = text_item("hello");
        let paste = paste_data(Some(files), vec![text]);

        let write = producer
            .produce_paste(&paste, false, PasteWriteScope::PrimaryCategory)
            .unwrap();
        assert_eq!(
            *calls.lock().unwrap(),
            vec![Call {
                paste_type: PasteType::FILE,
                scope: PasteWriteScope::PrimaryCategory,
            }]
        );
        assert!(
            write
                .contents
                .representations
                .iter()
                .any(|r| matches!(r, Representation::Files(_)))
        );
    }

    #[test]
    fn primary_category_drops_file_items_when_primary_is_not_file() {
        let (producer, calls) = recording_producer();
        let text = text_item("hello");
        let files = files_item(None, vec!["a.txt".into()]);
        let paste = paste_data(Some(text), vec![files]);

        let write = producer
            .produce_paste(&paste, false, PasteWriteScope::PrimaryCategory)
            .unwrap();
        assert_eq!(
            *calls.lock().unwrap(),
            vec![Call {
                paste_type: PasteType::TEXT,
                scope: PasteWriteScope::PrimaryCategory,
            }]
        );
        assert!(!write.contents.has_files());
    }

    #[test]
    fn all_writes_every_item_primary_item_last() {
        let (producer, calls) = recording_producer();
        let files = files_item(None, vec!["a.txt".into()]);
        let text = text_item("hello");
        let paste = paste_data(Some(files.clone()), vec![text]);

        let write = producer
            .produce_paste(&paste, false, PasteWriteScope::All)
            .unwrap();
        assert_eq!(
            *calls.lock().unwrap(),
            vec![
                Call {
                    paste_type: PasteType::TEXT,
                    scope: PasteWriteScope::All,
                },
                Call {
                    paste_type: PasteType::FILE,
                    scope: PasteWriteScope::All,
                },
            ]
        );
        assert!(
            write
                .contents
                .representations
                .contains(&Representation::Text(files.hash().to_owned()))
        );
    }

    #[test]
    fn local_only_flag_is_preserved_and_missing_plugins_or_items_return_none() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let text_only = TransferableProducer::new(vec![Arc::new(RecordingPlugin {
            paste_type: PasteType::TEXT,
            calls: calls.clone(),
        })]);

        let text = text_item("hello");
        let files = files_item(None, vec!["a.txt".into()]);

        assert!(
            text_only
                .produce_paste(
                    &paste_data(Some(text.clone()), vec![]),
                    true,
                    PasteWriteScope::PrimaryCategory
                )
                .unwrap()
                .local_only
        );
        assert!(
            !text_only
                .produce_paste(
                    &paste_data(Some(text.clone()), vec![]),
                    false,
                    PasteWriteScope::PrimaryCategory
                )
                .unwrap()
                .local_only
        );
        assert!(
            text_only
                .produce_paste(
                    &paste_data(Some(files.clone()), vec![]),
                    true,
                    PasteWriteScope::PrimaryCategory
                )
                .is_none()
        );
        assert!(
            text_only
                .produce_paste(
                    &paste_data(None, vec![]),
                    false,
                    PasteWriteScope::PrimaryCategory
                )
                .is_none()
        );
        assert!(text_only.produce_item(&files, false).is_none());

        let single = text_only.produce_item(&text, true).unwrap();
        assert!(single.local_only);
    }

    // ---- Ports of Kotlin DesktopUrlTypePluginTest, DesktopFilesTypePluginTest (macOS
    // representations; text/uri-list and gnome-copied-files belong to Linux), and
    // DesktopImageTypePluginTest ----

    #[test]
    fn url_plugin_offers_plain_text_fallback_without_overwriting_existing_text() {
        let plugin = DesktopUrlTypePlugin;
        let url = url_item("https://example.com/a?b=1");

        let mut builder = PasteboardWriteBuilder::default();
        plugin.build_transferable(&url, PasteWriteScope::PrimaryCategory, &mut builder);
        let contents = builder.build();
        assert_eq!(
            contents.representations,
            vec![
                Representation::Text("https://example.com/a?b=1".into()),
                Representation::Url("https://example.com/a?b=1".into()),
            ]
        );

        let mut builder = PasteboardWriteBuilder::default();
        builder.set_text("shared text".into());
        plugin.build_transferable(&url, PasteWriteScope::All, &mut builder);
        let contents = builder.build();
        assert_eq!(
            contents.representations,
            vec![
                Representation::Text("shared text".into()),
                Representation::Url("https://example.com/a?b=1".into()),
            ]
        );
    }

    #[test]
    fn files_and_images_plugins_honor_scope_and_encode_single_image() {
        let dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let file = dir.path().join("test.txt");
        let image = dir.path().join("pic.png");
        std::fs::write(&file, b"hello").unwrap();
        std::fs::write(&image, b"png-bytes").unwrap();

        let producer = TransferableProducer::new(type_plugins(FilePluginDependencies {
            app_instance_id: "test-instance".into(),
            max_backup_file_size: 32,
            user_data_path_provider: storage,
            image_writer: Arc::new(ImageRecorder::default()),
        }));

        let single_file = files_item(
            Some(dir.path().to_string_lossy().into_owned()),
            vec!["test.txt".into()],
        );
        let primary_files = producer
            .produce_paste(
                &paste_data(Some(single_file.clone()), vec![]),
                true,
                PasteWriteScope::PrimaryCategory,
            )
            .unwrap();
        assert_eq!(
            primary_files.contents.representations,
            vec![Representation::Files(vec![file.clone()])]
        );

        let all_files = producer
            .produce_paste(
                &paste_data(Some(single_file), vec![]),
                true,
                PasteWriteScope::All,
            )
            .unwrap();
        assert!(
            all_files
                .contents
                .representations
                .contains(&Representation::Files(vec![file.clone()]))
        );
        assert!(
            all_files
                .contents
                .representations
                .contains(&Representation::Text("test.txt".into()))
        );
        assert!(
            all_files
                .contents
                .representations
                .iter()
                .any(|r| matches!(r, Representation::Url(u) if u.starts_with("file://")))
        );

        let single_image = images_item(
            Some(dir.path().to_string_lossy().into_owned()),
            vec!["pic.png".into()],
        );
        let written_image = producer
            .produce_paste(
                &paste_data(Some(single_image), vec![]),
                true,
                PasteWriteScope::PrimaryCategory,
            )
            .unwrap();
        assert_eq!(
            written_image.contents.representations,
            vec![
                Representation::Files(vec![image]),
                Representation::Image(b"png-bytes".to_vec()),
            ]
        );

        // An unreadable image still offers its file path.
        let missing_image = images_item(
            Some(dir.path().to_string_lossy().into_owned()),
            vec!["missing.png".into()],
        );
        let written_missing = producer
            .produce_paste(
                &paste_data(Some(missing_image), vec![]),
                true,
                PasteWriteScope::PrimaryCategory,
            )
            .unwrap();
        assert_eq!(
            written_missing.contents.representations,
            vec![Representation::Files(vec![dir.path().join("missing.png")])]
        );
    }
}
