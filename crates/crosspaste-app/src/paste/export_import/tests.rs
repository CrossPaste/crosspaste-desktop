use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
#[cfg(unix)]
use crosspaste_core::codec;
use crosspaste_core::paste::{
    FileInfoTree, PasteCollection, PasteData, PasteItem, PasteType, create, paste_state,
};
use crosspaste_storage::Database;
use crosspaste_storage::paste::files::get_file_paths;
use crosspaste_storage::paste::{SqlPasteDao, SqlPasteTagDao};
use crosspaste_storage::path::{AppFileType, UserDataPathProvider};
use indexmap::IndexMap;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::app_info_factory::create_app_info;

use super::archive::*;
use super::export::export_pastes_with_limits;
use super::import::import_pastes_with_limits;
use super::*;

struct Fixture {
    dir: tempfile::TempDir,
    provider: Arc<UserDataPathProvider>,
    dao: Arc<SqlPasteDao>,
    tag_dao: Arc<SqlPasteTagDao>,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let storage = dir.path().join("storage");
        fs::create_dir_all(&storage).unwrap();
        let db = Arc::new(Database::open_in_memory().unwrap());
        let provider = Arc::new(UserDataPathProvider::new(storage));
        let dao = Arc::new(SqlPasteDao::new(
            create_app_info("local".into()),
            db.clone(),
            provider.clone(),
        ));
        let tag_dao = Arc::new(SqlPasteTagDao::new(db));
        Self {
            dir,
            provider,
            dao,
            tag_dao,
        }
    }
}

fn all_types() -> Vec<i32> {
    vec![
        PasteType::TEXT.code,
        PasteType::URL.code,
        PasteType::HTML.code,
        PasteType::RTF.code,
        PasteType::IMAGE.code,
        PasteType::FILE.code,
        PasteType::COLOR.code,
    ]
}

#[test]
fn export_and_import_round_trip_text_and_nested_files() {
    let src = Fixture::new();
    let text_item = create::text(Vec::new(), "hello export import".into(), None);
    let text_paste = PasteData {
        app_instance_id: "remote-app".into(),
        paste_type: PasteType::TEXT.code,
        source: Some("Notes".into()),
        size: text_item.size,
        hash: text_item.hash.clone(),
        paste_appear_item: Some(PasteItem::Text(text_item)),
        paste_state: paste_state::LOADED,
        create_time: 1_700_000_000_000,
        ..PasteData::default()
    };
    let text_id = src
        .dao
        .create_paste_data(&text_paste, Some(paste_state::LOADED))
        .unwrap();

    // File paste with both a single file and a nested folder.
    let source_files = src.dir.path().join("source_files");
    fs::create_dir_all(source_files.join("folder/sub")).unwrap();
    fs::write(source_files.join("a.txt"), b"hello").unwrap();
    fs::write(source_files.join("folder/sub/b.txt"), b"nested").unwrap();
    let mut tree = IndexMap::new();
    tree.insert(
        "a.txt".into(),
        FileInfoTree::File {
            size: 5,
            hash: "ha".into(),
        },
    );
    tree.insert(
        "folder".into(),
        FileInfoTree::Dir {
            tree: IndexMap::new(),
            size: 6,
            hash: "hf".into(),
        },
    );
    let files_item = create::files(
        Vec::new(),
        Some(source_files.to_string_lossy().into_owned()),
        vec!["a.txt".into(), "folder".into()],
        tree,
        None,
    );
    let files_paste = PasteData {
        app_instance_id: "remote-app".into(),
        paste_type: PasteType::FILE.code,
        size: files_item.size,
        hash: files_item.hash.clone(),
        paste_appear_item: Some(PasteItem::Files(files_item)),
        paste_state: paste_state::LOADED,
        create_time: 1_700_000_001_000,
        ..PasteData::default()
    };
    src.dao
        .create_paste_data(&files_paste, Some(paste_state::LOADED))
        .unwrap();

    let export_dir = src.dir.path().join("exports");
    fs::create_dir_all(&export_dir).unwrap();
    let outcome = export_pastes(
        &src.dao,
        &PasteExportRequest {
            types: all_types(),
            only_tagged: false,
            max_file_size_bytes: None,
            export_dir: export_dir.clone(),
        },
        |_| {},
    );
    let PasteExportOutcome::Success {
        file_name,
        exported_count,
    } = outcome
    else {
        panic!("expected Success, got {outcome:?}");
    };
    assert_eq!(exported_count, 2);
    let archive_path = export_dir.join(&file_name);
    assert!(archive_path.exists());

    // Import into a brand new database and managed storage root.
    let dst = Fixture::new();
    let import_outcome = import_pastes(&dst.dao, &archive_path, |_| {});
    assert_eq!(
        import_outcome,
        PasteImportOutcome::Completed {
            success_count: 2,
            total_count: 2
        }
    );

    let rows = dst.dao.get_paste_data_list(10).unwrap();
    assert_eq!(rows.len(), 2);
    let restored_files = rows
        .iter()
        .find(|r| r.paste_type == PasteType::FILE.code)
        .unwrap();
    let file_paths = get_file_paths(
        restored_files.paste_appear_item.as_ref().unwrap(),
        &dst.provider,
    );
    assert_eq!(file_paths.len(), 2);
    assert_eq!(fs::read_to_string(&file_paths[0]).unwrap(), "hello");
    assert_eq!(
        fs::read_to_string(file_paths[1].join("sub/b.txt")).unwrap(),
        "nested"
    );
    // Verify tagged-only export filter too.
    let tag_id = src.tag_dao.create_paste_tag("pinned", 0xFF0000).unwrap();
    src.tag_dao.switch_pin_paste_tag(text_id, tag_id).unwrap();
    let tagged_dir = src.dir.path().join("exports_tagged");
    fs::create_dir_all(&tagged_dir).unwrap();
    let tagged_outcome = export_pastes(
        &src.dao,
        &PasteExportRequest {
            types: all_types(),
            only_tagged: true,
            max_file_size_bytes: None,
            export_dir: tagged_dir,
        },
        |_| {},
    );
    assert!(matches!(
        tagged_outcome,
        PasteExportOutcome::Success {
            exported_count: 1,
            ..
        }
    ));
}

#[test]
fn export_skips_oversized_or_missing_files_and_deletes_empty_archive() {
    let src = Fixture::new();
    let mut tree = IndexMap::new();
    tree.insert(
        "gone.bin".into(),
        FileInfoTree::File {
            size: 100,
            hash: "h".into(),
        },
    );
    let missing_item = create::files(
        Vec::new(),
        Some(src.dir.path().to_string_lossy().into_owned()),
        vec!["gone.bin".into()],
        tree,
        None,
    );
    let missing_paste = PasteData {
        app_instance_id: "remote-app".into(),
        paste_type: PasteType::FILE.code,
        size: missing_item.size,
        hash: missing_item.hash.clone(),
        paste_appear_item: Some(PasteItem::Files(missing_item)),
        paste_state: paste_state::LOADED,
        ..PasteData::default()
    };
    src.dao
        .create_paste_data(&missing_paste, Some(paste_state::LOADED))
        .unwrap();

    let export_dir = src.dir.path().join("empty_out");
    fs::create_dir_all(&export_dir).unwrap();
    let outcome = export_pastes(
        &src.dao,
        &PasteExportRequest {
            types: all_types(),
            only_tagged: false,
            max_file_size_bytes: Some(10),
            export_dir: export_dir.clone(),
        },
        |_| {},
    );
    assert_eq!(outcome, PasteExportOutcome::Empty);
    assert_eq!(fs::read_dir(&export_dir).unwrap().count(), 0);
}

#[test]
fn import_rejects_path_traversal_and_reclaims_missing_file_rows() {
    let dst = Fixture::new();

    // Build an archive with an escaping appInstanceId and a record whose file is missing.
    let bad_escape = PasteData {
        app_instance_id: "../../escape".into(),
        paste_type: PasteType::FILE.code,
        paste_appear_item: Some(PasteItem::Files(create::files(
            Vec::new(),
            None,
            vec!["a.sh".into()],
            IndexMap::from([(
                "a.sh".into(),
                FileInfoTree::File {
                    size: 1,
                    hash: "h".into(),
                },
            )]),
            None,
        ))),
        paste_collection: PasteCollection::default(),
        paste_state: paste_state::LOADED,
        ..PasteData::default()
    };
    let missing_file = PasteData {
        app_instance_id: "remote-app".into(),
        paste_type: PasteType::FILE.code,
        paste_appear_item: Some(PasteItem::Files(create::files(
            Vec::new(),
            None,
            vec!["missing.txt".into()],
            IndexMap::from([(
                "missing.txt".into(),
                FileInfoTree::File {
                    size: 5,
                    hash: "h".into(),
                },
            )]),
            None,
        ))),
        paste_collection: PasteCollection::default(),
        paste_state: paste_state::LOADED,
        ..PasteData::default()
    };

    let archive_path = dst.dir.path().join("crafted.data");
    {
        let mut zip = ZipWriter::new(File::create(&archive_path).unwrap());
        let opts = SimpleFileOptions::default();
        zip.start_file("paste.data", opts).unwrap();
        writeln!(
            zip,
            "{}",
            STANDARD.encode(bad_escape.to_stored_json().as_bytes())
        )
        .unwrap();
        writeln!(
            zip,
            "{}",
            STANDARD.encode(missing_file.to_stored_json().as_bytes())
        )
        .unwrap();
        zip.start_file("2.count", opts).unwrap();
        zip.finish().unwrap();
    }

    let outcome = import_pastes(&dst.dao, &archive_path, |_| {});
    assert_eq!(
        outcome,
        PasteImportOutcome::Completed {
            success_count: 0,
            total_count: 2
        }
    );
    // Active list must be empty and the missing-file row must be marked DELETED for cleanup.
    assert!(dst.dao.get_paste_data_list(10).unwrap().is_empty());
    assert!(
        !dst.provider
            .resolve(AppFileType::File)
            .join("remote-app")
            .exists()
    );
}

#[test]
fn export_and_import_preserves_empty_directory_and_empty_subdirectory() {
    let src = Fixture::new();
    let dst = Fixture::new();

    let empty_dir = src
        .provider
        .resolve(AppFileType::File)
        .join("local-app/2026-01-01/1/empty_dir");
    let mixed_dir = src
        .provider
        .resolve(AppFileType::File)
        .join("local-app/2026-01-01/1/mixed_dir");
    fs::create_dir_all(&empty_dir).unwrap();
    fs::create_dir_all(mixed_dir.join("nested_empty")).unwrap();
    fs::write(mixed_dir.join("note.txt"), b"hello").unwrap();

    let paste = PasteData {
        app_instance_id: "local-app".into(),
        paste_type: PasteType::FILE.code,
        paste_appear_item: Some(PasteItem::Files(create::files(
            Vec::new(),
            None,
            vec![
                "local-app/2026-01-01/1/empty_dir".into(),
                "local-app/2026-01-01/1/mixed_dir".into(),
            ],
            IndexMap::from([
                (
                    "empty_dir".into(),
                    FileInfoTree::Dir {
                        size: 0,
                        hash: "h-empty".into(),
                        tree: IndexMap::new(),
                    },
                ),
                (
                    "mixed_dir".into(),
                    FileInfoTree::Dir {
                        size: 5,
                        hash: "h-mixed".into(),
                        tree: IndexMap::from([
                            (
                                "nested_empty".into(),
                                FileInfoTree::Dir {
                                    size: 0,
                                    hash: "h-nested".into(),
                                    tree: IndexMap::new(),
                                },
                            ),
                            (
                                "note.txt".into(),
                                FileInfoTree::File {
                                    size: 5,
                                    hash: "h-note".into(),
                                },
                            ),
                        ]),
                    },
                ),
            ]),
            None,
        ))),
        size: 5,
        hash: "h-empty-dirs".into(),
        create_time: 1_700_000_000_000,
        paste_state: paste_state::LOADED,
        ..PasteData::default()
    };
    src.dao
        .create_paste_data(&paste, Some(paste_state::LOADED))
        .unwrap();

    let export_dir = src.dir.path().join("out");
    fs::create_dir_all(&export_dir).unwrap();
    let export_outcome = export_pastes(
        &src.dao,
        &PasteExportRequest {
            types: vec![PasteType::FILE.code],
            only_tagged: false,
            max_file_size_bytes: None,
            export_dir: export_dir.clone(),
        },
        |_| {},
    );
    let PasteExportOutcome::Success {
        file_name,
        exported_count,
    } = export_outcome
    else {
        panic!("expected Success, got {export_outcome:?}");
    };
    assert_eq!(exported_count, 1);

    let import_outcome = import_pastes(&dst.dao, &export_dir.join(&file_name), |_| {});
    assert_eq!(
        import_outcome,
        PasteImportOutcome::Completed {
            success_count: 1,
            total_count: 1,
        }
    );

    let imported = dst.dao.get_paste_data_list(10).unwrap();
    assert_eq!(imported.len(), 1);
    let paths = get_file_paths(
        imported[0].paste_appear_item.as_ref().unwrap(),
        &dst.provider,
    );
    assert_eq!(paths.len(), 2);
    assert!(paths[0].is_dir(), "empty top-level dir must be restored");
    assert!(paths[1].is_dir(), "mixed dir must be restored");
    assert!(
        paths[1].join("nested_empty").is_dir(),
        "empty subdirectory must be restored"
    );
    assert_eq!(fs::read(paths[1].join("note.txt")).unwrap(), b"hello");
}

#[test]
fn import_rejects_records_with_null_or_missing_appear_item() {
    let dst = Fixture::new();
    let null_appear = serde_json::json!({
        "appInstanceId": "app-1",
        "favorite": false,
        "pasteAppearItem": null,
        "pasteCollection": "[]",
        "pasteType": 0,
        "source": null,
        "size": 0,
        "hash": "h-null",
    })
    .to_string();
    let missing_appear = serde_json::json!({
        "appInstanceId": "app-1",
        "favorite": false,
        "pasteCollection": "[]",
        "pasteType": 0,
        "size": 0,
        "hash": "h-missing",
    })
    .to_string();

    let archive_path = dst.dir.path().join("null-appear.data");
    {
        let mut zip = ZipWriter::new(File::create(&archive_path).unwrap());
        let opts = SimpleFileOptions::default();
        zip.start_file("paste.data", opts).unwrap();
        writeln!(zip, "{}", STANDARD.encode(null_appear.as_bytes())).unwrap();
        writeln!(zip, "{}", STANDARD.encode(missing_appear.as_bytes())).unwrap();
        zip.start_file("2.count", opts).unwrap();
        zip.finish().unwrap();
    }

    let outcome = import_pastes(&dst.dao, &archive_path, |_| {});
    assert_eq!(
        outcome,
        PasteImportOutcome::Completed {
            success_count: 0,
            total_count: 2,
        }
    );
    assert!(dst.dao.get_paste_data_list(10).unwrap().is_empty());
    assert_eq!(dst.dao.get_active_count().unwrap(), 0);
    assert!(dst.dao.get_deleted_paste_ids().unwrap().is_empty());
}

#[test]
fn add_file_to_zip_enables_zip64_for_4gib_sparse_file() {
    let dir = tempfile::tempdir().unwrap();
    let big_file = dir.path().join("big.bin");
    let normal_file = dir.path().join("small.txt");
    {
        let f = File::create(&big_file).unwrap();
        f.set_len(4 * 1024 * 1024 * 1024).unwrap();
    }
    fs::write(&normal_file, b"hello").unwrap();

    let archive_path = dir.path().join("zip64.data");
    {
        let mut zip = ZipWriter::new(BufWriter::new(File::create(&archive_path).unwrap()));
        add_file_to_zip(&mut zip, "small.txt", &normal_file).unwrap();
        add_file_to_zip(&mut zip, "big.bin", &big_file).unwrap();
        zip.finish().unwrap();
    }

    let mut archive = ZipArchive::new(BufReader::new(File::open(&archive_path).unwrap())).unwrap();
    assert_eq!(archive.len(), 2);
    assert_eq!(archive.by_name("small.txt").unwrap().size(), 5);
    assert_eq!(
        archive.by_name("big.bin").unwrap().size(),
        4 * 1024 * 1024 * 1024
    );
}

#[test]
fn import_sanitizes_cross_os_filenames_and_rejects_zip_slip() {
    let dst = Fixture::new();

    // Build an archive containing a paste with colon-containing top-level & nested names
    // (valid on macOS/Linux, invalid on Windows/Finder) plus a second normal text paste.
    let colon_dir_tree = FileInfoTree::Dir {
        tree: IndexMap::from([(
            "sub:dir".into(),
            FileInfoTree::Dir {
                tree: IndexMap::from([(
                    "note:1.txt".into(),
                    FileInfoTree::File {
                        size: 4,
                        hash: "h-note".into(),
                    },
                )]),
                size: 4,
                hash: "h-sub".into(),
            },
        )]),
        size: 4,
        hash: "h-dir".into(),
    };
    let file_paste = PasteData {
        app_instance_id: "mac-peer".into(),
        paste_type: PasteType::FILE.code,
        paste_appear_item: Some(PasteItem::Files(create::files(
            Vec::new(),
            None,
            vec![
                "mac-peer/2026-12-21/1/Meeting: 2026.txt".into(),
                "mac-peer/2026-12-21/1/Folder:A".into(),
            ],
            IndexMap::from([
                (
                    "Meeting: 2026.txt".into(),
                    FileInfoTree::File {
                        size: 7,
                        hash: "h-meet".into(),
                    },
                ),
                ("Folder:A".into(), colon_dir_tree),
            ]),
            None,
        ))),
        size: 11,
        hash: "h-paste".into(),
        create_time: 1_700_000_000_000,
        paste_state: paste_state::LOADED,
        ..PasteData::default()
    };
    let text_item = create::text(Vec::new(), "still imported".into(), None);
    let text_paste = PasteData {
        app_instance_id: "mac-peer".into(),
        paste_type: PasteType::TEXT.code,
        paste_appear_item: Some(PasteItem::Text(text_item.clone())),
        size: text_item.size,
        hash: text_item.hash,
        create_time: 1_700_000_001_000,
        paste_state: paste_state::LOADED,
        ..PasteData::default()
    };

    let archive_path = dst.dir.path().join("cross-os.data");
    {
        let mut zip = ZipWriter::new(File::create(&archive_path).unwrap());
        let opts = SimpleFileOptions::default();
        zip.start_file("mac-peer/1/Meeting: 2026.txt", opts)
            .unwrap();
        zip.write_all(b"meeting").unwrap();
        zip.start_file("mac-peer/1/Folder:A/sub:dir/note:1.txt", opts)
            .unwrap();
        zip.write_all(b"body").unwrap();
        zip.start_file("paste.data", opts).unwrap();
        writeln!(
            zip,
            "{}",
            STANDARD.encode(file_paste.to_stored_json().as_bytes())
        )
        .unwrap();
        writeln!(
            zip,
            "{}",
            STANDARD.encode(text_paste.to_stored_json().as_bytes())
        )
        .unwrap();
        zip.start_file("2.count", opts).unwrap();
        zip.finish().unwrap();
    }

    let outcome = import_pastes(&dst.dao, &archive_path, |_| {});
    assert_eq!(
        outcome,
        PasteImportOutcome::Completed {
            success_count: 2,
            total_count: 2,
        }
    );

    let imported = dst.dao.get_paste_data_list(10).unwrap();
    let imported_file_paste = imported
        .iter()
        .find(|p| p.paste_type == PasteType::FILE.code)
        .expect("file paste imported");
    let paths = get_file_paths(
        imported_file_paste.paste_appear_item.as_ref().unwrap(),
        &dst.provider,
    );
    assert_eq!(paths.len(), 2);
    assert_eq!(
        paths[0].file_name().and_then(|s| s.to_str()),
        Some("Meeting_ 2026.txt")
    );
    assert_eq!(fs::read(&paths[0]).unwrap(), b"meeting");
    assert_eq!(
        paths[1].file_name().and_then(|s| s.to_str()),
        Some("Folder_A")
    );
    assert_eq!(
        fs::read(paths[1].join("sub_dir").join("note_1.txt")).unwrap(),
        b"body"
    );

    // Zip-Slip and drive-prefix entries must fail archive indexing upfront.
    for evil_entry in ["../escape.txt", "/etc/passwd", r"C:\evil.txt"] {
        assert!(
            parse_zip_entry_segments(evil_entry).is_none(),
            "{evil_entry:?} must be rejected"
        );
    }
}

#[test]
fn import_deduplicates_shared_dir_items_and_unicode_equivalent_names() {
    let dst = Fixture::new();
    let appear_files = PasteItem::Files(create::files(
        Vec::new(),
        None,
        vec!["linux-peer/2026-12-21/1/a:b.txt".into()],
        IndexMap::from([(
            "a:b.txt".into(),
            FileInfoTree::File {
                size: 10,
                hash: "h-colon".into(),
            },
        )]),
        None,
    ));
    let nfc = "caf\u{00e9}.txt";
    let nfd = "cafe\u{0301}.txt";
    let unicode_dir = FileInfoTree::Dir {
        tree: IndexMap::from([
            (
                nfc.into(),
                FileInfoTree::File {
                    size: 8,
                    hash: "h-nfc".into(),
                },
            ),
            (
                nfd.into(),
                FileInfoTree::File {
                    size: 8,
                    hash: "h-nfd".into(),
                },
            ),
        ]),
        size: 16,
        hash: "h-dir".into(),
    };
    let collection_files = PasteItem::Files(create::files(
        Vec::new(),
        None,
        vec![
            "linux-peer/2026-12-21/1/a_b.txt".into(),
            "linux-peer/2026-12-21/1/docs".into(),
        ],
        IndexMap::from([
            (
                "a_b.txt".into(),
                FileInfoTree::File {
                    size: 15,
                    hash: "h-under".into(),
                },
            ),
            ("docs".into(), unicode_dir),
        ]),
        None,
    ));
    let paste = PasteData {
        app_instance_id: "linux-peer".into(),
        paste_type: PasteType::FILE.code,
        paste_appear_item: Some(appear_files),
        paste_collection: PasteCollection {
            paste_items: vec![collection_files],
        },
        size: 41,
        hash: "h-shared".into(),
        create_time: 1_700_000_000_000,
        paste_state: paste_state::LOADED,
        ..PasteData::default()
    };

    let archive_path = dst.dir.path().join("shared-and-unicode.data");
    {
        let mut zip = ZipWriter::new(File::create(&archive_path).unwrap());
        let opts = SimpleFileOptions::default();
        zip.start_file("linux-peer/1/a:b.txt", opts).unwrap();
        zip.write_all(b"from-colon").unwrap();
        zip.start_file("linux-peer/1/a_b.txt", opts).unwrap();
        zip.write_all(b"from-underscore").unwrap();
        zip.start_file(format!("linux-peer/1/docs/{nfc}"), opts)
            .unwrap();
        zip.write_all(b"nfc-body").unwrap();
        zip.start_file(format!("linux-peer/1/docs/{nfd}"), opts)
            .unwrap();
        zip.write_all(b"nfd-body").unwrap();
        zip.start_file("paste.data", opts).unwrap();
        writeln!(
            zip,
            "{}",
            STANDARD.encode(paste.to_stored_json().as_bytes())
        )
        .unwrap();
        zip.start_file("1.count", opts).unwrap();
        zip.finish().unwrap();
    }

    let outcome = import_pastes(&dst.dao, &archive_path, |_| {});
    assert_eq!(
        outcome,
        PasteImportOutcome::Completed {
            success_count: 1,
            total_count: 1,
        }
    );

    let rows = dst.dao.get_paste_data_list(10).unwrap();
    assert_eq!(rows.len(), 1);
    let restored = &rows[0];
    let appear_paths = get_file_paths(restored.paste_appear_item.as_ref().unwrap(), &dst.provider);
    let collection_paths = get_file_paths(&restored.paste_collection.paste_items[0], &dst.provider);
    assert_eq!(appear_paths.len(), 1);
    assert_eq!(collection_paths.len(), 2);
    assert_ne!(appear_paths[0], collection_paths[0]);
    assert_eq!(fs::read(&appear_paths[0]).unwrap(), b"from-colon");
    assert_eq!(fs::read(&collection_paths[0]).unwrap(), b"from-underscore");

    let PasteItem::Files(col_files) = &restored.paste_collection.paste_items[0] else {
        panic!("expected collection Files item");
    };
    let Some(FileInfoTree::Dir { tree: doc_tree, .. }) = col_files.file_info_tree_map.get("docs")
    else {
        panic!("expected docs tree");
    };
    assert_eq!(doc_tree.len(), 2);
    let mut bodies: Vec<Vec<u8>> = doc_tree
        .keys()
        .map(|name| fs::read(collection_paths[1].join(name)).unwrap())
        .collect();
    bodies.sort();
    assert_eq!(bodies, vec![b"nfc-body".to_vec(), b"nfd-body".to_vec()]);
}

#[cfg(unix)]
#[test]
fn export_and_import_round_trip_unix_backslash_reference_files() {
    let src = Fixture::new();
    let ref_dir = src.dir.path().join("unix_refs");
    let bs_dir = ref_dir.join(r"dir\1");
    fs::create_dir_all(&bs_dir).unwrap();
    fs::write(ref_dir.join(r"client\invoice.pdf"), b"bs-file").unwrap();
    fs::write(ref_dir.join("client_invoice.pdf"), b"valid-file").unwrap();
    fs::write(bs_dir.join(r"sub\note.txt"), b"bs-child").unwrap();
    fs::write(bs_dir.join("sub_note.txt"), b"valid-child").unwrap();

    let dir_tree = FileInfoTree::Dir {
        tree: IndexMap::from([
            (
                r"sub\note.txt".into(),
                FileInfoTree::File {
                    size: 8,
                    hash: "h-bs-child".into(),
                },
            ),
            (
                "sub_note.txt".into(),
                FileInfoTree::File {
                    size: 11,
                    hash: "h-valid-child".into(),
                },
            ),
        ]),
        size: 19,
        hash: "h-dir".into(),
    };
    let files_item = create::files(
        Vec::new(),
        Some(ref_dir.to_string_lossy().into_owned()),
        vec![
            r"client\invoice.pdf".into(),
            "client_invoice.pdf".into(),
            r"dir\1".into(),
        ],
        IndexMap::from([
            (
                r"client\invoice.pdf".into(),
                FileInfoTree::File {
                    size: 7,
                    hash: "h-bs".into(),
                },
            ),
            (
                "client_invoice.pdf".into(),
                FileInfoTree::File {
                    size: 10,
                    hash: "h-valid".into(),
                },
            ),
            (r"dir\1".into(), dir_tree),
        ]),
        None,
    );
    let paste = PasteData {
        app_instance_id: "unix-app".into(),
        paste_type: PasteType::FILE.code,
        size: files_item.size,
        hash: files_item.hash.clone(),
        paste_appear_item: Some(PasteItem::Files(files_item)),
        paste_state: paste_state::LOADED,
        create_time: 1_700_000_002_000,
        ..PasteData::default()
    };
    src.dao
        .create_paste_data(&paste, Some(paste_state::LOADED))
        .unwrap();

    let export_dir = src.dir.path().join("exports");
    fs::create_dir_all(&export_dir).unwrap();
    let PasteExportOutcome::Success {
        file_name,
        exported_count,
    } = export_pastes(
        &src.dao,
        &PasteExportRequest {
            types: all_types(),
            only_tagged: false,
            max_file_size_bytes: None,
            export_dir: export_dir.clone(),
        },
        |_| {},
    )
    else {
        panic!("expected successful export");
    };
    assert_eq!(exported_count, 1);

    let dst = Fixture::new();
    let import_outcome = import_pastes(&dst.dao, &export_dir.join(file_name), |_| {});
    assert_eq!(
        import_outcome,
        PasteImportOutcome::Completed {
            success_count: 1,
            total_count: 1,
        }
    );

    let rows = dst.dao.get_paste_data_list(10).unwrap();
    assert_eq!(rows.len(), 1);
    let restored_item = rows[0].paste_appear_item.as_ref().unwrap();
    let paths = get_file_paths(restored_item, &dst.provider);
    assert_eq!(paths.len(), 3);
    // The untouched valid sibling kept its exact name; the backslash sibling was deduplicated.
    assert_eq!(
        paths[0].file_name().and_then(|s| s.to_str()),
        Some("client_invoice(1).pdf")
    );
    assert_eq!(fs::read(&paths[0]).unwrap(), b"bs-file");
    assert_eq!(
        paths[1].file_name().and_then(|s| s.to_str()),
        Some("client_invoice.pdf")
    );
    assert_eq!(fs::read(&paths[1]).unwrap(), b"valid-file");
    assert_eq!(paths[2].file_name().and_then(|s| s.to_str()), Some("dir_1"));
    assert_eq!(
        fs::read(paths[2].join("sub_note.txt")).unwrap(),
        b"valid-child"
    );
    assert_eq!(
        fs::read(paths[2].join("sub_note(1).txt")).unwrap(),
        b"bs-child"
    );

    // If the referenced backslash child is renamed/removed on disk before export, the stale
    // record is skipped instead of fabricating a non-existent tree node in the archive.
    fs::remove_file(bs_dir.join(r"sub\note.txt")).unwrap();
    let stale_export_dir = src.dir.path().join("stale_exports");
    fs::create_dir_all(&stale_export_dir).unwrap();
    let stale_outcome = export_pastes(
        &src.dao,
        &PasteExportRequest {
            types: all_types(),
            only_tagged: false,
            max_file_size_bytes: None,
            export_dir: stale_export_dir.clone(),
        },
        |_| {},
    );
    assert_eq!(stale_outcome, PasteExportOutcome::Empty);
    assert_eq!(fs::read_dir(&stale_export_dir).unwrap().count(), 0);
}

#[cfg(unix)]
#[test]
fn export_skips_symlinks_in_referenced_dirs_and_top_level_without_aborting() {
    use std::os::unix::fs::symlink;

    let src = Fixture::new();

    // External files/dirs outside the referenced directory that symlinks point to.
    let external_dir = src.dir.path().join("external_dir");
    fs::create_dir_all(&external_dir).unwrap();
    fs::write(external_dir.join("secret.txt"), b"must-not-export").unwrap();
    let external_file = src.dir.path().join("external_secret.txt");
    fs::write(&external_file, b"secret-file").unwrap();

    // Paste 1: referenced directory containing regular files + directory symlink +
    // dangling symlink + file symlink + nested dangling symlink + symlink cycle.
    let ref_root = src.dir.path().join("refs");
    let project_dir = ref_root.join("project");
    fs::create_dir_all(project_dir.join("sub")).unwrap();
    fs::write(project_dir.join("keep.txt"), b"keep").unwrap();
    fs::write(project_dir.join("sub/nested.txt"), b"nested").unwrap();
    symlink(&external_dir, project_dir.join("dir_link")).unwrap();
    symlink(
        src.dir.path().join("does_not_exist"),
        project_dir.join("dangling_link"),
    )
    .unwrap();
    symlink(&external_file, project_dir.join("file_link")).unwrap();
    symlink(
        src.dir.path().join("missing_nested"),
        project_dir.join("sub/sub_dangling"),
    )
    .unwrap();
    symlink(&project_dir, project_dir.join("self_loop")).unwrap();

    let project_tree = FileInfoTree::Dir {
        tree: IndexMap::from([
            (
                "keep.txt".into(),
                FileInfoTree::File {
                    size: 4,
                    hash: "h-keep".into(),
                },
            ),
            (
                "file_link".into(),
                FileInfoTree::File {
                    size: 11,
                    hash: "h-link".into(),
                },
            ),
            (
                "sub".into(),
                FileInfoTree::Dir {
                    tree: IndexMap::from([(
                        "nested.txt".into(),
                        FileInfoTree::File {
                            size: 6,
                            hash: "h-nested".into(),
                        },
                    )]),
                    size: 6,
                    hash: "h-sub".into(),
                },
            ),
        ]),
        size: 21,
        hash: "h-project".into(),
    };
    let dir_paste_item = create::files(
        Vec::new(),
        Some(ref_root.to_string_lossy().into_owned()),
        vec!["project".into()],
        IndexMap::from([("project".into(), project_tree)]),
        None,
    );
    let dir_paste = PasteData {
        app_instance_id: "unix-app".into(),
        paste_type: PasteType::FILE.code,
        size: dir_paste_item.size,
        hash: dir_paste_item.hash.clone(),
        paste_appear_item: Some(PasteItem::Files(dir_paste_item)),
        paste_state: paste_state::LOADED,
        create_time: 1_700_000_010_000,
        ..PasteData::default()
    };
    src.dao
        .create_paste_data(&dir_paste, Some(paste_state::LOADED))
        .unwrap();

    // Paste 2: top-level directory symlink (previously triggered EISDIR and aborted export).
    symlink(&external_dir, ref_root.join("top_dir_link")).unwrap();
    let top_dir_link_item = create::files(
        Vec::new(),
        Some(ref_root.to_string_lossy().into_owned()),
        vec!["top_dir_link".into()],
        IndexMap::from([(
            "top_dir_link".into(),
            FileInfoTree::File {
                size: 10,
                hash: "h-top-dir-link".into(),
            },
        )]),
        None,
    );
    let top_dir_link_paste = PasteData {
        app_instance_id: "unix-app".into(),
        paste_type: PasteType::FILE.code,
        size: top_dir_link_item.size,
        hash: top_dir_link_item.hash.clone(),
        paste_appear_item: Some(PasteItem::Files(top_dir_link_item)),
        paste_state: paste_state::LOADED,
        create_time: 1_700_000_011_000,
        ..PasteData::default()
    };
    src.dao
        .create_paste_data(&top_dir_link_paste, Some(paste_state::LOADED))
        .unwrap();

    // Paste 3: top-level dangling symlink.
    symlink(
        src.dir.path().join("missing_top_target"),
        ref_root.join("top_dangling"),
    )
    .unwrap();
    let top_dangling_item = create::files(
        Vec::new(),
        Some(ref_root.to_string_lossy().into_owned()),
        vec!["top_dangling".into()],
        IndexMap::from([(
            "top_dangling".into(),
            FileInfoTree::File {
                size: 10,
                hash: "h-top-dangling".into(),
            },
        )]),
        None,
    );
    let top_dangling_paste = PasteData {
        app_instance_id: "unix-app".into(),
        paste_type: PasteType::FILE.code,
        size: top_dangling_item.size,
        hash: top_dangling_item.hash.clone(),
        paste_appear_item: Some(PasteItem::Files(top_dangling_item)),
        paste_state: paste_state::LOADED,
        create_time: 1_700_000_012_000,
        ..PasteData::default()
    };
    src.dao
        .create_paste_data(&top_dangling_paste, Some(paste_state::LOADED))
        .unwrap();

    // Paste 4: multi-item paste whose appear item is 10-byte text and whose collection carries
    // a directory with a pruned symlink, verifying record-level total size preserves all items
    // while keeping the primary item's hash intact.
    let multi_appear = create::text(Vec::new(), "0123456789".into(), None);
    let multi_appear_hash = multi_appear.hash.clone();
    let multi_collection_tree = FileInfoTree::Dir {
        tree: IndexMap::from([
            (
                "keep.txt".into(),
                FileInfoTree::File {
                    size: 4,
                    hash: "h-keep".into(),
                },
            ),
            (
                "file_link".into(),
                FileInfoTree::File {
                    size: 11,
                    hash: "h-link".into(),
                },
            ),
            (
                "sub".into(),
                FileInfoTree::Dir {
                    tree: IndexMap::from([(
                        "nested.txt".into(),
                        FileInfoTree::File {
                            size: 6,
                            hash: "h-nested".into(),
                        },
                    )]),
                    size: 6,
                    hash: "h-sub".into(),
                },
            ),
        ]),
        size: 21,
        hash: "h-project-col".into(),
    };
    let multi_col_files = create::files(
        Vec::new(),
        Some(ref_root.to_string_lossy().into_owned()),
        vec!["project".into()],
        IndexMap::from([("project".into(), multi_collection_tree)]),
        None,
    );
    let multi_col_orig_hash = multi_col_files.hash.clone();
    let multi_paste = PasteData {
        app_instance_id: "unix-app".into(),
        paste_type: PasteType::TEXT.code,
        size: multi_appear.size + multi_col_files.size,
        hash: multi_appear_hash.clone(),
        paste_appear_item: Some(PasteItem::Text(multi_appear)),
        paste_collection: PasteCollection {
            paste_items: vec![PasteItem::Files(multi_col_files)],
        },
        paste_state: paste_state::LOADED,
        create_time: 1_700_000_013_000,
        ..PasteData::default()
    };
    src.dao
        .create_paste_data(&multi_paste, Some(paste_state::LOADED))
        .unwrap();

    let export_dir = src.dir.path().join("exports");
    fs::create_dir_all(&export_dir).unwrap();
    let PasteExportOutcome::Success {
        file_name,
        exported_count,
    } = export_pastes(
        &src.dao,
        &PasteExportRequest {
            types: all_types(),
            only_tagged: false,
            max_file_size_bytes: None,
            export_dir: export_dir.clone(),
        },
        |_| {},
    )
    else {
        panic!("expected successful export despite symlinks");
    };
    assert_eq!(exported_count, 2);

    let archive_path = export_dir.join(&file_name);
    assert!(archive_path.exists());

    // Inspect archive entries directly: none of the symlinks or external targets may appear.
    let mut archive = ZipArchive::new(BufReader::new(File::open(&archive_path).unwrap())).unwrap();
    let mut names = Vec::new();
    for i in 0..archive.len() {
        let entry = archive.by_index_raw(i).unwrap();
        names.push(entry.name().unwrap().into_owned());
    }
    assert!(names.iter().any(|n| n == "unix-app/1/project/keep.txt"));
    assert!(
        names
            .iter()
            .any(|n| n == "unix-app/1/project/sub/nested.txt")
    );
    for forbidden in [
        "dir_link",
        "dangling_link",
        "file_link",
        "sub_dangling",
        "self_loop",
        "top_dir_link",
        "top_dangling",
        "secret.txt",
        "external_secret.txt",
    ] {
        assert!(
            !names.iter().any(|n| n.contains(forbidden)),
            "archive must not contain symlink entry {forbidden:?}; entries: {names:?}"
        );
    }

    // Round-trip import verifies the exported backup restores cleanly.
    let dst = Fixture::new();
    assert_eq!(
        import_pastes(&dst.dao, &archive_path, |_| {}),
        PasteImportOutcome::Completed {
            success_count: 2,
            total_count: 2,
        }
    );
    let rows = dst.dao.get_paste_data_list(10).unwrap();
    assert_eq!(rows.len(), 2);
    let restored_file_paste = rows
        .iter()
        .find(|r| r.paste_type == PasteType::FILE.code)
        .expect("directory paste restored");
    let restored_paths = get_file_paths(
        restored_file_paste.paste_appear_item.as_ref().unwrap(),
        &dst.provider,
    );
    assert_eq!(restored_paths.len(), 1);
    assert_eq!(
        fs::read_to_string(restored_paths[0].join("keep.txt")).unwrap(),
        "keep"
    );
    assert_eq!(
        fs::read_to_string(restored_paths[0].join("sub/nested.txt")).unwrap(),
        "nested"
    );
    assert!(!restored_paths[0].join("dir_link").exists());
    assert!(!restored_paths[0].join("dangling_link").exists());
    assert!(!restored_paths[0].join("file_link").exists());

    // The pruned symlink tree entry should be removed and hashes/sizes recomputed consistently.
    let expected_pruned_dir_hash = codec::hash_strings(&["h-keep", "h-sub"]);
    let expected_pruned_item_hash = codec::hash_strings(&[expected_pruned_dir_hash.as_str()]);
    let PasteItem::Files(restored_files) = restored_file_paste.paste_appear_item.as_ref().unwrap()
    else {
        panic!("expected Files item");
    };
    let Some(FileInfoTree::Dir {
        tree: restored_tree,
        size: restored_dir_size,
        hash: restored_dir_hash,
    }) = restored_files.file_info_tree_map.get("project")
    else {
        panic!("expected project dir tree");
    };
    assert!(!restored_tree.contains_key("file_link"));
    assert!(restored_tree.contains_key("keep.txt"));
    assert_eq!(*restored_dir_size, 10);
    assert_eq!(restored_dir_hash, &expected_pruned_dir_hash);
    assert_ne!(restored_dir_hash, "h-project");
    assert_eq!(restored_files.size, 10);
    assert_eq!(restored_files.count, 2);
    assert_eq!(restored_files.hash, expected_pruned_item_hash);
    assert_eq!(restored_file_paste.size, 10);
    assert_eq!(restored_file_paste.hash, expected_pruned_item_hash);

    // Multi-item paste preserves total size across both appear and collection items, keeps
    // the text primary hash, and recomputes the pruned collection item's hash.
    let restored_multi = rows
        .iter()
        .find(|r| r.paste_type == PasteType::TEXT.code)
        .expect("multi-item paste restored");
    assert_eq!(restored_multi.size, 20);
    assert_eq!(restored_multi.hash, multi_appear_hash);
    let PasteItem::Files(restored_col_files) = &restored_multi.paste_collection.paste_items[0]
    else {
        panic!("expected collection Files item");
    };
    assert_eq!(restored_col_files.size, 10);
    assert_eq!(restored_col_files.count, 2);
    assert_eq!(restored_col_files.hash, expected_pruned_item_hash);
    assert_ne!(restored_col_files.hash, multi_col_orig_hash);
}

#[test]
fn export_enforces_shared_archive_limits_for_round_trip_import() {
    let src = Fixture::new();
    let ref_dir = src.dir.path().join("limit_refs");
    fs::create_dir_all(&ref_dir).unwrap();
    fs::write(ref_dir.join("big.bin"), vec![b'x'; 2048]).unwrap();
    let file_item = create::files(
        Vec::new(),
        Some(ref_dir.to_string_lossy().into_owned()),
        vec!["big.bin".into()],
        IndexMap::from([(
            "big.bin".into(),
            FileInfoTree::File {
                size: 2048,
                hash: "h-big".into(),
            },
        )]),
        None,
    );
    let file_paste = PasteData {
        app_instance_id: "peer-lim".into(),
        paste_type: PasteType::FILE.code,
        size: file_item.size,
        hash: file_item.hash.clone(),
        paste_appear_item: Some(PasteItem::Files(file_item)),
        paste_state: paste_state::LOADED,
        create_time: 1_700_000_020_000,
        ..PasteData::default()
    };
    src.dao
        .create_paste_data(&file_paste, Some(paste_state::LOADED))
        .unwrap();
    let encoded_line_len = STANDARD
        .encode(file_paste.to_stored_json().as_bytes())
        .len();
    let paste_data_len = (encoded_line_len + 1) as u64;

    let req_for = |dir: PathBuf| PasteExportRequest {
        types: all_types(),
        only_tagged: false,
        max_file_size_bytes: None,
        export_dir: dir,
    };

    // 1. Entry limit exceeded: export fails and cleans up the partial archive.
    let out_entry = src.dir.path().join("out_entry");
    fs::create_dir_all(&out_entry).unwrap();
    let res = export_pastes_with_limits(
        &src.dao,
        &req_for(out_entry.clone()),
        ArchiveLimits {
            max_entry_bytes: 2047,
            max_total_bytes: 1024 * 1024,
            max_paste_data_line_bytes: 64 * 1024,
        },
        &mut |_| {},
    );
    assert!(
        matches!(res, PasteExportOutcome::Failed { ref message } if message.contains("maximum uncompressed size")),
        "expected Failed for entry limit, got {res:?}"
    );
    assert_eq!(fs::read_dir(&out_entry).unwrap().count(), 0);

    // 2. Total limit exceeded: export fails and cleans up the partial archive.
    let out_total = src.dir.path().join("out_total");
    fs::create_dir_all(&out_total).unwrap();
    let res = export_pastes_with_limits(
        &src.dao,
        &req_for(out_total.clone()),
        ArchiveLimits {
            max_entry_bytes: 4096,
            max_total_bytes: 2048 + paste_data_len - 1,
            max_paste_data_line_bytes: 64 * 1024,
        },
        &mut |_| {},
    );
    assert!(
        matches!(res, PasteExportOutcome::Failed { ref message } if message.contains("total uncompressed size")),
        "expected Failed for total limit, got {res:?}"
    );
    assert_eq!(fs::read_dir(&out_total).unwrap().count(), 0);

    // 3. `paste.data` line limit exceeded: export fails and cleans up.
    let out_line = src.dir.path().join("out_line");
    fs::create_dir_all(&out_line).unwrap();
    let res = export_pastes_with_limits(
        &src.dao,
        &req_for(out_line.clone()),
        ArchiveLimits {
            max_entry_bytes: 4096,
            max_total_bytes: 1024 * 1024,
            max_paste_data_line_bytes: encoded_line_len - 1,
        },
        &mut |_| {},
    );
    assert!(
        matches!(res, PasteExportOutcome::Failed { ref message } if message.contains("paste.data line exceeds maximum size")),
        "expected Failed for line limit, got {res:?}"
    );
    assert_eq!(fs::read_dir(&out_line).unwrap().count(), 0);

    // 4. Exact shared boundary: export succeeds and round-trips cleanly with identical limits.
    let exact_limits = ArchiveLimits {
        max_entry_bytes: 2048,
        max_total_bytes: 2048 + paste_data_len,
        max_paste_data_line_bytes: encoded_line_len,
    };
    let out_ok = src.dir.path().join("out_ok");
    fs::create_dir_all(&out_ok).unwrap();
    let PasteExportOutcome::Success {
        file_name,
        exported_count,
    } = export_pastes_with_limits(
        &src.dao,
        &req_for(out_ok.clone()),
        exact_limits,
        &mut |_| {},
    )
    else {
        panic!("expected Success at exact shared ArchiveLimits boundary");
    };
    assert_eq!(exported_count, 1);

    let dst = Fixture::new();
    assert_eq!(
        import_pastes_with_limits(
            &dst.dao,
            &out_ok.join(&file_name),
            exact_limits,
            &mut |_| {}
        ),
        PasteImportOutcome::Completed {
            success_count: 1,
            total_count: 1,
        }
    );
}

fn make_single_file_paste(app_id: &str, name: &str, size: i64, create_time: i64) -> PasteData {
    let item = create::files(
        Vec::new(),
        None,
        vec![format!("{app_id}/2026-12-27/1/{name}")],
        IndexMap::from([(
            name.into(),
            FileInfoTree::File {
                size,
                hash: format!("h-{name}"),
            },
        )]),
        None,
    );
    PasteData {
        app_instance_id: app_id.into(),
        paste_type: PasteType::FILE.code,
        size: item.size,
        hash: item.hash.clone(),
        paste_appear_item: Some(PasteItem::Files(item)),
        paste_state: paste_state::LOADED,
        create_time,
        ..PasteData::default()
    }
}

/// Patches every Local File Header (0x04034b50) and Central Directory Header (0x02014b50)
/// whose declared uncompressed size matches `from_size` to `spoofed_size`, simulating a
/// header-spoofing ZIP bomb that claims a tiny size while its DEFLATE stream expands far past
/// the limit.
fn patch_zip_uncompressed_size(zip_bytes: &mut [u8], from_size: u32, spoofed_size: u32) {
    let from = from_size.to_le_bytes();
    let to = spoofed_size.to_le_bytes();
    let mut patched_local = 0usize;
    let mut patched_central = 0usize;
    for i in 0..zip_bytes.len().saturating_sub(30) {
        if &zip_bytes[i..i + 4] == b"PK\x03\x04" && zip_bytes[i + 22..i + 26] == from {
            zip_bytes[i + 22..i + 26].copy_from_slice(&to);
            patched_local += 1;
        }
        if i + 28 <= zip_bytes.len()
            && &zip_bytes[i..i + 4] == b"PK\x01\x02"
            && zip_bytes[i + 24..i + 28] == from
        {
            zip_bytes[i + 24..i + 28].copy_from_slice(&to);
            patched_central += 1;
        }
    }
    assert!(patched_local >= 1, "expected local file header match");
    assert!(patched_central >= 1, "expected central directory match");
}

#[test]
fn import_rejects_oversized_zip_entry_including_spoofed_header_zip_bomb() {
    let payload_len = 8 * 1024usize;
    let bomb_payload = vec![0u8; payload_len];
    let paste = make_single_file_paste(
        "peer-bomb",
        "bomb.bin",
        payload_len as i64,
        1_700_000_000_000,
    );
    let paste_line = STANDARD.encode(paste.to_stored_json().as_bytes());
    let paste_data_bytes = format!("{paste_line}\n");

    let dir = tempfile::tempdir().unwrap();
    let archive_path = dir.path().join("bomb.data");
    {
        let mut zip = ZipWriter::new(File::create(&archive_path).unwrap());
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        zip.start_file("peer-bomb/1/bomb.bin", opts).unwrap();
        zip.write_all(&bomb_payload).unwrap();
        zip.start_file("paste.data", opts).unwrap();
        zip.write_all(paste_data_bytes.as_bytes()).unwrap();
        zip.start_file("1.count", opts).unwrap();
        zip.finish().unwrap();
    }

    // Exact boundary: `max_entry_bytes == payload_len` succeeds.
    let dst_ok = Fixture::new();
    let exact_limits = ArchiveLimits {
        max_entry_bytes: payload_len as u64,
        max_total_bytes: (payload_len + paste_data_bytes.len()) as u64,
        max_paste_data_line_bytes: 64 * 1024,
    };
    let ok_outcome =
        import_pastes_with_limits(&dst_ok.dao, &archive_path, exact_limits, &mut |_| {});
    assert_eq!(
        ok_outcome,
        PasteImportOutcome::Completed {
            success_count: 1,
            total_count: 1,
        }
    );

    // One byte below payload size: rejected upfront by single-entry limit.
    let dst_reject = Fixture::new();
    let tight_limits = ArchiveLimits {
        max_entry_bytes: (payload_len - 1) as u64,
        max_total_bytes: 1024 * 1024,
        max_paste_data_line_bytes: 64 * 1024,
    };
    let reject_outcome =
        import_pastes_with_limits(&dst_reject.dao, &archive_path, tight_limits, &mut |_| {});
    let PasteImportOutcome::Failed { message } = reject_outcome else {
        panic!("expected Failed for oversized entry, got {reject_outcome:?}");
    };
    assert!(
        message.contains("maximum uncompressed size"),
        "unexpected error message: {message}"
    );
    assert!(dst_reject.dao.get_paste_data_list(10).unwrap().is_empty());
    assert!(
        !dst_reject
            .provider
            .resolve(AppFileType::File)
            .join("peer-bomb")
            .exists()
    );

    // Spoofed ZIP headers claiming uncompressed size = 16 bytes while DEFLATE stream expands
    // to 8 KiB: the entry must be rejected with zero rows imported and no partial file left.
    let mut raw_zip = fs::read(&archive_path).unwrap();
    patch_zip_uncompressed_size(&mut raw_zip, payload_len as u32, 16);
    let spoofed_path = dir.path().join("spoofed-bomb.data");
    fs::write(&spoofed_path, &raw_zip).unwrap();

    let dst_spoof = Fixture::new();
    let spoof_limits = ArchiveLimits {
        max_entry_bytes: 1024,
        max_total_bytes: 1024 * 1024,
        max_paste_data_line_bytes: 64 * 1024,
    };
    let spoof_outcome =
        import_pastes_with_limits(&dst_spoof.dao, &spoofed_path, spoof_limits, &mut |_| {});
    assert!(
        matches!(
            spoof_outcome,
            PasteImportOutcome::Failed { .. }
                | PasteImportOutcome::Completed {
                    success_count: 0,
                    total_count: 1
                }
        ),
        "spoofed-header ZIP bomb must not import any record, got {spoof_outcome:?}"
    );
    assert!(dst_spoof.dao.get_paste_data_list(10).unwrap().is_empty());
    assert!(
        !dst_spoof
            .provider
            .resolve(AppFileType::File)
            .join("peer-bomb")
            .exists(),
        "partial extracted bomb files must be cleaned up"
    );

    // `paste.data` itself exceeding `max_entry_bytes` is also rejected.
    let dst_meta = Fixture::new();
    let meta_limits = ArchiveLimits {
        max_entry_bytes: (paste_data_bytes.len() - 1) as u64,
        max_total_bytes: 1024 * 1024,
        max_paste_data_line_bytes: 64 * 1024,
    };
    let meta_outcome =
        import_pastes_with_limits(&dst_meta.dao, &archive_path, meta_limits, &mut |_| {});
    assert!(
        matches!(meta_outcome, PasteImportOutcome::Failed { ref message } if message.contains("maximum uncompressed size")),
        "expected Failed when paste.data exceeds entry limit, got {meta_outcome:?}"
    );
}

#[test]
fn copy_bounded_to_file_stops_at_limit_plus_one_and_cleans_up() {
    struct CountingZeroStream {
        remaining: usize,
        bytes_read: usize,
    }
    impl Read for CountingZeroStream {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = buf.len().min(self.remaining);
            buf[..n].fill(0);
            self.remaining -= n;
            self.bytes_read += n;
            Ok(n)
        }
    }

    struct FailAfterStream {
        remaining: usize,
        failed: bool,
    }
    impl Read for FailAfterStream {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.remaining == 0 {
                self.failed = true;
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "simulated late CRC mismatch",
                ));
            }
            let n = buf.len().min(self.remaining);
            buf[..n].fill(0x55);
            self.remaining -= n;
            Ok(n)
        }
    }

    let dir = tempfile::tempdir().unwrap();

    // Single-entry limit: 1 MiB stream capped at 1024 bytes must stop at exactly 1025 bytes.
    let mut entry_quota = ImportQuota::new(ArchiveLimits {
        max_entry_bytes: 1024,
        max_total_bytes: 4096,
        max_paste_data_line_bytes: 64 * 1024,
    });
    let entry_out = dir.path().join("entry-bomb.bin");
    let mut entry_stream = CountingZeroStream {
        remaining: 1024 * 1024,
        bytes_read: 0,
    };
    let err =
        copy_bounded_to_file(&mut entry_stream, &entry_out, true, &mut entry_quota).unwrap_err();
    assert!(
        matches!(err, ExtractError::EntryTooLarge { limit: 1024 }),
        "expected EntryTooLarge, got {err}"
    );
    assert_eq!(entry_stream.bytes_read, 1025);
    assert!(
        !entry_out.exists(),
        "partial oversized file must be deleted"
    );

    // Total extraction limit: after 1000 bytes extracted, remaining budget is 500 bytes, so a
    // 1 MiB stream must stop at exactly 501 bytes and report TotalLimitExceeded.
    let mut total_quota = ImportQuota::new(ArchiveLimits {
        max_entry_bytes: 2048,
        max_total_bytes: 1500,
        max_paste_data_line_bytes: 64 * 1024,
    });
    let first_out = dir.path().join("ok.bin");
    let mut first_stream = CountingZeroStream {
        remaining: 1000,
        bytes_read: 0,
    };
    copy_bounded_to_file(&mut first_stream, &first_out, true, &mut total_quota).unwrap();
    assert_eq!(first_stream.bytes_read, 1000);
    assert_eq!(fs::metadata(&first_out).unwrap().len(), 1000);

    let second_out = dir.path().join("total-bomb.bin");
    let mut second_stream = CountingZeroStream {
        remaining: 1024 * 1024,
        bytes_read: 0,
    };
    let err =
        copy_bounded_to_file(&mut second_stream, &second_out, true, &mut total_quota).unwrap_err();
    assert!(
        matches!(err, ExtractError::TotalLimitExceeded { limit: 1500 }),
        "expected TotalLimitExceeded, got {err}"
    );
    assert_eq!(second_stream.bytes_read, 501);
    assert!(
        !second_out.exists(),
        "partial file exceeding total budget must be deleted"
    );

    // Late-failing stream (e.g. CRC mismatch at EOF) must still charge all consumed bytes
    // against the cumulative quota and clean up its partial output file.
    let mut crc_quota = ImportQuota::new(ArchiveLimits {
        max_entry_bytes: 2048,
        max_total_bytes: 1000,
        max_paste_data_line_bytes: 64 * 1024,
    });
    let crc_out = dir.path().join("late-crc.bin");
    let mut failing_stream = FailAfterStream {
        remaining: 600,
        failed: false,
    };
    let err =
        copy_bounded_to_file(&mut failing_stream, &crc_out, true, &mut crc_quota).unwrap_err();
    assert!(matches!(err, ExtractError::Io(_)));
    assert!(failing_stream.failed);
    assert_eq!(crc_quota.extracted_total_bytes, 600);
    assert_eq!(crc_quota.remaining_total_bytes(), 400);
    assert!(!crc_out.exists());
}

/// Corrupts CRC32 consistently in both Local and Central headers for entries whose declared
/// uncompressed size equals `target_size`, so `zip` passes header consistency checks and only
/// reports a CRC mismatch after decompressing the entire entry up to EOF.
fn corrupt_zip_crc_for_size(zip_bytes: &mut [u8], target_size: u32) {
    let size_le = target_size.to_le_bytes();
    let mut patched_local = 0usize;
    let mut patched_central = 0usize;
    for i in 0..zip_bytes.len().saturating_sub(30) {
        if &zip_bytes[i..i + 4] == b"PK\x03\x04" && zip_bytes[i + 22..i + 26] == size_le {
            zip_bytes[i + 14] ^= 0xFF;
            patched_local += 1;
        }
        if i + 28 <= zip_bytes.len()
            && &zip_bytes[i..i + 4] == b"PK\x01\x02"
            && zip_bytes[i + 24..i + 28] == size_le
        {
            zip_bytes[i + 16] ^= 0xFF;
            patched_central += 1;
        }
    }
    assert!(patched_local >= 1, "expected local file header match");
    assert!(patched_central >= 1, "expected central directory match");
}

#[test]
fn import_rejects_archive_exceeding_total_extracted_bytes_limit() {
    let p1 = make_single_file_paste("peer-tot", "f1.bin", 600, 1_700_000_001_000);
    let p2 = make_single_file_paste("peer-tot", "f2.bin", 600, 1_700_000_002_000);
    let p3 = make_single_file_paste("peer-tot", "f3.bin", 600, 1_700_000_003_000);
    let paste_data = format!(
        "{}\n{}\n{}\n",
        STANDARD.encode(p1.to_stored_json().as_bytes()),
        STANDARD.encode(p2.to_stored_json().as_bytes()),
        STANDARD.encode(p3.to_stored_json().as_bytes()),
    );

    let dir = tempfile::tempdir().unwrap();
    let archive_path = dir.path().join("total-limit.data");
    {
        let mut zip = ZipWriter::new(File::create(&archive_path).unwrap());
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        zip.start_file("peer-tot/1/f1.bin", opts).unwrap();
        zip.write_all(&vec![b'a'; 600]).unwrap();
        zip.start_file("peer-tot/2/f2.bin", opts).unwrap();
        zip.write_all(&vec![b'b'; 600]).unwrap();
        zip.start_file("peer-tot/3/f3.bin", opts).unwrap();
        zip.write_all(&vec![b'c'; 600]).unwrap();
        zip.start_file("paste.data", opts).unwrap();
        zip.write_all(paste_data.as_bytes()).unwrap();
        zip.start_file("3.count", opts).unwrap();
        zip.finish().unwrap();
    }

    // Exact cumulative limit for `paste.data` + 3 * 600 bytes succeeds.
    let dst_ok = Fixture::new();
    let ok_limits = ArchiveLimits {
        max_entry_bytes: 2048,
        max_total_bytes: (paste_data.len() + 1800) as u64,
        max_paste_data_line_bytes: 64 * 1024,
    };
    assert_eq!(
        import_pastes_with_limits(&dst_ok.dao, &archive_path, ok_limits, &mut |_| {}),
        PasteImportOutcome::Completed {
            success_count: 3,
            total_count: 3,
        }
    );

    // Allow `paste.data` + first two files (1200 bytes), rejecting the 3rd file on total cap.
    let dst_cap = Fixture::new();
    let cap_limits = ArchiveLimits {
        max_entry_bytes: 2048,
        max_total_bytes: (paste_data.len() + 1200) as u64,
        max_paste_data_line_bytes: 64 * 1024,
    };
    let outcome = import_pastes_with_limits(&dst_cap.dao, &archive_path, cap_limits, &mut |_| {});
    let PasteImportOutcome::Failed { message } = outcome else {
        panic!("expected Failed for exceeding total extraction limit, got {outcome:?}");
    };
    assert!(
        message.contains("total uncompressed size"),
        "unexpected error message: {message}"
    );
    // Only the first two completed pastes should remain active; the 3rd was reclaimed.
    let rows = dst_cap.dao.get_paste_data_list(10).unwrap();
    assert_eq!(rows.len(), 2);
    // Ensure no 3rd file remains on disk under managed storage.
    let mut extracted_files = Vec::new();
    for row in &rows {
        extracted_files.extend(get_file_paths(
            row.paste_appear_item.as_ref().unwrap(),
            &dst_cap.provider,
        ));
    }
    assert_eq!(extracted_files.len(), 2);
    assert!(
        extracted_files
            .iter()
            .all(|p| p.file_name().and_then(|s| s.to_str()) != Some("f3.bin"))
    );

    // Corrupt CRC32 on all three 600-byte entries: entry 1 consumes 600 bytes before failing
    // CRC at EOF, leaving only 300 bytes of total budget so entry 2 aborts on total cap
    // instead of silently bypassing the cumulative limit across skipped records.
    let mut bad_crc_zip = fs::read(&archive_path).unwrap();
    corrupt_zip_crc_for_size(&mut bad_crc_zip, 600);
    let bad_crc_path = dir.path().join("bad-crc-total.data");
    fs::write(&bad_crc_path, &bad_crc_zip).unwrap();

    let dst_crc = Fixture::new();
    let crc_limits = ArchiveLimits {
        max_entry_bytes: 2048,
        max_total_bytes: (paste_data.len() + 900) as u64,
        max_paste_data_line_bytes: 64 * 1024,
    };
    let crc_outcome =
        import_pastes_with_limits(&dst_crc.dao, &bad_crc_path, crc_limits, &mut |_| {});
    let PasteImportOutcome::Failed { message } = crc_outcome else {
        panic!("expected Failed when CRC-failing entries exhaust total quota, got {crc_outcome:?}");
    };
    assert!(
        message.contains("total uncompressed size"),
        "unexpected error message: {message}"
    );
    assert!(dst_crc.dao.get_paste_data_list(10).unwrap().is_empty());
}

#[test]
fn import_rejects_paste_data_line_exceeding_max_line_bytes() {
    let text_item = create::text(Vec::new(), "bounded line payload".into(), None);
    let paste = PasteData {
        app_instance_id: "peer-line".into(),
        paste_type: PasteType::TEXT.code,
        size: text_item.size,
        hash: text_item.hash.clone(),
        paste_appear_item: Some(PasteItem::Text(text_item)),
        paste_state: paste_state::LOADED,
        create_time: 1_700_000_000_000,
        ..PasteData::default()
    };
    let encoded_line = STANDARD.encode(paste.to_stored_json().as_bytes());
    let line_len = encoded_line.len();

    let dir = tempfile::tempdir().unwrap();
    // Use CRLF to verify `\r\n` does not trigger a false positive at the exact byte boundary.
    let crlf_archive = dir.path().join("crlf-exact.data");
    {
        let mut zip = ZipWriter::new(File::create(&crlf_archive).unwrap());
        let opts = SimpleFileOptions::default();
        zip.start_file("paste.data", opts).unwrap();
        zip.write_all(format!("{encoded_line}\r\n").as_bytes())
            .unwrap();
        zip.start_file("1.count", opts).unwrap();
        zip.finish().unwrap();
    }

    // Exact line length boundary succeeds.
    let dst_exact = Fixture::new();
    let exact_limits = ArchiveLimits {
        max_entry_bytes: 1024 * 1024,
        max_total_bytes: 1024 * 1024,
        max_paste_data_line_bytes: line_len,
    };
    assert_eq!(
        import_pastes_with_limits(&dst_exact.dao, &crlf_archive, exact_limits, &mut |_| {}),
        PasteImportOutcome::Completed {
            success_count: 1,
            total_count: 1,
        }
    );

    // One byte tighter than the encoded line rejects the archive cleanly.
    let dst_over = Fixture::new();
    let tight_limits = ArchiveLimits {
        max_entry_bytes: 1024 * 1024,
        max_total_bytes: 1024 * 1024,
        max_paste_data_line_bytes: line_len - 1,
    };
    let outcome =
        import_pastes_with_limits(&dst_over.dao, &crlf_archive, tight_limits, &mut |_| {});
    let PasteImportOutcome::Failed { message } = outcome else {
        panic!("expected Failed for oversized paste.data line, got {outcome:?}");
    };
    assert!(
        message.contains("paste.data line exceeds maximum size"),
        "unexpected error message: {message}"
    );
    assert!(dst_over.dao.get_paste_data_list(10).unwrap().is_empty());

    // Verify `read_bounded_line` stops reading promptly on a huge newline-free stream
    // instead of buffering the whole line into memory.
    struct CountingReader {
        remaining: usize,
        bytes_read: usize,
    }
    impl Read for CountingReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = buf.len().min(self.remaining);
            buf[..n].fill(b'A');
            self.remaining -= n;
            self.bytes_read += n;
            Ok(n)
        }
    }
    let mut reader = BufReader::with_capacity(
        32,
        CountingReader {
            remaining: 1024 * 1024,
            bytes_read: 0,
        },
    );
    let err = read_bounded_line(&mut reader, 64).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    assert!(
        reader.into_inner().bytes_read <= 128,
        "bounded line reader must stop reading without consuming the whole stream"
    );
}

#[test]
fn import_sanitizes_disallowed_and_companion_native_formats() {
    use crosspaste_core::paste::native_formats::{
        MAX_NATIVE_FORMATS_TOTAL_BYTES, NativeFormatEntry, decode_native_formats,
        encode_native_formats, format_ids,
    };

    let dir = tempfile::tempdir().unwrap();
    let archive_path = dir.path().join("native-formats-sanitize.data");

    let mut primary = PasteItem::Html(create::html(vec![], "<p>slide</p>".into(), None));
    primary.set_native_formats(serde_json::json!([
        {
            "id": format_ids::OFFICE_GVML,
            "data": STANDARD.encode([1u8, 2, 3, 4]),
        },
        {
            "id": "evil.unallowlisted.format",
            "data": STANDARD.encode([9u8; 16]),
        }
    ]));

    let valid_encoded = encode_native_formats(
        &[NativeFormatEntry {
            id: format_ids::OFFICE_ART_TEXT.to_owned(),
            data: vec![5, 6, 7],
        }],
        MAX_NATIVE_FORMATS_TOTAL_BYTES,
    )
    .unwrap();
    let mut companion = PasteItem::Text(create::text(vec![], "slide".into(), None));
    companion.set_native_formats(valid_encoded);

    let paste = PasteData {
        id: 1,
        app_instance_id: "peer-import".into(),
        paste_type: PasteType::HTML.code,
        paste_appear_item: Some(primary),
        paste_collection: PasteCollection {
            paste_items: vec![companion],
        },
        size: 17,
        hash: "import-hash".into(),
        paste_state: paste_state::LOADED,
        ..PasteData::default()
    };

    let encoded_line = STANDARD.encode(paste.to_stored_json().as_bytes());
    {
        let file = fs::File::create(&archive_path).unwrap();
        let mut zip = ZipWriter::new(file);
        zip.start_file("paste.data", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(format!("{encoded_line}\n").as_bytes())
            .unwrap();
        zip.finish().unwrap();
    }

    let dst = Fixture::new();
    assert_eq!(
        import_pastes(&dst.dao, &archive_path, &mut |_| {}),
        PasteImportOutcome::Completed {
            success_count: 1,
            total_count: 1,
        }
    );
    let imported = dst.dao.get_paste_data_list(10).unwrap();
    assert_eq!(imported.len(), 1);
    assert_eq!(
        decode_native_formats(imported[0].paste_appear_item.as_ref().unwrap().extra_info()),
        vec![NativeFormatEntry {
            id: format_ids::OFFICE_GVML.to_owned(),
            data: vec![1, 2, 3, 4],
        }]
    );
    assert!(
        decode_native_formats(imported[0].paste_collection.paste_items[0].extra_info()).is_empty(),
        "companion nativeFormats must be stripped on import"
    );
}
