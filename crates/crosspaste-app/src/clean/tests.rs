use std::fs;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use crate::app_info_factory::create_app_info;
use crosspaste_core::paste::{PasteData, PasteItem, PasteType, create, paste_state};
use crosspaste_core::time::now_epoch_millis;
use crosspaste_storage::Database;
use crosspaste_storage::paste::{SqlPasteDao, SqlPasteTagDao};
use crosspaste_storage::path::{AppFileType, UserDataPathProvider};
use crosspaste_storage::task::{PasteTaskExtraInfo, SqlTaskDao, task_status, task_type};
use indexmap::IndexMap;

use crate::config::{AppConfig, ConfigManager};

use super::*;

struct Fixture {
    _dir: tempfile::TempDir,
    provider: Arc<UserDataPathProvider>,
    paste_dao: Arc<SqlPasteDao>,
    tag_dao: Arc<SqlPasteTagDao>,
    task_dao: Arc<SqlTaskDao>,
    config_manager: Arc<ConfigManager>,
}

impl Fixture {
    fn new(config: AppConfig) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(Database::open_in_memory().unwrap());
        let provider = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let paste_dao = Arc::new(SqlPasteDao::new(
            create_app_info("local".into()),
            db.clone(),
            provider.clone(),
        ));
        let tag_dao = Arc::new(SqlPasteTagDao::new(db.clone()));
        let task_dao = Arc::new(SqlTaskDao::new(db));
        let config_manager = Arc::new(ConfigManager::for_user_dir(dir.path(), config));
        Self {
            _dir: dir,
            provider,
            paste_dao,
            tag_dao,
            task_dao,
            config_manager,
        }
    }

    fn insert_item(&self, paste_type: PasteType, size: i64, create_time: i64) -> i64 {
        let item = match paste_type {
            PasteType::IMAGE => {
                let mut f = create::files(
                    Vec::new(),
                    None,
                    vec!["local/2026-01-01/1/img.png".into()],
                    IndexMap::new(),
                    None,
                );
                f.size = size;
                PasteItem::Images(f)
            }
            PasteType::FILE => {
                let mut f = create::files(
                    Vec::new(),
                    None,
                    vec!["local/2026-01-01/1/doc.bin".into()],
                    IndexMap::new(),
                    None,
                );
                f.size = size;
                PasteItem::Files(f)
            }
            _ => {
                let mut t = create::text(Vec::new(), "hello".into(), None);
                t.size = size;
                PasteItem::Text(t)
            }
        };
        let paste = PasteData {
            app_instance_id: "local".into(),
            paste_type: paste_type.code,
            paste_appear_item: Some(item),
            size,
            hash: format!("h-{create_time}-{size}"),
            create_time,
            paste_state: paste_state::LOADED,
            ..PasteData::default()
        };
        self.paste_dao
            .create_paste_data(&paste, Some(paste_state::LOADED))
            .unwrap()
    }
}

#[test]
fn clean_time_entries_match_kotlin() {
    assert_eq!(CLEAN_TIME_OPTIONS.len(), 16);
    assert_eq!(clean_time_by_index(0).days, 1);
    assert_eq!(clean_time_by_index(6).days, 7);
    assert_eq!(clean_time_by_index(6).unit_key, "week");
    assert_eq!(clean_time_by_index(9).days, 30);
    assert_eq!(clean_time_by_index(14).days, 182);
    assert_eq!(clean_time_by_index(15).days, 365);
    assert_eq!(clean_time_by_index(-5).index, 0);
    assert_eq!(clean_time_by_index(99).index, 15);
}

#[test]
fn expiration_cleanup_deletes_old_untagged_images_and_files_only() {
    let now = 1_700_000_000_000i64;
    let mut cfg = AppConfig::default();
    cfg.storage.expiration_cleanup.enabled = true;
    cfg.storage.threshold_cleanup.enabled = false;
    cfg.storage.expiration_cleanup.image_clean_time_index = 6; // 7 days
    cfg.storage.expiration_cleanup.file_clean_time_index = 9; // 30 days
    let f = Fixture::new(cfg);
    let old_img = f.insert_item(PasteType::IMAGE, 100, now - 10 * MILLIS_PER_DAY);
    let tagged_old_img = f.insert_item(PasteType::IMAGE, 100, now - 10 * MILLIS_PER_DAY);
    let fresh_img = f.insert_item(PasteType::IMAGE, 100, now - 2 * MILLIS_PER_DAY);
    let old_file = f.insert_item(PasteType::FILE, 200, now - 35 * MILLIS_PER_DAY);
    let mid_file = f.insert_item(PasteType::FILE, 200, now - 15 * MILLIS_PER_DAY);
    let old_text = f.insert_item(PasteType::TEXT, 50, now - 100 * MILLIS_PER_DAY);

    let tag_id = f.tag_dao.create_paste_tag("keep", 0x00FF00).unwrap();
    f.tag_dao
        .switch_pin_paste_tag(tagged_old_img, tag_id)
        .unwrap();

    let queued = run_paste_cleanup(&f.paste_dao, &f.config_manager, now).unwrap();
    assert_eq!(queued, 2);
    assert!(
        f.paste_dao
            .get_no_delete_paste_data(old_img)
            .unwrap()
            .is_none()
    );
    assert!(
        f.paste_dao
            .get_no_delete_paste_data(old_file)
            .unwrap()
            .is_none()
    );
    assert!(
        f.paste_dao
            .get_no_delete_paste_data(tagged_old_img)
            .unwrap()
            .is_some()
    );
    assert!(
        f.paste_dao
            .get_no_delete_paste_data(fresh_img)
            .unwrap()
            .is_some()
    );
    assert!(
        f.paste_dao
            .get_no_delete_paste_data(mid_file)
            .unwrap()
            .is_some()
    );
    assert!(
        f.paste_dao
            .get_no_delete_paste_data(old_text)
            .unwrap()
            .is_some()
    );
}

#[test]
fn threshold_cleanup_reclaims_oldest_untagged_items_and_drains_files() {
    let now = 1_700_000_000_000i64;
    let mb = 1024 * 1024;
    let mut cfg = AppConfig::default();
    cfg.storage.expiration_cleanup.enabled = false;
    cfg.storage.threshold_cleanup.enabled = true;
    cfg.storage.threshold_cleanup.max_storage_mib = 1; // 1 MiB
    cfg.storage.threshold_cleanup.cleanup_percentage = 50;
    let f = Fixture::new(cfg);
    // Seed a managed file on disk for the oldest item to confirm physical reclamation.
    let oldest_path = f
        .provider
        .resolve(AppFileType::File)
        .join("local/2026-01-01/1/doc.bin");
    fs::create_dir_all(oldest_path.parent().unwrap()).unwrap();
    fs::write(&oldest_path, b"payload").unwrap();

    let oldest = f.insert_item(PasteType::FILE, 800 * 1024, now - 3000);
    let middle = f.insert_item(PasteType::TEXT, 800 * 1024, now - 2000);
    let newest = f.insert_item(PasteType::TEXT, 800 * 1024, now - 1000);
    assert!(3 * 800 * 1024 > mb);

    let queued = run_paste_cleanup(&f.paste_dao, &f.config_manager, now).unwrap();
    assert!(queued >= 1);
    assert!(
        f.paste_dao
            .get_no_delete_paste_data(oldest)
            .unwrap()
            .is_none()
    );
    assert!(
        f.paste_dao
            .get_no_delete_paste_data(newest)
            .unwrap()
            .is_some()
    );
    let _ = middle;

    let reclaimed = drain_delete_paste_tasks(&f.paste_dao, &f.task_dao).unwrap();
    assert_eq!(reclaimed, queued);
    assert!(
        !oldest_path.exists(),
        "managed file must be removed on drain"
    );
    assert!(f.paste_dao.get_delete_paste_data(oldest).unwrap().is_none());
}

#[test]
fn task_cleanup_prunes_old_success_and_failure_tasks() {
    let now = now_epoch_millis();
    let f = Fixture::new(AppConfig::default());
    let empty = PasteTaskExtraInfo::Base(Default::default());
    let old_ok = f
        .task_dao
        .create_task(None, task_type::CLEAN_PASTE_TASK, &empty)
        .unwrap();
    f.task_dao.success_task(old_ok, None).unwrap();
    // Run task cleanup with a simulated clock 10 days ahead of the task's modifyTime.
    run_task_cleanup(&f.task_dao, now + 10 * MILLIS_PER_DAY).unwrap();
    assert!(f.task_dao.get_task(old_ok).unwrap().is_none());

    let recent_fail = f
        .task_dao
        .create_task(None, task_type::CLEAN_PASTE_TASK, &empty)
        .unwrap();
    f.task_dao.failure_task(recent_fail, false, None).unwrap();
    run_task_cleanup(&f.task_dao, now_epoch_millis()).unwrap();
    let kept = f.task_dao.get_task(recent_fail).unwrap().unwrap();
    assert_eq!(kept.status, task_status::FAILURE);
}

#[test]
fn threshold_cleanup_deletes_single_oldest_row_exceeding_target_size() {
    let now = 1_700_000_000_000i64;
    let mb = 1024 * 1024;
    let mut cfg = AppConfig::default();
    cfg.storage.expiration_cleanup.enabled = false;
    cfg.storage.threshold_cleanup.enabled = true;
    cfg.storage.threshold_cleanup.max_storage_mib = 256; // 256 MiB
    cfg.storage.threshold_cleanup.cleanup_percentage = 20;
    let f = Fixture::new(cfg);
    // A single 300 MiB untagged row exceeds max_storage (256 MiB) and alone exceeds the
    // 20% target clean_size (60 MiB). Threshold cleanup must include this boundary row.
    let huge = f.insert_item(PasteType::FILE, 300 * mb, now - 10_000);

    let queued = run_paste_cleanup(&f.paste_dao, &f.config_manager, now).unwrap();
    assert_eq!(queued, 1);
    assert!(
        f.paste_dao
            .get_no_delete_paste_data(huge)
            .unwrap()
            .is_none()
    );
}

#[test]
fn drain_preserves_managed_files_referenced_by_tagged_paste_and_reclaims_when_last_ref_deleted() {
    let now = 1_700_000_000_000i64;
    let f = Fixture::new(AppConfig::default());

    // Row 1 (untagged) owns managed file `files/local/2026-01-01/1/doc.bin`.
    let owner_id = f.insert_item(PasteType::FILE, 1024, now - 5_000);
    let owner_dir = f
        .provider
        .resolve(AppFileType::File)
        .join(format!("local/2026-01-01/{owner_id}"));
    let managed_file = owner_dir.join("doc.bin");
    fs::create_dir_all(&owner_dir).unwrap();
    fs::write(&managed_file, b"important-file").unwrap();

    // Update owner row's relative path to match its assigned id.
    let mut owner = f
        .paste_dao
        .get_no_delete_paste_data(owner_id)
        .unwrap()
        .unwrap();
    owner.paste_appear_item = Some(PasteItem::Files(create::files(
        Vec::new(),
        None,
        vec![format!("local/2026-01-01/{owner_id}/doc.bin")],
        IndexMap::new(),
        None,
    )));
    f.paste_dao.update_file_path(&owner).unwrap();

    // Row 2 (tagged) references Row 1's managed file via absolute `basePath`, matching
    // `DesktopFilesTypePlugin` when re-copying a file from CrossPaste's managed storage.
    let ref_paste = PasteData {
        app_instance_id: "local".into(),
        paste_type: PasteType::FILE.code,
        paste_appear_item: Some(PasteItem::Files(create::files(
            Vec::new(),
            Some(owner_dir.to_string_lossy().into_owned()),
            vec!["doc.bin".into()],
            IndexMap::new(),
            None,
        ))),
        size: 1024,
        hash: "h-ref-tagged".into(),
        create_time: now - 1_000,
        paste_state: paste_state::LOADED,
        ..PasteData::default()
    };
    let tagged_ref_id = f
        .paste_dao
        .create_paste_data(&ref_paste, Some(paste_state::LOADED))
        .unwrap();
    let tag_id = f.tag_dao.create_paste_tag("keep", 0x00FF00).unwrap();
    f.tag_dao
        .switch_pin_paste_tag(tagged_ref_id, tag_id)
        .unwrap();

    // Clearing untagged pastes removes Row 1, but MUST keep `doc.bin` on disk for tagged Row 2.
    let queued = f.paste_dao.mark_all_delete_except_tagged().unwrap();
    assert_eq!(queued.len(), 1);
    let reclaimed = drain_delete_paste_tasks(&f.paste_dao, &f.task_dao).unwrap();
    assert_eq!(reclaimed, 1);
    assert!(
        f.paste_dao
            .get_delete_paste_data(owner_id)
            .unwrap()
            .is_none()
    );
    assert!(
        f.paste_dao
            .get_no_delete_paste_data(tagged_ref_id)
            .unwrap()
            .is_some()
    );
    assert!(
        managed_file.exists(),
        "managed file still referenced by tagged paste must NOT be deleted"
    );

    // Once the last referencing row (Row 2) is deleted, the orphaned managed file and empty
    // owner directory must be reclaimed.
    f.paste_dao.mark_delete_paste_data(tagged_ref_id).unwrap();
    let reclaimed_ref = drain_delete_paste_tasks(&f.paste_dao, &f.task_dao).unwrap();
    assert_eq!(reclaimed_ref, 1);
    assert!(
        !managed_file.exists(),
        "orphaned managed file must be reclaimed after last reference is deleted"
    );
    assert!(
        !owner_dir.exists(),
        "empty owner directory must be removed once orphaned file is reclaimed"
    );
}

#[test]
fn drain_protects_collection_only_managed_reference_and_prunes_unprotected_siblings() {
    use crosspaste_core::paste::PasteCollection;

    let now = 1_700_000_000_000i64;
    let f = Fixture::new(AppConfig::default());

    // 1. Collection-only reference: Row 1 owns an image; Row 2 (tagged) has HTML as appear
    // item and references Row 1's managed image ONLY inside `pasteCollection`.
    let img_owner_id = f.insert_item(PasteType::IMAGE, 512, now - 6_000);
    let img_owner_dir = f
        .provider
        .resolve(AppFileType::Image)
        .join(format!("local/2026-01-01/{img_owner_id}"));
    let managed_img = img_owner_dir.join("pic.png");
    fs::create_dir_all(&img_owner_dir).unwrap();
    fs::write(&managed_img, b"png-data").unwrap();

    let mut img_owner = f
        .paste_dao
        .get_no_delete_paste_data(img_owner_id)
        .unwrap()
        .unwrap();
    img_owner.paste_appear_item = Some(PasteItem::Images(create::files(
        Vec::new(),
        None,
        vec![format!("local/2026-01-01/{img_owner_id}/pic.png")],
        IndexMap::new(),
        None,
    )));
    f.paste_dao.update_file_path(&img_owner).unwrap();

    let composite_tagged = PasteData {
        app_instance_id: "local".into(),
        paste_type: PasteType::HTML.code,
        paste_appear_item: Some(PasteItem::Html(create::html(
            Vec::new(),
            "<img src='pic.png'>".into(),
            None,
        ))),
        paste_collection: PasteCollection {
            paste_items: vec![PasteItem::Images(create::files(
                Vec::new(),
                Some(img_owner_dir.to_string_lossy().into_owned()),
                vec!["pic.png".into()],
                IndexMap::new(),
                None,
            ))],
        },
        size: 512,
        hash: "h-composite-tagged".into(),
        create_time: now - 3_000,
        paste_state: paste_state::LOADED,
        ..PasteData::default()
    };
    let composite_id = f
        .paste_dao
        .create_paste_data(&composite_tagged, Some(paste_state::LOADED))
        .unwrap();
    let tag_id = f.tag_dao.create_paste_tag("fav", 0x00FF00).unwrap();
    f.tag_dao
        .switch_pin_paste_tag(composite_id, tag_id)
        .unwrap();

    // 2. Partially protected directory: Row 3 owns a directory `bundle/` containing
    // `keep.txt`, `sibling.txt`, and `unused_sub/extra.txt`; Row 4 (tagged) references ONLY
    // `bundle/keep.txt`.
    let dir_owner_id = f.insert_item(PasteType::FILE, 2048, now - 5_000);
    let dir_owner_root = f
        .provider
        .resolve(AppFileType::File)
        .join(format!("local/2026-01-01/{dir_owner_id}"));
    let bundle_dir = dir_owner_root.join("bundle");
    let keep_file = bundle_dir.join("keep.txt");
    let sibling_file = bundle_dir.join("sibling.txt");
    let unused_sub = bundle_dir.join("unused_sub");
    fs::create_dir_all(&unused_sub).unwrap();
    fs::write(&keep_file, b"keep").unwrap();
    fs::write(&sibling_file, b"sibling").unwrap();
    fs::write(unused_sub.join("extra.txt"), b"extra").unwrap();

    let mut dir_owner = f
        .paste_dao
        .get_no_delete_paste_data(dir_owner_id)
        .unwrap()
        .unwrap();
    dir_owner.paste_appear_item = Some(PasteItem::Files(create::files(
        Vec::new(),
        None,
        vec![format!("local/2026-01-01/{dir_owner_id}/bundle")],
        IndexMap::new(),
        None,
    )));
    f.paste_dao.update_file_path(&dir_owner).unwrap();

    let partial_ref = PasteData {
        app_instance_id: "local".into(),
        paste_type: PasteType::FILE.code,
        paste_appear_item: Some(PasteItem::Files(create::files(
            Vec::new(),
            Some(bundle_dir.to_string_lossy().into_owned()),
            vec!["keep.txt".into()],
            IndexMap::new(),
            None,
        ))),
        size: 4,
        hash: "h-partial-ref".into(),
        create_time: now - 2_000,
        paste_state: paste_state::LOADED,
        ..PasteData::default()
    };
    let partial_ref_id = f
        .paste_dao
        .create_paste_data(&partial_ref, Some(paste_state::LOADED))
        .unwrap();
    f.tag_dao
        .switch_pin_paste_tag(partial_ref_id, tag_id)
        .unwrap();

    // Clear all untagged rows and drain.
    let queued = f.paste_dao.mark_all_delete_except_tagged().unwrap();
    assert_eq!(queued.len(), 2);
    let reclaimed = drain_delete_paste_tasks(&f.paste_dao, &f.task_dao).unwrap();
    assert_eq!(reclaimed, 2);

    // Collection-only referenced image must survive; unprotected siblings in `bundle/` must
    // be pruned immediately while `keep.txt` survives.
    assert!(
        managed_img.exists(),
        "image referenced only inside pasteCollection must be preserved"
    );
    assert!(keep_file.exists(), "referenced file in bundle must survive");
    assert!(
        !sibling_file.exists(),
        "unprotected sibling file must be pruned immediately"
    );
    assert!(
        !unused_sub.exists(),
        "unprotected sibling subdirectory must be pruned immediately"
    );

    // Delete the remaining tagged references and verify complete disk reclamation.
    f.paste_dao.mark_delete_paste_data(composite_id).unwrap();
    f.paste_dao.mark_delete_paste_data(partial_ref_id).unwrap();
    let reclaimed_refs = drain_delete_paste_tasks(&f.paste_dao, &f.task_dao).unwrap();
    assert_eq!(reclaimed_refs, 2);
    assert!(!managed_img.exists());
    assert!(!img_owner_dir.exists());
    assert!(!keep_file.exists());
    assert!(!bundle_dir.exists());
    assert!(!dir_owner_root.exists());
}

#[test]
fn startup_sweep_reclaims_orphaned_deleted_rows_via_background_drain_while_preserving_unexpired_cut()
 {
    let f = Fixture::new(AppConfig::default());
    let now = now_epoch_millis();

    // 1. Orphaned DELETED row with managed file and no pending delete task.
    let orphan_id = f
        .paste_dao
        .create_paste_data(
            &PasteData {
                app_instance_id: "local".into(),
                paste_type: PasteType::FILE.code,
                size: 5,
                hash: "h-orphan".into(),
                create_time: now - 10_000,
                paste_state: paste_state::DELETED,
                ..PasteData::default()
            },
            Some(paste_state::DELETED),
        )
        .unwrap();
    let orphan_coord = crosspaste_core::paste::PasteCoordinate {
        id: orphan_id,
        app_instance_id: "local".into(),
        create_time: now - 10_000,
    };
    let orphan_rel = crosspaste_storage::path::create_paste_relative_path(&orphan_coord, "a.bin");
    let orphan_file = f.provider.resolve(AppFileType::File).join(&orphan_rel);
    fs::create_dir_all(orphan_file.parent().unwrap()).unwrap();
    fs::write(&orphan_file, b"stale").unwrap();
    let mut orphan_row = f
        .paste_dao
        .get_delete_paste_data(orphan_id)
        .unwrap()
        .unwrap();
    orphan_row.paste_appear_item = Some(PasteItem::Files(create::files(
        Vec::new(),
        None,
        vec![orphan_rel],
        IndexMap::new(),
        None,
    )));
    f.paste_dao.update_file_path(&orphan_row).unwrap();

    // 2. Unexpired Cut row whose file must remain readable until its deadline passes.
    let cut_id = f
        .paste_dao
        .create_paste_data(
            &PasteData {
                app_instance_id: "local".into(),
                paste_type: PasteType::FILE.code,
                size: 4,
                hash: "h-cut".into(),
                create_time: now - 1_000,
                paste_state: paste_state::LOADED,
                ..PasteData::default()
            },
            Some(paste_state::LOADED),
        )
        .unwrap();
    let cut_coord = crosspaste_core::paste::PasteCoordinate {
        id: cut_id,
        app_instance_id: "local".into(),
        create_time: now - 1_000,
    };
    let cut_rel = crosspaste_storage::path::create_paste_relative_path(&cut_coord, "cut.bin");
    let cut_file = f.provider.resolve(AppFileType::File).join(&cut_rel);
    fs::create_dir_all(cut_file.parent().unwrap()).unwrap();
    fs::write(&cut_file, b"live").unwrap();
    let mut cut_row = f.paste_dao.get_loaded_paste_data(cut_id).unwrap().unwrap();
    cut_row.paste_appear_item = Some(PasteItem::Files(create::files(
        Vec::new(),
        None,
        vec![cut_rel],
        IndexMap::new(),
        None,
    )));
    f.paste_dao.update_file_path(&cut_row).unwrap();
    f.paste_dao.cut_paste_data(cut_id, 60_000).unwrap();

    // Startup sweep queues orphan_id without deleting synchronously and leaves cut_id deferred.
    f.paste_dao.discard_interrupted_receives().unwrap();
    assert!(orphan_file.exists());
    assert!(cut_file.exists());

    // Background CleanScheduler drain reclaims orphan_id and preserves unexpired cut_id.
    let reclaimed = drain_delete_paste_tasks(&f.paste_dao, &f.task_dao).unwrap();
    assert_eq!(reclaimed, 1);
    assert!(!orphan_file.exists());
    assert!(
        f.paste_dao
            .get_delete_paste_data(orphan_id)
            .unwrap()
            .is_none()
    );
    assert!(cut_file.exists(), "unexpired Cut file must stay readable");
    assert!(f.paste_dao.get_delete_paste_data(cut_id).unwrap().is_some());
    assert_eq!(
        f.task_dao
            .get_preparing_delayed_delete_tasks()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn bulk_drain_preserves_unexpired_managed_file_cut_while_reclaiming_owner_and_many_rows() {
    let f = Fixture::new(AppConfig::default());
    let now = now_epoch_millis();

    // Seed a file owner + an unexpired Cut reference copy sharing that managed file.
    let owner_id = f
        .paste_dao
        .create_paste_data(
            &PasteData {
                app_instance_id: "local".into(),
                paste_type: PasteType::FILE.code,
                size: 6,
                hash: "h-bulk-owner".into(),
                create_time: now - 50_000,
                ..PasteData::default()
            },
            Some(paste_state::LOADED),
        )
        .unwrap();
    let owner_coord = crosspaste_core::paste::PasteCoordinate {
        id: owner_id,
        app_instance_id: "local".into(),
        create_time: now - 50_000,
    };
    let owner_rel = crosspaste_storage::path::create_paste_relative_path(&owner_coord, "bulk.pdf");
    let owner_file = f.provider.resolve(AppFileType::File).join(&owner_rel);
    let owner_dir = owner_file.parent().unwrap().to_path_buf();
    fs::create_dir_all(&owner_dir).unwrap();
    fs::write(&owner_file, b"shared").unwrap();
    let mut owner_row = f
        .paste_dao
        .get_loaded_paste_data(owner_id)
        .unwrap()
        .unwrap();
    owner_row.paste_appear_item = Some(PasteItem::Files(create::files(
        Vec::new(),
        None,
        vec![owner_rel],
        IndexMap::new(),
        None,
    )));
    f.paste_dao.update_file_path(&owner_row).unwrap();

    let make_ref = |hash: &str, ts: i64| PasteData {
        app_instance_id: "local".into(),
        paste_type: PasteType::FILE.code,
        size: 6,
        hash: hash.into(),
        create_time: ts,
        paste_appear_item: Some(PasteItem::Files(create::files(
            Vec::new(),
            Some(owner_dir.to_string_lossy().into_owned()),
            vec!["bulk.pdf".into()],
            IndexMap::new(),
            None,
        ))),
        ..PasteData::default()
    };
    let cut_ref_id = f
        .paste_dao
        .create_paste_data(
            &make_ref("h-bulk-cut-ref", now - 40_000),
            Some(paste_state::LOADED),
        )
        .unwrap();
    f.paste_dao.cut_paste_data(cut_ref_id, 60_000).unwrap();

    // Queue owner + 10 sibling reference copies + 500 text rows for bulk reclamation.
    f.paste_dao.mark_delete_paste_data(owner_id).unwrap();
    for i in 0..10_i64 {
        let sid = f
            .paste_dao
            .create_paste_data(
                &make_ref(&format!("h-bulk-sib-{i}"), now - 30_000 + i),
                Some(paste_state::LOADED),
            )
            .unwrap();
        f.paste_dao.mark_delete_paste_data(sid).unwrap();
    }
    for i in 0..500_i64 {
        let tid = f
            .paste_dao
            .create_paste_data(
                &PasteData {
                    app_instance_id: "local".into(),
                    paste_type: PasteType::TEXT.code,
                    paste_appear_item: Some(PasteItem::Text(create::text(
                        Vec::new(),
                        format!("text-{i}"),
                        None,
                    ))),
                    size: 8,
                    hash: format!("h-bulk-txt-{i}"),
                    create_time: now - 20_000 + i,
                    ..PasteData::default()
                },
                Some(paste_state::LOADED),
            )
            .unwrap();
        f.paste_dao.mark_delete_paste_data(tid).unwrap();
    }

    let reclaimed = drain_delete_paste_tasks(&f.paste_dao, &f.task_dao).unwrap();
    assert_eq!(reclaimed, 511);
    assert!(
        owner_file.exists(),
        "unexpired Cut managed file must survive bulk drain"
    );
    assert!(
        f.paste_dao
            .get_delete_paste_data(owner_id)
            .unwrap()
            .is_none()
    );
    assert!(
        f.paste_dao
            .get_delete_paste_data(cut_ref_id)
            .unwrap()
            .is_some()
    );
}

#[test]
fn bulk_drain_of_external_file_references_reclaims_all_rows_without_touching_external_files() {
    let f = Fixture::new(AppConfig::default());
    let now = now_epoch_millis();
    let external_dir = tempfile::tempdir().unwrap();
    let external_file = external_dir.path().join("big-archive.zip");
    fs::write(&external_file, b"external-bytes").unwrap();

    for i in 0..1_000_i64 {
        let ext_paste = PasteData {
            app_instance_id: "local".into(),
            paste_type: PasteType::FILE.code,
            paste_appear_item: Some(PasteItem::Files(create::files(
                Vec::new(),
                Some(external_dir.path().to_string_lossy().into_owned()),
                vec!["big-archive.zip".into()],
                IndexMap::new(),
                None,
            ))),
            size: 14,
            hash: format!("h-ext-bulk-{i}"),
            create_time: now - 10_000 + i,
            ..PasteData::default()
        };
        let id = f
            .paste_dao
            .create_paste_data(&ext_paste, Some(paste_state::LOADED))
            .unwrap();
        f.paste_dao.mark_delete_paste_data(id).unwrap();
    }

    let reclaimed = drain_delete_paste_tasks(&f.paste_dao, &f.task_dao).unwrap();
    assert_eq!(reclaimed, 1_000);
    assert!(external_file.exists());
    assert!(f.paste_dao.get_deleted_paste_ids().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn delayed_delete_coordinator_handles_zero_delay_and_preserves_newer_token() {
    let f = Fixture::new(AppConfig::default());
    let paste_id = f
        .paste_dao
        .create_paste_data(
            &PasteData {
                app_instance_id: "local".into(),
                paste_type: PasteType::TEXT.code,
                paste_appear_item: Some(PasteItem::Text(create::text(
                    Vec::new(),
                    "delayed".into(),
                    None,
                ))),
                size: 7,
                hash: "h-delayed-coord".into(),
                create_time: now_epoch_millis(),
                ..PasteData::default()
            },
            Some(paste_state::LOADED),
        )
        .unwrap();
    let coord = DelayedDeleteCoordinator::new(f.paste_dao.clone(), f.task_dao.clone());
    let handle = tokio::runtime::Handle::current();

    // Schedule a long-lived task, then a zero-delay task for the same paste_id.
    let long_task = f
        .task_dao
        .create_task(
            Some(paste_id),
            task_type::DELAYED_DELETE_PASTE_TASK,
            &PasteTaskExtraInfo::Base(Default::default()),
        )
        .unwrap();
    let fast_task = f
        .task_dao
        .create_task(
            Some(paste_id),
            task_type::DELAYED_DELETE_PASTE_TASK,
            &PasteTaskExtraInfo::Base(Default::default()),
        )
        .unwrap();
    coord.spawn_task(&handle, paste_id, long_task, Duration::from_secs(60), false);
    coord.spawn_task(&handle, paste_id, fast_task, Duration::ZERO, false);

    // Wait until the zero-delay task finishes and removes only its own token.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        let count = coord
            .pending
            .lock()
            .unwrap()
            .get(&paste_id)
            .map_or(0, Vec::len);
        if count == 1 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "expected fast task to clean up only its own entry, remaining={count}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // The long task's handle must still be tracked and abortable.
    assert_eq!(
        coord.pending.lock().unwrap().get(&paste_id).unwrap().len(),
        1
    );
    coord.abort_all();
    assert!(coord.pending.lock().unwrap().is_empty());
}

#[test]
fn text_retention_options_include_short_presets_and_reduce_custom_minutes() {
    assert_eq!(TEXT_RETENTION_OPTIONS[0].minutes, 0);
    assert_eq!(TEXT_RETENTION_OPTIONS[0].unit_key, "forever");
    assert!(TEXT_RETENTION_OPTIONS.iter().any(|o| o.minutes == 1));
    assert!(TEXT_RETENTION_OPTIONS.iter().any(|o| o.minutes == 5));
    assert!(TEXT_RETENTION_OPTIONS.iter().any(|o| o.minutes == 30));

    assert_eq!(
        text_retention_option_for_minutes(-10),
        TEXT_RETENTION_OPTIONS[0]
    );
    assert_eq!(
        text_retention_option_for_minutes(999_999),
        TextRetentionOption {
            minutes: MAX_TEXT_RETENTION_MINUTES,
            quantity: 1,
            unit_key: "year",
        }
    );
    assert_eq!(
        text_retention_option_for_minutes(7),
        TextRetentionOption {
            minutes: 7,
            quantity: 7,
            unit_key: "minute",
        }
    );
    assert_eq!(
        text_retention_option_for_minutes(120),
        TextRetentionOption {
            minutes: 120,
            quantity: 2,
            unit_key: "hour",
        }
    );
    assert_eq!(
        text_retention_option_for_minutes(2_880),
        TextRetentionOption {
            minutes: 2_880,
            quantity: 2,
            unit_key: "day",
        }
    );

    let with_custom = text_retention_options_for_value(7);
    assert_eq!(with_custom.len(), TEXT_RETENTION_OPTIONS.len() + 1);
    assert!(
        with_custom
            .windows(2)
            .all(|pair| pair[0].minutes < pair[1].minutes)
    );
    assert!(with_custom.iter().any(|o| o.minutes == 7));
    assert_eq!(
        text_retention_options_for_value(5).len(),
        TEXT_RETENTION_OPTIONS.len()
    );
}

#[test]
fn text_expiration_respects_minute_boundaries_types_and_tag_protection() {
    let now = 1_700_000_000_000i64;
    let mut cfg = AppConfig::default();
    cfg.storage.expiration_cleanup.enabled = true;
    cfg.storage.expiration_cleanup.text_retention_minutes = 5;
    cfg.storage.threshold_cleanup.enabled = false;
    let f = Fixture::new(cfg);

    // Exact boundary: age == 5 minutes -> expires; age == 5 minutes - 1 ms -> kept.
    let exact_expired_text = f.insert_item(PasteType::TEXT, 6, now - 5 * MILLIS_PER_MINUTE);
    let just_under_text = f.insert_item(PasteType::TEXT, 6, now - 5 * MILLIS_PER_MINUTE + 1);
    // 6-digit 2FA codes become PasteType::COLOR; browser/mail text becomes HTML/RTF; magic links become URL.
    let expired_color_2fa = f.insert_item(PasteType::COLOR, 6, now - 6 * MILLIS_PER_MINUTE);
    let expired_html = f.insert_item(PasteType::HTML, 12, now - 6 * MILLIS_PER_MINUTE);
    let expired_rtf = f.insert_item(PasteType::RTF, 12, now - 6 * MILLIS_PER_MINUTE);
    let expired_url = f.insert_item(PasteType::URL, 24, now - 6 * MILLIS_PER_MINUTE);
    // Tagged text is strictly protected even when older than retention.
    let tagged_old_text = f.insert_item(PasteType::TEXT, 6, now - 60 * MILLIS_PER_MINUTE);
    let tag_id = f.tag_dao.create_paste_tag("Favorite", 0xFF00AA).unwrap();
    f.tag_dao
        .switch_pin_paste_tag(tagged_old_text, tag_id)
        .unwrap();
    // Images & files are governed only by their own day-based retention, never by text retention.
    let fresh_img = f.insert_item(PasteType::IMAGE, 100, now - 60 * MILLIS_PER_MINUTE);
    let fresh_file = f.insert_item(PasteType::FILE, 200, now - 60 * MILLIS_PER_MINUTE);
    // Loading text row must not be prematurely expired.
    let loading_paste = PasteData {
        app_instance_id: "local".into(),
        paste_type: PasteType::TEXT.code,
        paste_appear_item: Some(PasteItem::Text(create::text(
            Vec::new(),
            "loading".into(),
            None,
        ))),
        size: 7,
        hash: "h-loading-text".into(),
        create_time: now - 60 * MILLIS_PER_MINUTE,
        paste_state: paste_state::LOADING,
        ..PasteData::default()
    };
    let loading_id = f
        .paste_dao
        .create_paste_data(&loading_paste, Some(paste_state::LOADING))
        .unwrap();

    let expired_ids = run_text_expiration_cleanup(&f.paste_dao, &f.config_manager, now).unwrap();
    assert_eq!(expired_ids.len(), 5);
    for id in [
        exact_expired_text,
        expired_color_2fa,
        expired_html,
        expired_rtf,
        expired_url,
    ] {
        assert!(expired_ids.contains(&id), "expected paste {id} to expire");
        assert!(f.paste_dao.get_no_delete_paste_data(id).unwrap().is_none());
    }
    for kept in [
        just_under_text,
        tagged_old_text,
        fresh_img,
        fresh_file,
        loading_id,
    ] {
        assert!(
            f.paste_dao
                .get_no_delete_paste_data(kept)
                .unwrap()
                .is_some(),
            "expected paste {kept} to be preserved"
        );
    }

    // Next deadline points cleanly to `just_under_text` (1ms remaining, clamped to MIN_TEXT_EXPIRY_SLEEP).
    let delay = compute_next_text_expiry_delay(&f.paste_dao, &f.config_manager, now).unwrap();
    assert_eq!(delay, Some(MIN_TEXT_EXPIRY_SLEEP));
}

#[test]
fn text_expiration_is_noop_when_disabled_or_zero_and_idle_delay_is_none() {
    let now = 1_700_000_000_000i64;
    let mut cfg = AppConfig::default();
    cfg.storage.expiration_cleanup.enabled = true;
    cfg.storage.expiration_cleanup.text_retention_minutes = 0;
    let f = Fixture::new(cfg);
    let old_text = f.insert_item(PasteType::TEXT, 10, now - 30 * MILLIS_PER_DAY);

    assert!(
        run_text_expiration_cleanup(&f.paste_dao, &f.config_manager, now)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        compute_next_text_expiry_delay(&f.paste_dao, &f.config_manager, now).unwrap(),
        None
    );
    assert!(
        f.paste_dao
            .get_no_delete_paste_data(old_text)
            .unwrap()
            .is_some()
    );

    // Master switch off disables text expiration even if textRetentionMinutes > 0.
    f.config_manager
        .update(|c| {
            c.storage.expiration_cleanup.enabled = false;
            c.storage.expiration_cleanup.text_retention_minutes = 1;
        })
        .unwrap();
    assert!(
        run_text_expiration_cleanup(&f.paste_dao, &f.config_manager, now)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        compute_next_text_expiry_delay(&f.paste_dao, &f.config_manager, now).unwrap(),
        None
    );

    // When enabled with no untagged text candidates (only tagged), next delay is None (zero polling).
    let tag_id = f.tag_dao.create_paste_tag("Keep", 0x112233).unwrap();
    f.tag_dao.switch_pin_paste_tag(old_text, tag_id).unwrap();
    f.config_manager
        .update(|c| {
            c.storage.expiration_cleanup.enabled = true;
            c.storage.expiration_cleanup.text_retention_minutes = 1;
        })
        .unwrap();
    assert_eq!(
        compute_next_text_expiry_delay(&f.paste_dao, &f.config_manager, now).unwrap(),
        None
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn clean_scheduler_wakes_on_config_change_purges_fts_and_clears_matching_clipboard_only() {
    use crate::paste::paste_release_service::PasteReleaseService;
    use crate::paste::pasteboard_service::{PasteboardConfig, PasteboardService};
    use crate::paste::plugin::type_plugin::PasteWriteScope;
    use crate::paste::source_exclusion::DesktopSourceExclusionService;
    use crate::paste::transferable_consumer::TransferableConsumer;
    use crate::paste::transferable_producer::TransferableProducer;
    use crosspaste_platform::pasteboard::{
        ActiveApp, ClearClipboardOutcome, Pasteboard, PasteboardChange, PasteboardContents,
        RemoteSource, Representation,
    };
    use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};

    struct MockPasteboard {
        count: AtomicI64,
        cleared_calls: AtomicUsize,
        contents: StdMutex<Option<PasteboardContents>>,
    }

    impl MockPasteboard {
        fn new() -> Self {
            Self {
                count: AtomicI64::new(10),
                cleared_calls: AtomicUsize::new(0),
                contents: StdMutex::new(None),
            }
        }

        fn simulate_external_copy(&self, text: &str) -> i64 {
            *self.contents.lock().unwrap() = Some(PasteboardContents {
                representations: vec![Representation::Text(text.to_owned())],
            });
            self.count.fetch_add(1, Ordering::SeqCst) + 1
        }
    }

    impl Pasteboard for MockPasteboard {
        fn change_count(&self) -> i64 {
            self.count.load(Ordering::SeqCst)
        }

        fn change(&self, _known: i64) -> PasteboardChange {
            PasteboardChange {
                change_count: self.change_count(),
                remote: RemoteSource::Local,
                from_crosspaste: false,
                concealed: false,
                types: Vec::new(),
            }
        }

        fn read(&self) -> Option<PasteboardContents> {
            self.contents.lock().unwrap().clone()
        }

        fn active_app(&self) -> Option<ActiveApp> {
            None
        }

        fn write(&self, contents: &PasteboardContents, _local_only: bool) -> Option<i64> {
            *self.contents.lock().unwrap() = Some(contents.clone());
            Some(self.count.fetch_add(1, Ordering::SeqCst) + 1)
        }

        fn clear_if_unchanged(&self, expected_change_count: i64) -> ClearClipboardOutcome {
            if self
                .count
                .compare_exchange(
                    expected_change_count,
                    expected_change_count + 1,
                    Ordering::SeqCst,
                    Ordering::SeqCst,
                )
                .is_ok()
            {
                self.cleared_calls.fetch_add(1, Ordering::SeqCst);
                *self.contents.lock().unwrap() = None;
                ClearClipboardOutcome::Cleared(expected_change_count + 1)
            } else {
                ClearClipboardOutcome::Changed
            }
        }
    }

    let mut cfg = AppConfig::default();
    cfg.storage.expiration_cleanup.enabled = true;
    cfg.storage.expiration_cleanup.text_retention_minutes = 0; // start disabled
    cfg.storage.expiration_cleanup.clear_system_clipboard = true;
    cfg.storage.threshold_cleanup.enabled = false;
    let f = Fixture::new(cfg);

    let mock_pb = Arc::new(MockPasteboard::new());
    let release = Arc::new(PasteReleaseService::new(
        f.paste_dao.clone(),
        f.provider.clone(),
        Vec::new(),
    ));
    let consumer = Arc::new(TransferableConsumer::new(
        "local".into(),
        f.paste_dao.clone(),
        release,
        Vec::new(),
    ));
    let producer = Arc::new(TransferableProducer::new(vec![Arc::new(
        crate::paste::plugin::type_plugin::DesktopTextTypePlugin,
    )]));
    let pb_service = Arc::new(PasteboardService::new(
        mock_pb.clone(),
        consumer,
        producer,
        DesktopSourceExclusionService::default(),
        PasteboardConfig {
            enable_pasteboard_listening: true,
            last_pasteboard_change_count: 10,
            paste_write_scope: PasteWriteScope::PrimaryCategory,
            content_types: Default::default(),
        },
    ));

    let now = now_epoch_millis();
    let secret_item = PasteItem::Text(create::text(Vec::new(), "otp994821".into(), None));
    let secret_paste = PasteData {
        app_instance_id: "local".into(),
        paste_type: PasteType::TEXT.code,
        paste_appear_item: Some(secret_item.clone()),
        size: 9,
        hash: "h-otp994821".into(),
        create_time: now - 2 * MILLIS_PER_MINUTE,
        paste_state: paste_state::LOADED,
        ..PasteData::default()
    };
    let secret_id = f
        .paste_dao
        .create_paste_data(&secret_paste, Some(paste_state::LOADED))
        .unwrap();
    assert!(
        pb_service
            .try_write_pasteboard_item_with_id(Some(secret_id), &secret_item, true)
            .await
    );
    assert!(mock_pb.read().is_some());

    let mut scheduler = CleanScheduler::new(
        f.paste_dao.clone(),
        f.task_dao.clone(),
        f.config_manager.clone(),
    )
    .with_pasteboard_service(Some(pb_service.clone()));
    scheduler.start();

    // Enable 1-minute text expiration dynamically; scheduler wakes immediately via config watch.
    f.config_manager
        .update(|c| {
            c.storage.expiration_cleanup.text_retention_minutes = 1;
        })
        .unwrap();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        let gone_active = f
            .paste_dao
            .get_no_delete_paste_data(secret_id)
            .unwrap()
            .is_none();
        let gone_deleted = f
            .paste_dao
            .get_delete_paste_data(secret_id)
            .unwrap()
            .is_none();
        let cleared = mock_pb.cleared_calls.load(Ordering::SeqCst) == 1;
        if gone_active && gone_deleted && cleared {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "expected expired text to be physically purged and clipboard cleared"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(mock_pb.read().is_none());
    // Verify FTS5 index was also purged.
    let fts_hits = f
        .paste_dao
        .search_paste_data(&crosspaste_storage::paste::PasteSearch::new(
            vec!["otp994821".into()],
            10,
        ))
        .unwrap();
    assert!(fts_hits.is_empty());

    // Now insert another expired item, write it to clipboard, then simulate user copying new
    // content externally: history must expire, but the newer OS clipboard MUST NOT be cleared.
    let second_item = PasteItem::Text(create::text(Vec::new(), "otp111222".into(), None));
    let second_paste = PasteData {
        app_instance_id: "local".into(),
        paste_type: PasteType::TEXT.code,
        paste_appear_item: Some(second_item.clone()),
        size: 9,
        hash: "h-otp111222".into(),
        create_time: now_epoch_millis() - 2 * MILLIS_PER_MINUTE,
        paste_state: paste_state::LOADED,
        ..PasteData::default()
    };
    let second_id = f
        .paste_dao
        .create_paste_data(&second_paste, Some(paste_state::LOADED))
        .unwrap();
    assert!(
        pb_service
            .try_write_pasteboard_item_with_id(Some(second_id), &second_item, true)
            .await
    );
    mock_pb.simulate_external_copy("brand-new-user-copy");

    let deadline2 = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        if f.paste_dao
            .get_no_delete_paste_data(second_id)
            .unwrap()
            .is_none()
            && f.paste_dao
                .get_delete_paste_data(second_id)
                .unwrap()
                .is_none()
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline2,
            "expected second expired text to be purged via paste_changes wakeup"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(mock_pb.cleared_calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        mock_pb.read().unwrap().representations,
        vec![Representation::Text("brand-new-user-copy".into())]
    );

    scheduler.stop().await;
}

#[tokio::test]
async fn clean_scheduler_system_wake_immediately_expires_items_past_wall_clock() {
    use crate::paste::paste_release_service::PasteReleaseService;
    use crate::paste::pasteboard_service::{PasteboardConfig, PasteboardService};
    use crate::paste::plugin::type_plugin::PasteWriteScope;
    use crate::paste::source_exclusion::DesktopSourceExclusionService;
    use crate::paste::transferable_consumer::TransferableConsumer;
    use crate::paste::transferable_producer::TransferableProducer;
    use crosspaste_platform::pasteboard::{
        ActiveApp, ClearClipboardOutcome, Pasteboard, PasteboardChange, PasteboardContents,
        RemoteSource,
    };
    use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};

    struct WakeMockPasteboard {
        count: AtomicI64,
        cleared_calls: AtomicUsize,
        contents: StdMutex<Option<PasteboardContents>>,
    }

    impl Pasteboard for WakeMockPasteboard {
        fn change_count(&self) -> i64 {
            self.count.load(Ordering::SeqCst)
        }
        fn change(&self, _known: i64) -> PasteboardChange {
            PasteboardChange {
                change_count: self.change_count(),
                remote: RemoteSource::Local,
                from_crosspaste: false,
                concealed: false,
                types: Vec::new(),
            }
        }
        fn read(&self) -> Option<PasteboardContents> {
            self.contents.lock().unwrap().clone()
        }
        fn active_app(&self) -> Option<ActiveApp> {
            None
        }
        fn write(&self, contents: &PasteboardContents, _local_only: bool) -> Option<i64> {
            *self.contents.lock().unwrap() = Some(contents.clone());
            Some(self.count.fetch_add(1, Ordering::SeqCst) + 1)
        }
        fn clear_if_unchanged(&self, expected_change_count: i64) -> ClearClipboardOutcome {
            if self
                .count
                .compare_exchange(
                    expected_change_count,
                    expected_change_count + 1,
                    Ordering::SeqCst,
                    Ordering::SeqCst,
                )
                .is_ok()
            {
                self.cleared_calls.fetch_add(1, Ordering::SeqCst);
                *self.contents.lock().unwrap() = None;
                ClearClipboardOutcome::Cleared(expected_change_count + 1)
            } else {
                ClearClipboardOutcome::Changed
            }
        }
    }

    let mut cfg = AppConfig::default();
    cfg.storage.expiration_cleanup.enabled = true;
    cfg.storage.expiration_cleanup.text_retention_minutes = 1;
    cfg.storage.expiration_cleanup.clear_system_clipboard = true;
    cfg.storage.threshold_cleanup.enabled = false;
    let f = Fixture::new(cfg);

    let mock_pb = Arc::new(WakeMockPasteboard {
        count: AtomicI64::new(10),
        cleared_calls: AtomicUsize::new(0),
        contents: StdMutex::new(None),
    });
    let release = Arc::new(PasteReleaseService::new(
        f.paste_dao.clone(),
        f.provider.clone(),
        Vec::new(),
    ));
    let consumer = Arc::new(TransferableConsumer::new(
        "local".into(),
        f.paste_dao.clone(),
        release,
        Vec::new(),
    ));
    let producer = Arc::new(TransferableProducer::new(vec![Arc::new(
        crate::paste::plugin::type_plugin::DesktopTextTypePlugin,
    )]));
    let pb_service = Arc::new(PasteboardService::new(
        mock_pb.clone(),
        consumer,
        producer,
        DesktopSourceExclusionService::default(),
        PasteboardConfig {
            enable_pasteboard_listening: true,
            last_pasteboard_change_count: 10,
            paste_write_scope: PasteWriteScope::PrimaryCategory,
            content_types: Default::default(),
        },
    ));

    // Create a fresh item (~50s remaining before expiry) so the scheduler arms a long
    // monotonic timer.
    let now = now_epoch_millis();
    let item = PasteItem::Text(create::text(Vec::new(), "wake-otp-778899".into(), None));
    let paste = PasteData {
        app_instance_id: "local".into(),
        paste_type: PasteType::TEXT.code,
        paste_appear_item: Some(item.clone()),
        size: 15,
        hash: "h-wake-otp".into(),
        create_time: now - 10_000,
        paste_state: paste_state::LOADED,
        ..PasteData::default()
    };
    let paste_id = f
        .paste_dao
        .create_paste_data(&paste, Some(paste_state::LOADED))
        .unwrap();
    assert!(
        pb_service
            .try_write_pasteboard_item_with_id(Some(paste_id), &item, true)
            .await
    );

    let clock_offset = Arc::new(AtomicI64::new(0));
    let mut scheduler = CleanScheduler::new(
        f.paste_dao.clone(),
        f.task_dao.clone(),
        f.config_manager.clone(),
    )
    .with_pasteboard_service(Some(pb_service))
    .with_clock_offset(clock_offset.clone());
    scheduler.start();
    // Give the initial tick a moment to arm the ~50s monotonic deadline.
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(
        f.paste_dao
            .get_no_delete_paste_data(paste_id)
            .unwrap()
            .is_some()
    );

    // Simulate OS suspend/resume where wall clock advanced by 5 minutes while the paused
    // monotonic timer still has ~50s left and no DB/config events occur.
    clock_offset.store(5 * MILLIS_PER_MINUTE, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        f.paste_dao
            .get_no_delete_paste_data(paste_id)
            .unwrap()
            .is_some(),
        "monotonic timer alone should still be sleeping before wake notification"
    );

    scheduler.notify_system_wake();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        let gone = f
            .paste_dao
            .get_no_delete_paste_data(paste_id)
            .unwrap()
            .is_none()
            && f.paste_dao
                .get_delete_paste_data(paste_id)
                .unwrap()
                .is_none();
        if gone && mock_pb.cleared_calls.load(Ordering::SeqCst) == 1 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "notify_system_wake should immediately purge wall-clock expired text and clear clipboard"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(mock_pb.read().is_none());
    scheduler.stop().await;
}

#[tokio::test]
async fn clean_scheduler_retries_transient_clipboard_clear_and_aborts_if_superseded() {
    use crate::paste::paste_release_service::PasteReleaseService;
    use crate::paste::pasteboard_service::{PasteboardConfig, PasteboardService};
    use crate::paste::plugin::type_plugin::PasteWriteScope;
    use crate::paste::source_exclusion::DesktopSourceExclusionService;
    use crate::paste::transferable_consumer::TransferableConsumer;
    use crate::paste::transferable_producer::TransferableProducer;
    use crosspaste_platform::pasteboard::{
        ActiveApp, ClearClipboardOutcome, Pasteboard, PasteboardChange, PasteboardContents,
        RemoteSource, Representation,
    };
    use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};

    static FAST_BACKOFFS: &[Duration] = &[
        Duration::from_millis(20),
        Duration::from_millis(20),
        Duration::from_millis(20),
    ];

    struct FlakyPasteboard {
        count: AtomicI64,
        transient_failures_left: AtomicUsize,
        clear_attempts: AtomicUsize,
        cleared_calls: AtomicUsize,
        contents: StdMutex<Option<PasteboardContents>>,
    }

    impl FlakyPasteboard {
        fn simulate_external_copy(&self, text: &str) -> i64 {
            *self.contents.lock().unwrap() = Some(PasteboardContents {
                representations: vec![Representation::Text(text.to_owned())],
            });
            self.count.fetch_add(1, Ordering::SeqCst) + 1
        }
    }

    impl Pasteboard for FlakyPasteboard {
        fn change_count(&self) -> i64 {
            self.count.load(Ordering::SeqCst)
        }
        fn change(&self, _known: i64) -> PasteboardChange {
            PasteboardChange {
                change_count: self.change_count(),
                remote: RemoteSource::Local,
                from_crosspaste: false,
                concealed: false,
                types: Vec::new(),
            }
        }
        fn read(&self) -> Option<PasteboardContents> {
            self.contents.lock().unwrap().clone()
        }
        fn active_app(&self) -> Option<ActiveApp> {
            None
        }
        fn write(&self, contents: &PasteboardContents, _local_only: bool) -> Option<i64> {
            *self.contents.lock().unwrap() = Some(contents.clone());
            Some(self.count.fetch_add(1, Ordering::SeqCst) + 1)
        }
        fn clear_if_unchanged(&self, expected_change_count: i64) -> ClearClipboardOutcome {
            self.clear_attempts.fetch_add(1, Ordering::SeqCst);
            if self.count.load(Ordering::SeqCst) != expected_change_count {
                return ClearClipboardOutcome::Changed;
            }
            let mut remaining = self.transient_failures_left.load(Ordering::SeqCst);
            while remaining > 0 {
                match self.transient_failures_left.compare_exchange(
                    remaining,
                    remaining - 1,
                    Ordering::SeqCst,
                    Ordering::SeqCst,
                ) {
                    Ok(_) => return ClearClipboardOutcome::TemporaryFailure,
                    Err(actual) => remaining = actual,
                }
            }
            if self
                .count
                .compare_exchange(
                    expected_change_count,
                    expected_change_count + 1,
                    Ordering::SeqCst,
                    Ordering::SeqCst,
                )
                .is_ok()
            {
                self.cleared_calls.fetch_add(1, Ordering::SeqCst);
                *self.contents.lock().unwrap() = None;
                ClearClipboardOutcome::Cleared(expected_change_count + 1)
            } else {
                ClearClipboardOutcome::Changed
            }
        }
    }

    let mut cfg = AppConfig::default();
    cfg.storage.expiration_cleanup.enabled = true;
    cfg.storage.expiration_cleanup.text_retention_minutes = 1;
    cfg.storage.expiration_cleanup.clear_system_clipboard = true;
    cfg.storage.threshold_cleanup.enabled = false;
    let f = Fixture::new(cfg);

    // Part 1: first two OS clear attempts fail transiently (e.g. Windows clipboard lock),
    // third attempt succeeds once unlocked even though the DB row is already purged.
    let mock_pb = Arc::new(FlakyPasteboard {
        count: AtomicI64::new(10),
        transient_failures_left: AtomicUsize::new(2),
        clear_attempts: AtomicUsize::new(0),
        cleared_calls: AtomicUsize::new(0),
        contents: StdMutex::new(None),
    });
    let release = Arc::new(PasteReleaseService::new(
        f.paste_dao.clone(),
        f.provider.clone(),
        Vec::new(),
    ));
    let consumer = Arc::new(TransferableConsumer::new(
        "local".into(),
        f.paste_dao.clone(),
        release,
        Vec::new(),
    ));
    let producer = Arc::new(TransferableProducer::new(vec![Arc::new(
        crate::paste::plugin::type_plugin::DesktopTextTypePlugin,
    )]));
    let pb_service = Arc::new(PasteboardService::new(
        mock_pb.clone(),
        consumer,
        producer,
        DesktopSourceExclusionService::default(),
        PasteboardConfig {
            enable_pasteboard_listening: true,
            last_pasteboard_change_count: 10,
            paste_write_scope: PasteWriteScope::PrimaryCategory,
            content_types: Default::default(),
        },
    ));

    let item1 = PasteItem::Text(create::text(Vec::new(), "retry-otp-1".into(), None));
    let paste1 = PasteData {
        app_instance_id: "local".into(),
        paste_type: PasteType::TEXT.code,
        paste_appear_item: Some(item1.clone()),
        size: 11,
        hash: "h-retry-otp-1".into(),
        create_time: now_epoch_millis() - 2 * MILLIS_PER_MINUTE,
        paste_state: paste_state::LOADED,
        ..PasteData::default()
    };
    let id1 = f
        .paste_dao
        .create_paste_data(&paste1, Some(paste_state::LOADED))
        .unwrap();
    assert!(
        pb_service
            .try_write_pasteboard_item_with_id(Some(id1), &item1, true)
            .await
    );

    let mut scheduler = CleanScheduler::new(
        f.paste_dao.clone(),
        f.task_dao.clone(),
        f.config_manager.clone(),
    )
    .with_pasteboard_service(Some(pb_service.clone()))
    .with_clipboard_retry_backoffs(FAST_BACKOFFS);
    scheduler.start();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        if mock_pb.cleared_calls.load(Ordering::SeqCst) == 1
            && f.paste_dao.get_no_delete_paste_data(id1).unwrap().is_none()
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "expected bounded retries to clear clipboard after transient failures"
        );
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert_eq!(mock_pb.clear_attempts.load(Ordering::SeqCst), 3);
    assert!(mock_pb.read().is_none());

    // Part 2: transient failure followed by a new user copy before retry must stop retrying
    // and leave the newer user copy untouched.
    mock_pb.transient_failures_left.store(5, Ordering::SeqCst);
    let attempts_before = mock_pb.clear_attempts.load(Ordering::SeqCst);
    let item2 = PasteItem::Text(create::text(Vec::new(), "retry-otp-2".into(), None));
    let paste2 = PasteData {
        app_instance_id: "local".into(),
        paste_type: PasteType::TEXT.code,
        paste_appear_item: Some(item2.clone()),
        size: 11,
        hash: "h-retry-otp-2".into(),
        create_time: now_epoch_millis() - 2 * MILLIS_PER_MINUTE,
        paste_state: paste_state::LOADED,
        ..PasteData::default()
    };
    let id2 = f
        .paste_dao
        .create_paste_data(&paste2, Some(paste_state::LOADED))
        .unwrap();
    assert!(
        pb_service
            .try_write_pasteboard_item_with_id(Some(id2), &item2, true)
            .await
    );

    let wait_first_attempt = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        if mock_pb.clear_attempts.load(Ordering::SeqCst) > attempts_before {
            break;
        }
        assert!(tokio::time::Instant::now() < wait_first_attempt);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    mock_pb.simulate_external_copy("user-copied-newer-content");

    // Wait past the backoff window and verify the retry aborted cleanly as Changed.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(mock_pb.cleared_calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        mock_pb.read().unwrap().representations,
        vec![Representation::Text("user-copied-newer-content".into())]
    );

    scheduler.stop().await;
}

#[tokio::test]
async fn clean_scheduler_clears_clipboard_when_post_expiry_db_maintenance_fails() {
    use crate::paste::paste_release_service::PasteReleaseService;
    use crate::paste::pasteboard_service::{PasteboardConfig, PasteboardService};
    use crate::paste::plugin::type_plugin::PasteWriteScope;
    use crate::paste::source_exclusion::DesktopSourceExclusionService;
    use crate::paste::transferable_consumer::TransferableConsumer;
    use crate::paste::transferable_producer::TransferableProducer;
    use crosspaste_platform::pasteboard::{
        ActiveApp, ClearClipboardOutcome, Pasteboard, PasteboardChange, PasteboardContents,
        RemoteSource,
    };
    use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};

    struct TrackingPasteboard {
        count: AtomicI64,
        cleared_calls: AtomicUsize,
        contents: StdMutex<Option<PasteboardContents>>,
    }

    impl Pasteboard for TrackingPasteboard {
        fn change_count(&self) -> i64 {
            self.count.load(Ordering::SeqCst)
        }
        fn change(&self, _known: i64) -> PasteboardChange {
            PasteboardChange {
                change_count: self.change_count(),
                remote: RemoteSource::Local,
                from_crosspaste: false,
                concealed: false,
                types: Vec::new(),
            }
        }
        fn read(&self) -> Option<PasteboardContents> {
            self.contents.lock().unwrap().clone()
        }
        fn active_app(&self) -> Option<ActiveApp> {
            None
        }
        fn write(&self, contents: &PasteboardContents, _local_only: bool) -> Option<i64> {
            *self.contents.lock().unwrap() = Some(contents.clone());
            Some(self.count.fetch_add(1, Ordering::SeqCst) + 1)
        }
        fn clear_if_unchanged(&self, expected_change_count: i64) -> ClearClipboardOutcome {
            if self
                .count
                .compare_exchange(
                    expected_change_count,
                    expected_change_count + 1,
                    Ordering::SeqCst,
                    Ordering::SeqCst,
                )
                .is_ok()
            {
                self.cleared_calls.fetch_add(1, Ordering::SeqCst);
                *self.contents.lock().unwrap() = None;
                ClearClipboardOutcome::Cleared(expected_change_count + 1)
            } else {
                ClearClipboardOutcome::Changed
            }
        }
    }

    let mut cfg = AppConfig::default();
    cfg.storage.expiration_cleanup.enabled = true;
    cfg.storage.expiration_cleanup.text_retention_minutes = 1;
    cfg.storage.expiration_cleanup.clear_system_clipboard = true;
    cfg.storage.threshold_cleanup.enabled = false;
    let f = Fixture::new(cfg);

    let mock_pb = Arc::new(TrackingPasteboard {
        count: AtomicI64::new(1),
        cleared_calls: AtomicUsize::new(0),
        contents: StdMutex::new(None),
    });
    let release = Arc::new(PasteReleaseService::new(
        f.paste_dao.clone(),
        f.provider.clone(),
        Vec::new(),
    ));
    let consumer = Arc::new(TransferableConsumer::new(
        "local".into(),
        f.paste_dao.clone(),
        release,
        Vec::new(),
    ));
    let producer = Arc::new(TransferableProducer::new(vec![Arc::new(
        crate::paste::plugin::type_plugin::DesktopTextTypePlugin,
    )]));
    let pb_service = Arc::new(PasteboardService::new(
        mock_pb.clone(),
        consumer,
        producer,
        DesktopSourceExclusionService::default(),
        PasteboardConfig {
            enable_pasteboard_listening: true,
            last_pasteboard_change_count: 1,
            paste_write_scope: PasteWriteScope::PrimaryCategory,
            content_types: Default::default(),
        },
    ));

    // Path 1: initial periodic tick commits text soft-delete, then subsequent DB maintenance
    // fails — system clipboard must still be cleared instead of dropping the expired ID.
    let item1 = PasteItem::Text(create::text(Vec::new(), "periodic-otp".into(), None));
    let paste1 = PasteData {
        app_instance_id: "local".into(),
        paste_type: PasteType::TEXT.code,
        paste_appear_item: Some(item1.clone()),
        size: 12,
        hash: "h-periodic-otp".into(),
        create_time: now_epoch_millis() - 2 * MILLIS_PER_MINUTE,
        paste_state: paste_state::LOADED,
        ..PasteData::default()
    };
    let id1 = f
        .paste_dao
        .create_paste_data(&paste1, Some(paste_state::LOADED))
        .unwrap();
    assert!(
        pb_service
            .try_write_pasteboard_item_with_id(Some(id1), &item1, true)
            .await
    );

    let fail_once = Arc::new(AtomicBool::new(true));
    let clock_offset = Arc::new(AtomicI64::new(0));
    let mut scheduler = CleanScheduler::new(
        f.paste_dao.clone(),
        f.task_dao.clone(),
        f.config_manager.clone(),
    )
    .with_pasteboard_service(Some(pb_service.clone()))
    .with_clock_offset(clock_offset.clone())
    .with_fail_followup_once(fail_once.clone());
    scheduler.start();

    let deadline1 = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        if mock_pb.cleared_calls.load(Ordering::SeqCst) == 1
            && !fail_once.load(Ordering::Acquire)
            && f.paste_dao.get_no_delete_paste_data(id1).unwrap().is_none()
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline1,
            "periodic tick must clear system clipboard even when post-soft-delete DB maintenance fails"
        );
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(mock_pb.read().is_none());

    // Path 2: event-driven `run_text_expiry_cycle` commits text soft-delete, then subsequent DB
    // maintenance fails — system clipboard must still be cleared. Insert the paste while not yet
    // expired so the clipboard tracks `id2` before we advance the scheduler clock and wake it.
    let item2 = PasteItem::Text(create::text(Vec::new(), "cycle-otp".into(), None));
    let paste2 = PasteData {
        app_instance_id: "local".into(),
        paste_type: PasteType::TEXT.code,
        paste_appear_item: Some(item2.clone()),
        size: 9,
        hash: "h-cycle-otp".into(),
        create_time: now_epoch_millis(),
        paste_state: paste_state::LOADED,
        ..PasteData::default()
    };
    let id2 = f
        .paste_dao
        .create_paste_data(&paste2, Some(paste_state::LOADED))
        .unwrap();
    assert!(
        pb_service
            .try_write_pasteboard_item_with_id(Some(id2), &item2, true)
            .await
    );
    fail_once.store(true, Ordering::Release);
    clock_offset.store(2 * MILLIS_PER_MINUTE, Ordering::SeqCst);
    scheduler.notify_system_wake();

    let deadline2 = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        if mock_pb.cleared_calls.load(Ordering::SeqCst) == 2
            && !fail_once.load(Ordering::Acquire)
            && f.paste_dao.get_no_delete_paste_data(id2).unwrap().is_none()
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline2,
            "text expiry cycle must clear system clipboard even when post-soft-delete DB maintenance fails"
        );
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(mock_pb.read().is_none());

    scheduler.stop().await;
}

#[tokio::test]
async fn periodic_maintenance_error_does_not_delay_existing_text_expiry_deadline() {
    use crate::paste::paste_release_service::PasteReleaseService;
    use crate::paste::pasteboard_service::{PasteboardConfig, PasteboardService};
    use crate::paste::plugin::type_plugin::PasteWriteScope;
    use crate::paste::source_exclusion::DesktopSourceExclusionService;
    use crate::paste::transferable_consumer::TransferableConsumer;
    use crate::paste::transferable_producer::TransferableProducer;
    use crosspaste_platform::pasteboard::{
        ActiveApp, ClearClipboardOutcome, Pasteboard, PasteboardChange, PasteboardContents,
        RemoteSource,
    };
    use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};

    struct TrackingPasteboard {
        count: AtomicI64,
        cleared_calls: AtomicUsize,
        contents: StdMutex<Option<PasteboardContents>>,
    }

    impl Pasteboard for TrackingPasteboard {
        fn change_count(&self) -> i64 {
            self.count.load(Ordering::SeqCst)
        }
        fn change(&self, _known: i64) -> PasteboardChange {
            PasteboardChange {
                change_count: self.change_count(),
                remote: RemoteSource::Local,
                from_crosspaste: false,
                concealed: false,
                types: Vec::new(),
            }
        }
        fn read(&self) -> Option<PasteboardContents> {
            self.contents.lock().unwrap().clone()
        }
        fn active_app(&self) -> Option<ActiveApp> {
            None
        }
        fn write(&self, contents: &PasteboardContents, _local_only: bool) -> Option<i64> {
            *self.contents.lock().unwrap() = Some(contents.clone());
            Some(self.count.fetch_add(1, Ordering::SeqCst) + 1)
        }
        fn clear_if_unchanged(&self, expected_change_count: i64) -> ClearClipboardOutcome {
            if self
                .count
                .compare_exchange(
                    expected_change_count,
                    expected_change_count + 1,
                    Ordering::SeqCst,
                    Ordering::SeqCst,
                )
                .is_ok()
            {
                self.cleared_calls.fetch_add(1, Ordering::SeqCst);
                *self.contents.lock().unwrap() = None;
                ClearClipboardOutcome::Cleared(expected_change_count + 1)
            } else {
                ClearClipboardOutcome::Changed
            }
        }
    }

    let mut cfg = AppConfig::default();
    cfg.storage.expiration_cleanup.enabled = true;
    cfg.storage.expiration_cleanup.text_retention_minutes = 1;
    cfg.storage.expiration_cleanup.clear_system_clipboard = true;
    cfg.storage.threshold_cleanup.enabled = false;
    let f = Fixture::new(cfg);

    let mock_pb = Arc::new(TrackingPasteboard {
        count: AtomicI64::new(1),
        cleared_calls: AtomicUsize::new(0),
        contents: StdMutex::new(None),
    });
    let release = Arc::new(PasteReleaseService::new(
        f.paste_dao.clone(),
        f.provider.clone(),
        Vec::new(),
    ));
    let consumer = Arc::new(TransferableConsumer::new(
        "local".into(),
        f.paste_dao.clone(),
        release,
        Vec::new(),
    ));
    let producer = Arc::new(TransferableProducer::new(vec![Arc::new(
        crate::paste::plugin::type_plugin::DesktopTextTypePlugin,
    )]));
    let pb_service = Arc::new(PasteboardService::new(
        mock_pb.clone(),
        consumer,
        producer,
        DesktopSourceExclusionService::default(),
        PasteboardConfig {
            enable_pasteboard_listening: true,
            last_pasteboard_change_count: 1,
            paste_write_scope: PasteWriteScope::PrimaryCategory,
            content_types: Default::default(),
        },
    ));

    // Item expires ~450ms from now; first periodic tick runs at t=0 and arms `next_text_expiry`.
    let item = PasteItem::Text(create::text(Vec::new(), "soon-expiring-otp".into(), None));
    let paste = PasteData {
        app_instance_id: "local".into(),
        paste_type: PasteType::TEXT.code,
        paste_appear_item: Some(item.clone()),
        size: 17,
        hash: "h-soon-expiring-otp".into(),
        create_time: now_epoch_millis() - (MILLIS_PER_MINUTE - 450),
        paste_state: paste_state::LOADED,
        ..PasteData::default()
    };
    let id = f
        .paste_dao
        .create_paste_data(&paste, Some(paste_state::LOADED))
        .unwrap();
    assert!(
        pb_service
            .try_write_pasteboard_item_with_id(Some(id), &item, true)
            .await
    );

    let fail_once = Arc::new(AtomicBool::new(false));
    let mut scheduler = CleanScheduler::new(
        f.paste_dao.clone(),
        f.task_dao.clone(),
        f.config_manager.clone(),
    )
    .with_pasteboard_service(Some(pb_service))
    .with_clean_interval(Duration::from_millis(120))
    .with_fail_followup_once(fail_once.clone());
    scheduler.start();

    // Wait for the initial periodic tick to finish (which writes CLEAN_TASK_TASK and arms
    // `next_text_expiry` ~450ms out), then arm an injected failure for the ~120ms periodic tick.
    let init_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        let task_count: i64 = f
            .paste_dao
            .database()
            .connection()
            .query_row(
                "SELECT COUNT(*) FROM PasteTaskEntity WHERE taskType = ?",
                [crosspaste_storage::task::task_type::CLEAN_TASK_TASK],
                |row| row.get(0),
            )
            .unwrap();
        if task_count >= 1 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < init_deadline,
            "initial periodic clean tick did not finish in time"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    fail_once.store(true, Ordering::Release);

    // The ~120ms periodic tick must consume `fail_once` and fail maintenance, yet the already-armed
    // ~450ms `next_text_expiry` deadline must still fire promptly rather than being pushed out 60s.
    let expiry_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        if !fail_once.load(Ordering::Acquire)
            && mock_pb.cleared_calls.load(Ordering::SeqCst) == 1
            && f.paste_dao.get_no_delete_paste_data(id).unwrap().is_none()
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < expiry_deadline,
            "periodic maintenance failure delayed existing text expiry deadline (fail_once={}, cleared={})",
            fail_once.load(Ordering::Acquire),
            mock_pb.cleared_calls.load(Ordering::SeqCst)
        );
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(mock_pb.read().is_none());

    scheduler.stop().await;
}
