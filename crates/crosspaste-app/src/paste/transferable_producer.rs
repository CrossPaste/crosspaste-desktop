//! Port of Kotlin `DesktopTransferableProducer`: turns a stored [`PasteItem`] or [`PasteData`]
//! back into [`PasteboardContents`] for the platform clipboard, honoring [`PasteWriteScope`] and
//! writing items in reverse order so the primary item lands last and wins on any shared
//! representation.

use std::collections::HashMap;
use std::sync::Arc;

use crosspaste_core::paste::native_formats::decode_native_formats;
use crosspaste_core::paste::{PasteData, PasteItem, PasteType, reader};
use crosspaste_platform::pasteboard::{NativeClipboardFlavor, PasteboardContents};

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

    fn attach_native_flavors(item: &PasteItem, builder: &mut PasteboardWriteBuilder) {
        if matches!(item, PasteItem::Files(_)) {
            return;
        }
        let entries = decode_native_formats(item.extra_info());
        if !entries.is_empty() {
            builder.set_native_flavors(
                entries
                    .into_iter()
                    .map(|entry| NativeClipboardFlavor {
                        format_id: entry.id,
                        data: entry.data,
                    })
                    .collect(),
            );
        }
    }

    /// Produces a clipboard write for a single item (always in
    /// [`PasteWriteScope::PrimaryCategory`], as in Kotlin).
    #[allow(dead_code)] // Used by single-item clipboard writes once the UI is wired.
    pub fn produce_item(&self, item: &PasteItem, local_only: bool) -> Option<PasteboardWrite> {
        let mut builder = PasteboardWriteBuilder::default();
        // Attach native flavors first so `DesktopImageTypePlugin` knows whether this write carries
        // platform-writable native editable formats and should omit `Files` (`public.file-url` /
        // `CF_HDROP`).
        Self::attach_native_flavors(item, &mut builder);
        self.write_item(item, PasteWriteScope::PrimaryCategory, &mut builder);
        if builder.is_empty() {
            None
        } else {
            Some(PasteboardWrite {
                contents: builder.build(),
                local_only,
            })
        }
    }

    fn write_item(
        &self,
        item: &PasteItem,
        scope: PasteWriteScope,
        builder: &mut PasteboardWriteBuilder,
    ) {
        if let Some(plugin) = self.plugins.get(&item.paste_type()) {
            plugin.build_transferable(item, scope, builder);
        } else if let PasteItem::Color(color) = item {
            // Desktop has no native OS color clipboard format; when a color record has no
            // companion Text item (e.g. text recording disabled), write its hex string without
            // overwriting any original text representation that was already added.
            builder.set_text_if_absent(reader::to_hex_string(color));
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
        // the same representation, the primary item's is the one that stays. Attach the primary
        // item's native flavors upfront so companion `ImagesPasteItem`s under
        // `PasteWriteScope::All` also omit `Files` when native editable formats will be written.
        let mut builder = PasteboardWriteBuilder::default();
        Self::attach_native_flavors(primary, &mut builder);
        for item in items_to_write.into_iter().rev() {
            self.write_item(item, scope, &mut builder);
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

    #[test]
    fn color_paste_writes_hex_when_alone_and_preserves_companion_text_when_present() {
        let dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let producer = TransferableProducer::new(type_plugins(FilePluginDependencies {
            app_instance_id: "app".into(),
            max_backup_file_size: 32,
            user_data_path_provider: storage,
            image_writer: Arc::new(ImageRecorder::default()),
        }));

        let color = PasteItem::Color(create::color(Vec::new(), 0xFF00_FF00_u32 as i32, None));
        let pure_color_paste = paste_data(Some(color.clone()), vec![]);

        // Pure color record (e.g. text recording disabled) writes hex in both scopes & produce_item.
        for scope in [PasteWriteScope::PrimaryCategory, PasteWriteScope::All] {
            let written = producer
                .produce_paste(&pure_color_paste, true, scope)
                .expect("pure color paste must be writable");
            assert_eq!(
                written.contents.representations,
                vec![Representation::Text("#00FF00FF".into())]
            );
        }
        let single = producer
            .produce_item(&color, true)
            .expect("single color item must be writable");
        assert_eq!(
            single.contents.representations,
            vec![Representation::Text("#00FF00FF".into())]
        );

        // Color with companion original text keeps the original text verbatim.
        let text = PasteItem::Text(create::text(
            vec!["Unicode String".into()],
            "rgb(0, 255, 0)".into(),
            None,
        ));
        let composite_paste = paste_data(Some(color), vec![text]);
        let written = producer
            .produce_paste(&composite_paste, true, PasteWriteScope::PrimaryCategory)
            .unwrap();
        assert_eq!(
            written.contents.representations,
            vec![Representation::Text("rgb(0, 255, 0)".into())]
        );
    }

    #[test]
    fn files_item_never_attaches_native_formats_on_playback() {
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("doc.txt");
        std::fs::write(&file_path, b"hello").unwrap();
        let storage = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let producer = TransferableProducer::new(type_plugins(FilePluginDependencies {
            app_instance_id: "app".into(),
            max_backup_file_size: 32,
            user_data_path_provider: storage,
            image_writer: Arc::new(ImageRecorder::default()),
        }));

        let encoded = crosspaste_core::paste::native_formats::encode_native_formats(
            &[crosspaste_core::paste::native_formats::NativeFormatEntry {
                id: crosspaste_core::paste::native_formats::format_ids::OFFICE_GVML.to_owned(),
                data: vec![1, 2, 3],
            }],
            crosspaste_core::paste::native_formats::MAX_NATIVE_FORMATS_TOTAL_BYTES,
        )
        .unwrap();
        let mut files_item = PasteItem::Files(create::files(
            vec![],
            Some(dir.path().to_string_lossy().into_owned()),
            vec!["doc.txt".into()],
            indexmap::IndexMap::from([(
                "doc.txt".into(),
                crosspaste_core::paste::FileInfoTree::File {
                    size: 5,
                    hash: "h".into(),
                },
            )]),
            None,
        ));
        files_item.set_native_formats(encoded);
        let paste = paste_data(Some(files_item), vec![]);

        let written = producer
            .produce_paste(&paste, true, PasteWriteScope::PrimaryCategory)
            .unwrap();
        assert!(written.contents.native_flavors().is_empty());
    }
}
