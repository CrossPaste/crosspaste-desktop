//! Port of Kotlin `DesktopTransferableConsumer` (with the `TransferableConsumer` interface's
//! `preCollect` and `updatePasteData`): one capture, from what the platform read to the
//! released row. Kotlin keys the work by AWT flavor group; here each representation the
//! platform layer normalized is one group, read by the plugin that accepts it.

use std::path::PathBuf;
use std::sync::Arc;

use crosspaste_core::html::is_image_only_html_wrapper;
use crosspaste_core::net::url_validity::is_valid_url;
use crosspaste_core::paste::color_parser::to_color;
use crosspaste_core::paste::create;
use crosspaste_core::paste::native_formats::NativeFormatEntry;
use crosspaste_platform::pasteboard::{PasteboardContents, Representation};
use crosspaste_storage::paste::SqlPasteDao;

use crate::config::ContentTypeFlags;

use super::PasteSourceContext;
use super::paste_collector::PasteCollector;
use super::paste_release_service::PasteReleaseService;
use super::plugin::process_plugin::{is_all_previewable_image_files, is_url_shortcut_file};
use super::plugin::type_plugin::{LoadContext, PasteTypePlugin};

/// Optional per-type local recording filter passed by [`super::pasteboard_service::PasteboardService`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CaptureFilterOptions {
    /// Local recording content type toggles. `None` allows all types (for explicit actions such
    /// as drag-and-drop).
    pub content_types: Option<ContentTypeFlags>,
    /// `true` when the platform clipboard advertised an image format that was skipped before
    /// reading its bytes because `content_types.image` was `false`.
    pub skipped_image: bool,
}

fn is_file_scheme_url(raw: &str) -> bool {
    raw.trim_start()
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("file:"))
}

fn line_matches_any_path(raw_line: &str, paths: &[PathBuf]) -> bool {
    let trimmed = raw_line.trim().trim_matches('"');
    if trimmed.is_empty() {
        return false;
    }
    if is_file_scheme_url(trimmed)
        && let Ok(parsed) = url::Url::parse(trimmed)
        && let Ok(uri_path) = parsed.to_file_path()
        && paths.iter().any(|p| p == &uri_path)
    {
        return true;
    }
    paths.iter().any(|path| {
        path.to_string_lossy() == trimmed
            || path
                .file_name()
                .is_some_and(|name| name.to_string_lossy() == trimmed)
    })
}

/// Returns `true` when `text` consists exclusively of filenames, paths, or `file:` URIs matching
/// `paths` (as attached by Finder, Nautilus, Dolphin, etc. alongside copied files).
fn is_file_companion_text(text: &str, paths: &[PathBuf]) -> bool {
    if paths.is_empty() {
        return false;
    }
    let mut lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if lines.is_empty() {
        return false;
    }
    if lines.len() > 1 && matches!(lines[0], "copy" | "cut") {
        lines.remove(0);
    }
    lines
        .into_iter()
        .all(|line| line_matches_any_path(line, paths))
}

fn files_allowed(paths: &[PathBuf], filter: ContentTypeFlags) -> bool {
    if is_all_previewable_image_files(paths) {
        filter.image
    } else if filter.file == filter.url {
        filter.file
    } else if is_url_shortcut_file(paths) {
        filter.url
    } else {
        filter.file
    }
}

fn should_collect_representation(
    representation: &Representation,
    contents: &PasteboardContents,
    filter: ContentTypeFlags,
    had_image: bool,
    suppressed_file_paths: Option<&[PathBuf]>,
) -> bool {
    match representation {
        Representation::Files(_) => suppressed_file_paths.is_none(),
        Representation::Image(_) => filter.image && !contents.has_files(),
        Representation::Html(html) => {
            filter.html && !(had_image && !filter.image && is_image_only_html_wrapper(html))
        }
        Representation::Rtf(_) => filter.rtf,
        Representation::Url(url) => {
            filter.url && !(suppressed_file_paths.is_some() && is_file_scheme_url(url))
        }
        Representation::Text(text) => {
            if suppressed_file_paths.is_some_and(|paths| is_file_companion_text(text, paths)) {
                return false;
            }
            if filter.text {
                true
            } else {
                (filter.url && is_valid_url(create::normalize_url(text)))
                    || (filter.color && to_color(text).is_some())
            }
        }
        Representation::NativeFormats(_) => false,
    }
}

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
        self.consume_with_options(contents, source_context, CaptureFilterOptions::default())
    }

    /// Records the contents as a paste while honoring `options` (per-type local recording toggles
    /// and pre-read skipped-image hints).
    pub fn consume_with_options(
        &self,
        contents: &PasteboardContents,
        source_context: PasteSourceContext,
        options: CaptureFilterOptions,
    ) -> Result<Option<i64>, crosspaste_storage::Error> {
        if let Some(filter) = options.content_types
            && filter.is_all_disabled()
        {
            tracing::debug!(
                source = ?source_context.source,
                "Skipping clipboard capture because all content types are disabled"
            );
            return Ok(None);
        }

        let representations = &contents.representations;
        let had_image = options.skipped_image
            || representations
                .iter()
                .any(|r| matches!(r, Representation::Image(_)));
        let suppressed_file_paths: Option<&[PathBuf]> = options.content_types.and_then(|filter| {
            representations.iter().find_map(|r| match r {
                Representation::Files(paths) if !files_allowed(paths, filter) => {
                    Some(paths.as_slice())
                }
                _ => None,
            })
        });

        let allowed: Vec<bool> = match options.content_types {
            None => vec![true; representations.len()],
            Some(filter) => representations
                .iter()
                .map(|r| {
                    should_collect_representation(
                        r,
                        contents,
                        filter,
                        had_image,
                        suppressed_file_paths,
                    )
                })
                .collect(),
        };

        let source = source_context.source.clone();
        let drag_and_drop = source_context.drag_and_drop;
        let mut collector = PasteCollector::new(
            representations.len(),
            &self.app_instance_id,
            &self.dao,
            &self.release_service,
            source_context,
        );

        for (index, representation) in representations.iter().enumerate() {
            if !allowed[index] {
                continue;
            }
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
            if !allowed[index] {
                continue;
            }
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
        let native_formats: Vec<NativeFormatEntry> = if contents.has_files() {
            Vec::new()
        } else {
            contents
                .native_flavors()
                .iter()
                .map(|flavor| NativeFormatEntry {
                    id: flavor.format_id.clone(),
                    data: flavor.data.clone(),
                })
                .collect()
        };
        let released = collector.complete_collect_with_native_formats(
            id,
            options.content_types,
            &native_formats,
        );
        tracing::debug!(
            pre_paste_id = id,
            released_paste_id = ?released,
            source = ?source,
            drag_and_drop,
            representation_count = representations.len(),
            native_format_count = native_formats.len(),
            "Completed clipboard capture pipeline"
        );
        Ok(released)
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

    #[test]
    fn content_type_filters_strip_disabled_parts_of_composite_and_derived_clipboards() {
        let (dir, dao, consumer, _) = harness();
        let src = dir.path().join("src");
        std::fs::create_dir_all(&src).unwrap();
        let pdf = src.join("report.pdf");
        let pic = src.join("photo.png");
        let shortcut = src.join("bookmark.url");
        std::fs::write(&pdf, b"pdf-data").unwrap();
        std::fs::write(&pic, b"png-data").unwrap();
        std::fs::write(
            &shortcut,
            "[InternetShortcut]\r\nURL=https://example.com\r\n",
        )
        .unwrap();

        let all = ContentTypeFlags::all_enabled();

        // 1. HTML off on webpage copy (`[Html, Text]`): strips HTML, keeps Text.
        let html_off = ContentTypeFlags { html: false, ..all };
        let id = consumer
            .consume_with_options(
                &PasteboardContents {
                    representations: vec![
                        Representation::Html("<b>Hello</b>".into()),
                        Representation::Text("Hello".into()),
                    ],
                },
                PasteSourceContext::default(),
                CaptureFilterOptions {
                    content_types: Some(html_off),
                    skipped_image: false,
                },
            )
            .unwrap()
            .expect("text part should still be recorded");
        let row = dao.get_loaded_paste_data(id).unwrap().unwrap();
        assert_eq!(row.paste_type(), PasteType::TEXT);
        assert!(row.paste_collection.paste_items.is_empty());

        // 2. HTML-only copy with HTML off: nothing recorded.
        assert_eq!(
            consumer
                .consume_with_options(
                    &PasteboardContents {
                        representations: vec![Representation::Html("<b>only</b>".into())],
                    },
                    PasteSourceContext::default(),
                    CaptureFilterOptions {
                        content_types: Some(html_off),
                        skipped_image: false,
                    },
                )
                .unwrap(),
            None
        );

        // 3. URL off + Text on: copying a URL falls back to plain Text (no URL item).
        let url_off = ContentTypeFlags { url: false, ..all };
        let id = consumer
            .consume_with_options(
                &PasteboardContents {
                    representations: vec![
                        Representation::Url("https://example.com".into()),
                        Representation::Text("https://example.com".into()),
                    ],
                },
                PasteSourceContext::default(),
                CaptureFilterOptions {
                    content_types: Some(url_off),
                    skipped_image: false,
                },
            )
            .unwrap()
            .expect("plain text fallback should be recorded");
        let row = dao.get_loaded_paste_data(id).unwrap().unwrap();
        assert_eq!(row.paste_type(), PasteType::TEXT);
        assert!(row.paste_collection.paste_items.is_empty());

        // 4. Color off + Text on: copying a hex color falls back to plain Text.
        let color_off = ContentTypeFlags {
            color: false,
            ..all
        };
        let id = consumer
            .consume_with_options(
                &PasteboardContents {
                    representations: vec![Representation::Text("#FF0000".into())],
                },
                PasteSourceContext::default(),
                CaptureFilterOptions {
                    content_types: Some(color_off),
                    skipped_image: false,
                },
            )
            .unwrap()
            .expect("plain text fallback should be recorded");
        let row = dao.get_loaded_paste_data(id).unwrap().unwrap();
        assert_eq!(row.paste_type(), PasteType::TEXT);
        assert!(row.paste_collection.paste_items.is_empty());

        // 5. Text off + URL/Color on: URL and Color still derive from text, with Text stripped.
        let text_off = ContentTypeFlags { text: false, ..all };
        let url_id = consumer
            .consume_with_options(
                &PasteboardContents {
                    representations: vec![Representation::Text("https://rust-lang.org".into())],
                },
                PasteSourceContext::default(),
                CaptureFilterOptions {
                    content_types: Some(text_off),
                    skipped_image: false,
                },
            )
            .unwrap()
            .expect("derived URL should still be recorded");
        let url_row = dao.get_loaded_paste_data(url_id).unwrap().unwrap();
        assert_eq!(url_row.paste_type(), PasteType::URL);
        assert!(url_row.paste_collection.paste_items.is_empty());

        let color_id = consumer
            .consume_with_options(
                &PasteboardContents {
                    representations: vec![Representation::Text("#00FF00".into())],
                },
                PasteSourceContext::default(),
                CaptureFilterOptions {
                    content_types: Some(text_off),
                    skipped_image: false,
                },
            )
            .unwrap()
            .expect("derived Color should still be recorded");
        let color_row = dao.get_loaded_paste_data(color_id).unwrap().unwrap();
        assert_eq!(color_row.paste_type(), PasteType::COLOR);
        assert!(color_row.paste_collection.paste_items.is_empty());

        // Captured pure-color record must still re-copy cleanly in both write scopes.
        let producer = crate::paste::transferable_producer::TransferableProducer::new(
            type_plugins(FilePluginDependencies {
                app_instance_id: "app".into(),
                max_backup_file_size: 1,
                user_data_path_provider: Arc::new(UserDataPathProvider::new(
                    dir.path().join("storage"),
                )),
                image_writer: Arc::new(Recorder::default()),
            }),
        );
        for scope in [
            crate::paste::plugin::type_plugin::PasteWriteScope::PrimaryCategory,
            crate::paste::plugin::type_plugin::PasteWriteScope::All,
        ] {
            let recopied = producer
                .produce_paste(&color_row, true, scope)
                .expect("pure-color history row must produce clipboard text when re-copied");
            assert_eq!(
                recopied.contents.representations,
                vec![Representation::Text("#00FF00FF".into())]
            );
        }

        // Plain non-URL, non-color text with Text off: completely ignored without DB row.
        assert_eq!(
            consumer
                .consume_with_options(
                    &PasteboardContents {
                        representations: vec![Representation::Text("just plain words".into())],
                    },
                    PasteSourceContext::default(),
                    CaptureFilterOptions {
                        content_types: Some(text_off),
                        skipped_image: false,
                    },
                )
                .unwrap(),
            None
        );

        // 6. Browser "Copy Image" (`[Html("<img ...>")]` + `skipped_image = true`) with Image off:
        //    single-img HTML wrapper (including >512 KiB embedded data URLs) is suppressed, while
        //    HTML with direct text nodes or rich markup alongside an image is preserved.
        let image_off = ContentTypeFlags {
            image: false,
            ..all
        };
        assert_eq!(
            consumer
                .consume_with_options(
                    &PasteboardContents {
                        representations: vec![Representation::Html(
                            "<img src=\"https://example.com/a.png\">".into(),
                        )],
                    },
                    PasteSourceContext::default(),
                    CaptureFilterOptions {
                        content_types: Some(image_off),
                        skipped_image: true,
                    },
                )
                .unwrap(),
            None
        );
        let oversized_img_html = format!(
            "<html><body><!--StartFragment--><img src=\"data:image/png;base64,{}\"><!--EndFragment--></body></html>",
            "A".repeat(crosspaste_core::html::MAX_HTML_PARSE_BYTES + 256 * 1024)
        );
        assert_eq!(
            consumer
                .consume_with_options(
                    &PasteboardContents {
                        representations: vec![Representation::Html(oversized_img_html)],
                    },
                    PasteSourceContext::default(),
                    CaptureFilterOptions {
                        content_types: Some(image_off),
                        skipped_image: true,
                    },
                )
                .unwrap(),
            None
        );
        let direct_text_img_id = consumer
            .consume_with_options(
                &PasteboardContents {
                    representations: vec![Representation::Html(
                        "caption<img src=\"https://example.com/a.png\">".into(),
                    )],
                },
                PasteSourceContext::default(),
                CaptureFilterOptions {
                    content_types: Some(image_off),
                    skipped_image: true,
                },
            )
            .unwrap()
            .expect("HTML with direct text node next to <img> must be preserved");
        assert_eq!(
            dao.get_loaded_paste_data(direct_text_img_id)
                .unwrap()
                .unwrap()
                .paste_type(),
            PasteType::HTML
        );
        let mixed_html_id = consumer
            .consume_with_options(
                &PasteboardContents {
                    representations: vec![
                        Representation::Html(
                            "<p>caption</p><img src=\"https://example.com/a.png\">".into(),
                        ),
                        Representation::Text("caption".into()),
                    ],
                },
                PasteSourceContext::default(),
                CaptureFilterOptions {
                    content_types: Some(image_off),
                    skipped_image: true,
                },
            )
            .unwrap()
            .expect("mixed HTML should still be recorded when image is off");
        assert_eq!(
            dao.get_loaded_paste_data(mixed_html_id)
                .unwrap()
                .unwrap()
                .paste_type(),
            PasteType::HTML
        );

        // 7. File off: Finder-style file copy (`[Text("report.pdf"), Url("file:/..."), Files, Image(icon)]`)
        //    drops everything and writes no managed file or image.
        let file_off = ContentTypeFlags { file: false, ..all };
        assert_eq!(
            consumer
                .consume_with_options(
                    &PasteboardContents {
                        representations: vec![
                            Representation::Text("report.pdf".into()),
                            Representation::Url(format!("file:{}", pdf.display())),
                            Representation::Files(vec![pdf.clone()]),
                            Representation::Image(b"finder-icon".to_vec()),
                        ],
                    },
                    PasteSourceContext::default(),
                    CaptureFilterOptions {
                        content_types: Some(file_off),
                        skipped_image: false,
                    },
                )
                .unwrap(),
            None
        );
        assert!(!dir.path().join("storage/files").exists());
        assert!(!dir.path().join("storage/images").exists());

        // 8. Image file copied in Finder: controlled by `image` toggle, not `file` toggle.
        assert_eq!(
            consumer
                .consume_with_options(
                    &PasteboardContents {
                        representations: vec![
                            Representation::Text("photo.png".into()),
                            Representation::Url(format!("file:{}", pic.display())),
                            Representation::Files(vec![pic.clone()]),
                            Representation::Image(b"finder-icon".to_vec()),
                        ],
                    },
                    PasteSourceContext::default(),
                    CaptureFilterOptions {
                        content_types: Some(image_off),
                        skipped_image: true,
                    },
                )
                .unwrap(),
            None
        );
        assert!(!dir.path().join("storage/images").exists());

        let img_file_id = consumer
            .consume_with_options(
                &PasteboardContents {
                    representations: vec![
                        Representation::Text("photo.png".into()),
                        Representation::Url(format!("file:{}", pic.display())),
                        Representation::Files(vec![pic]),
                        Representation::Image(b"finder-icon".to_vec()),
                    ],
                },
                PasteSourceContext::default(),
                CaptureFilterOptions {
                    content_types: Some(file_off),
                    skipped_image: false,
                },
            )
            .unwrap()
            .expect("image file should record when image=true even if file=false");
        assert_eq!(
            dao.get_loaded_paste_data(img_file_id)
                .unwrap()
                .unwrap()
                .paste_type(),
            PasteType::IMAGE
        );

        // 9. Windows `.url` shortcut file: controlled by `url` toggle.
        assert_eq!(
            consumer
                .consume_with_options(
                    &PasteboardContents {
                        representations: vec![
                            Representation::Url(format!("file:{}", shortcut.display())),
                            Representation::Files(vec![shortcut.clone()]),
                        ],
                    },
                    PasteSourceContext::default(),
                    CaptureFilterOptions {
                        content_types: Some(url_off),
                        skipped_image: false,
                    },
                )
                .unwrap(),
            None
        );
        let shortcut_id = consumer
            .consume_with_options(
                &PasteboardContents {
                    representations: vec![Representation::Files(vec![shortcut])],
                },
                PasteSourceContext::default(),
                CaptureFilterOptions {
                    content_types: Some(file_off),
                    skipped_image: false,
                },
            )
            .unwrap()
            .expect(".url shortcut should record as URL when url=true even if file=false");
        assert_eq!(
            dao.get_loaded_paste_data(shortcut_id)
                .unwrap()
                .unwrap()
                .paste_type(),
            PasteType::URL
        );
    }

    #[test]
    fn office_wps_native_formats_roundtrip_without_file_url_hijack_and_strip_on_edit() {
        use crosspaste_core::paste::native_formats::{
            decode_native_formats, format_ids, is_allowed_native_format_id,
        };
        use crosspaste_platform::native_formats::CROSS_OS_FORMAT_NAMES;
        use crosspaste_platform::pasteboard::NativeClipboardFlavor;

        // Cross-crate contract: every platform canonical ID must be accepted by crosspaste-core.
        for &(canonical_id, _) in CROSS_OS_FORMAT_NAMES {
            assert!(
                is_allowed_native_format_id(canonical_id),
                "core allowlist missing platform canonical id {canonical_id}"
            );
        }

        let (dir, dao, consumer, _) = harness();
        let producer = crate::paste::transferable_producer::TransferableProducer::new(
            type_plugins(FilePluginDependencies {
                app_instance_id: "app".into(),
                max_backup_file_size: 1,
                user_data_path_provider: Arc::new(UserDataPathProvider::new(
                    dir.path().join("storage"),
                )),
                image_writer: Arc::new(Recorder::default()),
            }),
        );

        // 1. WPS PPTX shape copy: `[Image, NativeFormats([office:gvml])]` -> stored on
        //    ImagesPasteItem.extra_info, survives wire JSON, writes Image + NativeFormats
        //    WITHOUT Files (`public.file-url`) so WPS pastes editable shapes instead of a PNG.
        let gvml_bytes = b"PK\x03\x04editable-pptx-shape".to_vec();
        let id = consumer
            .consume(
                &PasteboardContents {
                    representations: vec![
                        Representation::Image(b"png-preview".to_vec()),
                        Representation::NativeFormats(vec![NativeClipboardFlavor {
                            format_id: format_ids::OFFICE_GVML.to_owned(),
                            data: gvml_bytes.clone(),
                        }]),
                    ],
                },
                PasteSourceContext {
                    source: Some("WPS Office".into()),
                    ..PasteSourceContext::default()
                },
            )
            .unwrap()
            .expect("WPS PPTX capture should release");

        let stored = dao.get_loaded_paste_data(id).unwrap().unwrap();
        assert_eq!(stored.paste_type(), PasteType::IMAGE);
        let decoded =
            decode_native_formats(stored.paste_appear_item.as_ref().unwrap().extra_info());
        assert_eq!(decoded.len(), 1);
        assert_eq!(decoded[0].id, format_ids::OFFICE_GVML);
        assert_eq!(decoded[0].data, gvml_bytes);

        // Wire JSON round-trip preserves `extraInfo.nativeFormats` intact.
        let wire_json = serde_json::to_string(&stored).unwrap();
        let wire_restored: crosspaste_core::paste::PasteData =
            serde_json::from_str(&wire_json).unwrap();
        assert_eq!(
            decode_native_formats(
                wire_restored
                    .paste_appear_item
                    .as_ref()
                    .unwrap()
                    .extra_info()
            ),
            decoded
        );

        for scope in [
            crate::paste::plugin::type_plugin::PasteWriteScope::PrimaryCategory,
            crate::paste::plugin::type_plugin::PasteWriteScope::All,
        ] {
            let written = producer
                .produce_paste(&stored, true, scope)
                .expect("WPS PPTX paste should be writable");
            assert!(
                !written.contents.has_files(),
                "file-url/CF_HDROP must be omitted when native editable formats are attached"
            );
            // `Recorder` stores `format!("{format}:{}", data.len())` on disk for PNG writes.
            assert!(
                written
                    .contents
                    .representations
                    .iter()
                    .any(|r| matches!(r, Representation::Image(b) if b == b"png:11"))
            );
            assert_eq!(
                written.contents.native_flavors(),
                &[NativeClipboardFlavor {
                    format_id: format_ids::OFFICE_GVML.to_owned(),
                    data: gvml_bytes.clone(),
                }]
            );
        }

        // 2. HTML spreadsheet copy with companion Image + `office:xml-spreadsheet`: under
        //    `PasteWriteScope::All`, companion Image must still omit `Files` so native formats are
        //    not hijacked or dropped; in-place HTML edit strips stale `nativeFormats` while
        //    preserving `background`.
        let xml_bytes = b"<Workbook>SUM(B2:B3)</Workbook>".to_vec();
        let html_id = consumer
            .consume(
                &PasteboardContents {
                    representations: vec![
                        Representation::Html("<table><tr><td>35</td></tr></table>".into()),
                        Representation::Text("35".into()),
                        Representation::Image(b"sheet-preview".to_vec()),
                        Representation::NativeFormats(vec![NativeClipboardFlavor {
                            format_id: format_ids::OFFICE_XML_SPREADSHEET.to_owned(),
                            data: xml_bytes.clone(),
                        }]),
                    ],
                },
                PasteSourceContext::default(),
            )
            .unwrap()
            .expect("spreadsheet capture should release");
        let html_row = dao.get_loaded_paste_data(html_id).unwrap().unwrap();
        assert_eq!(html_row.paste_type(), PasteType::HTML);
        assert_eq!(
            decode_native_formats(html_row.paste_appear_item.as_ref().unwrap().extra_info()).len(),
            1
        );
        let written_sheet_all = producer
            .produce_paste(
                &html_row,
                true,
                crate::paste::plugin::type_plugin::PasteWriteScope::All,
            )
            .expect("spreadsheet paste should be writable");
        assert!(
            !written_sheet_all.contents.has_files(),
            "companion image under PasteWriteScope::All must omit Files when primary has writable native formats"
        );
        assert!(
            written_sheet_all
                .contents
                .representations
                .iter()
                .any(|r| matches!(r, Representation::Image(b) if b == b"png:13"))
        );
        assert_eq!(
            written_sheet_all.contents.native_flavors(),
            &[NativeClipboardFlavor {
                format_id: format_ids::OFFICE_XML_SPREADSHEET.to_owned(),
                data: xml_bytes.clone(),
            }]
        );

        let edit_outcome = crate::paste::content_editor::update_paste_html_content(
            &dao,
            html_id,
            "<p>edited</p>".into(),
            "edited".into(),
            &html_row.hash,
        )
        .unwrap();
        assert_eq!(
            edit_outcome,
            crate::paste::content_editor::PasteEditOutcome::Updated
        );
        let edited_row = dao.get_loaded_paste_data(html_id).unwrap().unwrap();
        assert!(
            decode_native_formats(edited_row.paste_appear_item.as_ref().unwrap().extra_info())
                .is_empty(),
            "editing HTML must strip stale nativeFormats"
        );
    }
}
