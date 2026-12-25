//! Full-lifecycle replay verification against a real CrossPaste 2.x backup directory.
//!
//! Always operates on an isolated temporary copy of the backup (never opening or modifying the
//! original backup directory). Ignored by default because it requires a local 2.x backup:
//!
//! ```sh
//! cargo test -p crosspaste-ui-core --test legacy_2x_replay -- --ignored --nocapture
//! ```
//!
//! Override the backup directory via `CROSSPASTE_LEGACY_BACKUP_DIR` (defaults to
//! `~/Library/Application Support/CrossPaste.backup-2.3.2`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crosspaste_app::clean::DelayedDeleteCoordinator;
use crosspaste_app::config::{
    LEGACY_CONFIG_FILE_NAME, load_app_config_readonly_from_dir, migrate_legacy_value,
};
use crosspaste_app::paste::content_editor::{PasteEditOutcome, PasteEditTarget};
use crosspaste_app::paste::export_import::{
    PasteExportOutcome, PasteExportRequest, PasteImportOutcome,
};
use crosspaste_app::paste::paste_release_service::PasteReleaseService;
use crosspaste_app::paste::paste_service::{PasteAssetResolver, PastePageQuery, PasteService};
use crosspaste_app::paste::plugin::process_plugin::process_plugins;
use crosspaste_core::app_info::AppInfo;
use crosspaste_core::dto::sync::HostInfo;
use crosspaste_core::paste::{
    PasteCollection, PasteData, PasteItem, PasteType, paste_state, reader,
};
use crosspaste_core::time::local_ymd;
use crosspaste_storage::Database;
use crosspaste_storage::paste::{
    SourceIcon, SqlPasteDao, SqlPasteTagDao, rewrite_managed_base_paths,
};
use crosspaste_storage::path::{AppFileType, UserDataPathProvider};
use crosspaste_storage::sync::SqlSyncRuntimeInfoDao;
use crosspaste_storage::task::{PasteTaskExtraInfo, SqlTaskDao, SyncExtraInfo, task_type};
use crosspaste_ui_core::{PasteCardViewModel, PasteDetailViewModel, PasteKind};

const DEFAULT_BACKUP_RELATIVE: &str = "Library/Application Support/CrossPaste.backup-2.3.2";

fn resolve_backup_dir() -> PathBuf {
    if let Ok(path) = std::env::var("CROSSPASTE_LEGACY_BACKUP_DIR") {
        let dir = PathBuf::from(path);
        assert!(
            dir.is_dir(),
            "CROSSPASTE_LEGACY_BACKUP_DIR does not exist: {}",
            dir.display()
        );
        return dir;
    }
    let home = std::env::var_os("HOME").expect("HOME or CROSSPASTE_LEGACY_BACKUP_DIR must be set");
    let dir = PathBuf::from(home).join(DEFAULT_BACKUP_RELATIVE);
    assert!(
        dir.is_dir(),
        "default 2.x backup directory not found at {} (set CROSSPASTE_LEGACY_BACKUP_DIR to override)",
        dir.display()
    );
    dir
}

fn copy_dir_recursive(src: &Path, dst: &Path) {
    if !src.exists() {
        return;
    }
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let meta = fs::symlink_metadata(entry.path()).unwrap();
        let target = dst.join(entry.file_name());
        if meta.is_dir() {
            copy_dir_recursive(&entry.path(), &target);
        } else if meta.is_file() {
            fs::copy(entry.path(), &target).unwrap();
        }
    }
}

/// Copies only the database, config, and paste asset directories into an isolated temp workspace
/// so the source backup is never written to or locked by SQLite.
fn copy_backup_to_temp(backup_dir: &Path, temp_root: &Path) -> PathBuf {
    let data_dir = temp_root.join("data");
    fs::create_dir_all(&data_dir).unwrap();

    let src_db = backup_dir.join("data/crosspaste.db");
    assert!(
        src_db.is_file(),
        "missing crosspaste.db at {}",
        src_db.display()
    );
    let dst_db = data_dir.join("crosspaste.db");
    fs::copy(&src_db, &dst_db).unwrap();
    for suffix in ["-wal", "-shm"] {
        let sidecar = PathBuf::from(format!("{}{suffix}", src_db.display()));
        if sidecar.is_file() {
            fs::copy(&sidecar, format!("{}{suffix}", dst_db.display())).unwrap();
        }
    }

    let src_cfg = backup_dir.join(LEGACY_CONFIG_FILE_NAME);
    if src_cfg.is_file() {
        fs::copy(&src_cfg, temp_root.join(LEGACY_CONFIG_FILE_NAME)).unwrap();
    }
    let mut migrated_dirs = Vec::new();
    for sub in ["images", "files", "opengraph", "icons"] {
        let src_sub = backup_dir.join(sub);
        let dst_sub = temp_root.join(sub);
        if src_sub.exists() {
            copy_dir_recursive(&src_sub, &dst_sub);
            migrated_dirs.push((src_sub, dst_sub));
        }
    }
    let rebound = rewrite_managed_base_paths(&dst_db, &migrated_dirs)
        .expect("rebind managed basePath entries on temporary database copy");
    if rebound > 0 {
        println!("rebound {rebound} managed basePath rows to temporary copy");
    }

    dst_db
}

fn build_service(
    app_instance_id: &str,
    database: Arc<Database>,
    storage_root: PathBuf,
) -> (Arc<SqlPasteDao>, Arc<SqlPasteTagDao>, PasteService) {
    let app_info = AppInfo {
        app_instance_id: app_instance_id.to_owned(),
        app_version: "3.0.0".into(),
        app_revision: "Unknown".into(),
        user_name: "replay".into(),
        pairing_version: Some(3),
        max_transport_version: Some(4),
        tls_cert_spki_sha256: None,
    };
    let paths = Arc::new(UserDataPathProvider::new(storage_root));
    let paste_dao = Arc::new(SqlPasteDao::new(app_info, database.clone(), paths.clone()));
    let tag_dao = Arc::new(SqlPasteTagDao::new(database.clone()));
    let task_dao = Arc::new(SqlTaskDao::new(database));
    let release = Arc::new(PasteReleaseService::new(
        paste_dao.clone(),
        paths.clone(),
        process_plugins(1 << 20, paths.clone()),
    ));
    let delayed_delete = Arc::new(DelayedDeleteCoordinator::new(paste_dao.clone(), task_dao));
    let service = PasteService::new(
        app_instance_id,
        paste_dao.clone(),
        tag_dao.clone(),
        paths,
        release,
        None,
        delayed_delete,
        Arc::new(tokio::sync::Notify::new()),
    );
    (paste_dao, tag_dao, service)
}

fn is_suspicious_null_literal(value: &str) -> bool {
    let trimmed = value.trim();
    trimmed.eq_ignore_ascii_case("null") || trimmed.eq_ignore_ascii_case("undefined")
}

fn assert_no_suspicious_card_literals(paste: &PasteData, card: &PasteCardViewModel, ctx: &str) {
    for (field, value) in [
        ("title", card.title.as_deref()),
        ("url_title", card.url_title.as_deref()),
        ("source_app", card.source_app.as_deref()),
        ("primary_file_name", card.primary_file_name.as_deref()),
        ("external_folder_name", card.external_folder_name.as_deref()),
        ("primary_file_path", card.primary_file_path.as_deref()),
        ("thumbnail_path", card.thumbnail_path.as_deref()),
        ("source_icon_path", card.source_icon_path.as_deref()),
    ] {
        if let Some(val) = value {
            assert!(
                !is_suspicious_null_literal(val),
                "{ctx} row {} has literal {val:?} in card.{field}",
                paste.id
            );
        }
    }

    if is_suspicious_null_literal(&card.preview) {
        let raw_matches = paste
            .paste_appear_item
            .as_ref()
            .is_some_and(|item| is_suspicious_null_literal(&reader::get_text(item)));
        assert!(
            raw_matches,
            "{ctx} row {} produced unexpected literal preview {:?} (raw={:?})",
            paste.id,
            card.preview,
            paste.paste_appear_item.as_ref().map(reader::get_text)
        );
    }

    if let Some(appear) = paste.paste_appear_item.as_ref() {
        for (name, val) in [
            ("user_edit_name", appear.user_edit_name()),
            ("marketing_path", appear.marketing_path()),
        ] {
            if let Some(v) = val {
                assert!(
                    !is_suspicious_null_literal(&v),
                    "{ctx} row {} has literal {v:?} in {name}",
                    paste.id
                );
            }
        }
        if let PasteItem::Url(url) = appear
            && let Some(title) = url.title()
        {
            assert!(
                !is_suspicious_null_literal(&title),
                "{ctx} row {} has literal {title:?} in UrlPasteItem::title",
                paste.id
            );
        }
    }
}

/// Checks whether a legacy 2.x disk asset exists under the copied backup root using the same
/// directory layout Kotlin 2.x wrote (`images/<rel>`, `files/<rel>`, or `<basePath>/<rel>`).
fn legacy_expected_file_paths(item: &PasteItem, storage_root: &Path) -> Vec<PathBuf> {
    let (PasteItem::Files(files) | PasteItem::Images(files)) = item else {
        return Vec::new();
    };
    let is_managed = files
        .base_path
        .as_deref()
        .is_none_or(|s| s.trim().is_empty());
    let base = match files.base_path.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(path) => PathBuf::from(path),
        None => {
            let folder = if matches!(item, PasteItem::Images(_)) {
                "images"
            } else {
                "files"
            };
            storage_root.join(folder)
        }
    };
    files
        .relative_path_list
        .iter()
        .map(|rel| {
            if is_managed {
                rel.split(['/', '\\'])
                    .filter(|seg| !seg.is_empty())
                    .fold(base.clone(), |acc, seg| acc.join(seg))
            } else {
                base.join(rel)
            }
        })
        .collect()
}

fn legacy_expected_opengraph_exists(paste: &PasteData, storage_root: &Path) -> bool {
    let Some(item @ PasteItem::Url(_)) = paste.paste_appear_item.as_ref() else {
        return false;
    };
    if item.marketing_path().is_some() {
        return false;
    }
    let dir = storage_root
        .join("opengraph")
        .join(&paste.app_instance_id)
        .join(local_ymd(paste.create_time))
        .join(paste.id.to_string());
    dir.join(format!("openGraphImage-{}.png", item.hash()))
        .is_file()
        || dir.join("openGraphImage.png").is_file()
}

fn verify_config_and_metadata(temp_root: &Path, database: &Arc<Database>) {
    let cfg_path = temp_root.join(LEGACY_CONFIG_FILE_NAME);
    if cfg_path.is_file() {
        let raw: serde_json::Value = serde_json::from_str(&fs::read_to_string(&cfg_path).unwrap())
            .expect("legacy 2.x appConfig.json must parse as JSON");
        let (migrated, _state) =
            migrate_legacy_value(&raw).expect("legacy 2.x appConfig.json must migrate cleanly");
        let loaded = load_app_config_readonly_from_dir(temp_root);
        assert_eq!(loaded, migrated);
    }

    let raw_devices: HashMap<String, String> = {
        let conn = database.connection();
        let mut stmt = conn
            .prepare("SELECT appInstanceId, hostInfo FROM SyncRuntimeInfoEntity")
            .unwrap();
        stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
    };
    let devices = SqlSyncRuntimeInfoDao::new(database.clone())
        .get_all_sync_runtime_infos()
        .unwrap();
    assert_eq!(devices.len(), raw_devices.len());
    for device in &devices {
        assert!(!device.app_instance_id.is_empty());
        let raw_host_info = raw_devices.get(&device.app_instance_id).unwrap_or_else(|| {
            panic!(
                "missing raw SyncRuntimeInfoEntity row for {}",
                device.app_instance_id
            )
        });
        let expected_hosts: Vec<HostInfo> =
            serde_json::from_str(raw_host_info).unwrap_or_else(|err| {
                panic!(
                    "device {} has undecodable hostInfo JSON {raw_host_info:?}: {err}",
                    device.app_instance_id
                )
            });
        assert_eq!(
            device.host_info_list, expected_hosts,
            "device {} host_info_list diverged from stored hostInfo (possible silent fallback)",
            device.app_instance_id
        );
    }

    // Verify all historical PasteTaskEntity rows decode without panic or unrecognized garbage.
    let (mut polymorphic_ok, mut legacy_untagged_sync_ok, mut unknown_tasks) = (0usize, 0usize, 0);
    {
        let conn = database.connection();
        let mut stmt = conn
            .prepare("SELECT taskId, taskType, status, extraInfo FROM PasteTaskEntity")
            .unwrap();
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i32>(1)?,
                    row.get::<_, i32>(2)?,
                    row.get::<_, String>(3)?,
                ))
            })
            .unwrap();
        for row in rows {
            let (task_id, kind, status, extra_info) = row.unwrap();
            if PasteTaskExtraInfo::from_json(&extra_info).is_ok() {
                polymorphic_ok += 1;
            } else if kind == task_type::SYNC_PASTE_TASK
                && serde_json::from_str::<SyncExtraInfo>(&extra_info).is_ok()
            {
                // Kotlin 2.x wrote concrete `SyncExtraInfo` (without `"type":"sync"`) when
                // finishing some sync tasks (`status = SUCCESS`).
                legacy_untagged_sync_ok += 1;
            } else {
                unknown_tasks += 1;
                eprintln!(
                    "undecodable PasteTaskEntity row taskId={task_id} taskType={kind} status={status}: {extra_info}"
                );
            }
        }
    }
    assert_eq!(
        unknown_tasks, 0,
        "found {unknown_tasks} undecodable PasteTaskEntity rows"
    );
    println!(
        "metadata verified: {} sync devices, {} polymorphic tasks, {} legacy untagged sync tasks",
        devices.len(),
        polymorphic_ok,
        legacy_untagged_sync_ok
    );
}

fn verify_stored_json_integrity(database: &Database) {
    let conn = database.connection();
    let mut stmt = conn
        .prepare(
            "SELECT id, pasteState, pasteAppearItem, pasteCollection FROM PasteDataEntity \
             WHERE pasteState != -1",
        )
        .unwrap();
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i32>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, String>(3)?,
            ))
        })
        .unwrap();
    let mut checked = 0usize;
    let mut normalized_rows = 0usize;
    for row in rows {
        let (id, state, appear, collection) = row.unwrap();
        if state == paste_state::LOADED {
            let appear_str = appear
                .as_deref()
                .unwrap_or_else(|| panic!("LOADED row {id} has NULL pasteAppearItem"));
            let decoded = PasteItem::from_stored_json(appear_str)
                .unwrap_or_else(|| panic!("LOADED row {id} pasteAppearItem failed to decode"));
            let reencoded = decoded.to_stored_json();
            if reencoded != appear_str {
                normalized_rows += 1;
            }
            let redecoded = PasteItem::from_stored_json(&reencoded).unwrap_or_else(|| {
                panic!("LOADED row {id} re-encoded pasteAppearItem failed to decode")
            });
            assert_eq!(
                redecoded, decoded,
                "LOADED row {id} pasteAppearItem lost semantics across stored JSON round-trip"
            );
        }
        let decoded_col = PasteCollection::from_stored_json(&collection)
            .unwrap_or_else(|| panic!("row {id} pasteCollection failed to decode"));
        let reencoded_col = decoded_col.to_stored_json();
        if reencoded_col != collection {
            normalized_rows += 1;
        }
        let redecoded_col = PasteCollection::from_stored_json(&reencoded_col)
            .unwrap_or_else(|| panic!("row {id} re-encoded pasteCollection failed to decode"));
        assert_eq!(
            redecoded_col, decoded_col,
            "row {id} pasteCollection lost semantics across stored JSON round-trip"
        );
        checked += 1;
    }
    println!(
        "stored JSON decoded cleanly across {checked} active rows ({normalized_rows} differed on re-serialization)"
    );
}

fn collect_all_via_service_pagination(service: &PasteService, page_size: i64) -> Vec<PasteData> {
    let mut all = Vec::new();
    let mut after = None;
    loop {
        let page = service
            .query_page(&PastePageQuery {
                search_terms: Vec::new(),
                local: None,
                paste_type_codes: Vec::new(),
                include_unknown_paste_type: false,
                tag_id: None,
                limit: page_size,
                after,
            })
            .unwrap();
        all.extend(page.items);
        match page.next_cursor {
            Some(cursor) => after = Some(cursor),
            None => break,
        }
    }
    all
}

fn pick_samples_by_type(rows: &[PasteData]) -> BTreeMap<i32, Vec<PasteData>> {
    let mut by_type: BTreeMap<i32, Vec<&PasteData>> = BTreeMap::new();
    for row in rows {
        if row.paste_state == paste_state::LOADED {
            by_type.entry(row.paste_type).or_default().push(row);
        }
    }
    let mut sampled: BTreeMap<i32, Vec<PasteData>> = BTreeMap::new();
    for (code, group) in by_type {
        let mut chosen_ids = HashSet::new();
        let mut picks = Vec::new();
        // Newest row, oldest row, plus one row with extraInfo (if any) and one without source.
        let candidates = [
            group.first().copied(),
            group.last().copied(),
            group.iter().copied().find(|p| {
                p.paste_appear_item
                    .as_ref()
                    .and_then(PasteItem::extra_info)
                    .is_some()
            }),
            group.iter().copied().find(|p| p.source.is_none()),
        ];
        for candidate in candidates.into_iter().flatten() {
            if chosen_ids.insert(candidate.id) {
                picks.push(candidate.clone());
            }
            if picks.len() >= 3 {
                break;
            }
        }
        sampled.insert(code, picks);
    }
    sampled
}

#[test]
#[ignore = "needs local CrossPaste 2.x backup directory (defaults to ~/Library/Application Support/CrossPaste.backup-2.3.2)"]
fn legacy_2x_backup_full_lifecycle_replay() {
    let backup_dir = resolve_backup_dir();
    let workspace = tempfile::tempdir().unwrap();
    let temp_root = workspace.path().join("legacy-copy");
    let db_path = copy_backup_to_temp(&backup_dir, &temp_root);

    let database = Arc::new(Database::open(&db_path).unwrap());
    verify_config_and_metadata(&temp_root, &database);
    verify_stored_json_integrity(&database);

    let local_app_id: String = database
        .connection()
        .query_row(
            "SELECT appInstanceId FROM PasteDataEntity WHERE pasteState != -1 \
             GROUP BY appInstanceId ORDER BY COUNT(*) DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let (paste_dao, tag_dao, service) =
        build_service(&local_app_id, database.clone(), temp_root.clone());
    let assets = PasteAssetResolver::from_root(temp_root.clone());
    let provider = UserDataPathProvider::new(temp_root.clone());

    // 1. Load every active row, verify pagination parity, and audit every PasteCardViewModel /
    //    PasteDetailViewModel for literal "null"/"undefined", broken images, or lost paths.
    let all_rows = paste_dao.get_paste_data_list(i64::MAX).unwrap();
    assert!(!all_rows.is_empty(), "backup database has no active rows");
    let paged_rows = collect_all_via_service_pagination(&service, 50);
    let all_ids: Vec<i64> = all_rows.iter().map(|p| p.id).collect();
    let paged_ids: Vec<i64> = paged_rows.iter().map(|p| p.id).collect();
    assert_eq!(
        paged_ids, all_ids,
        "PasteService::query_page must match full list identically"
    );

    let mut counts_by_kind: HashMap<PasteKind, usize> = HashMap::new();
    let mut verified_images = 0usize;
    let mut verified_files = 0usize;
    let mut verified_opengraph = 0usize;
    let mut verified_icons = 0usize;

    for paste in &all_rows {
        if paste.paste_state == paste_state::LOADED {
            assert!(
                paste.is_valid(),
                "legacy LOADED row {} (type={}) failed is_valid()",
                paste.id,
                paste.paste_type
            );
        }
        let card = PasteCardViewModel::from_paste_data(paste, &assets);
        let tags = tag_dao.get_paste_tags(paste.id).unwrap();
        let detail = PasteDetailViewModel::from_paste_data(paste, tags, &assets);

        *counts_by_kind.entry(card.kind).or_default() += 1;
        assert_no_suspicious_card_literals(paste, &card, "initial-load");
        assert_eq!(card.title, detail.title, "row {} title parity", paste.id);
        assert_eq!(
            card.source_icon_path, detail.source_icon_path,
            "row {} source icon parity",
            paste.id
        );

        if let Some(item @ (PasteItem::Images(_) | PasteItem::Files(_))) =
            paste.paste_appear_item.as_ref()
        {
            let expected_existing: Vec<PathBuf> = legacy_expected_file_paths(item, &temp_root)
                .into_iter()
                .filter(|p| p.exists())
                .collect();
            if !expected_existing.is_empty() {
                let resolved = assets.resolve_file_paths(item);
                assert!(
                    resolved.iter().any(|p| p.exists()),
                    "row {} lost existing asset path(s): legacy={expected_existing:?}, resolved={resolved:?}",
                    paste.id
                );
                assert!(
                    card.primary_file_path
                        .as_deref()
                        .is_some_and(|p| Path::new(p).exists()),
                    "row {} missing card.primary_file_path",
                    paste.id
                );
                if matches!(item, PasteItem::Images(_)) {
                    let thumb = card
                        .thumbnail_path
                        .as_deref()
                        .unwrap_or_else(|| panic!("image row {} missing thumbnail_path", paste.id));
                    assert!(
                        Path::new(thumb).is_file(),
                        "image row {} thumbnail does not exist: {thumb}",
                        paste.id
                    );
                    assert!(
                        card.image_width.is_some_and(|w| w > 0)
                            && card.image_height.is_some_and(|h| h > 0),
                        "image row {} failed dimension decode (possible broken image): {:?}",
                        paste.id,
                        (card.image_width, card.image_height)
                    );
                    assert_eq!(card.thumbnail_path, detail.image_path);
                    assert_eq!(card.image_width, detail.image_width);
                    assert_eq!(card.image_height, detail.image_height);
                    verified_images += 1;
                } else {
                    verified_files += 1;
                }
            }
        }

        if legacy_expected_opengraph_exists(paste, &temp_root) {
            let thumb = card.thumbnail_path.as_deref().unwrap_or_else(|| {
                panic!(
                    "URL row {} has opengraph PNG on disk but card.thumbnail_path is None",
                    paste.id
                )
            });
            assert!(
                Path::new(thumb).is_file(),
                "URL row {} thumbnail_path missing on disk: {thumb}",
                paste.id
            );
            verified_opengraph += 1;
        }

        if let Some(source) = paste.source.as_deref() {
            let icons_root = provider.resolve(AppFileType::Icon);
            let is_nonempty_regular = |p: PathBuf| {
                fs::symlink_metadata(&p)
                    .is_ok_and(|m| m.is_file() && !m.file_type().is_symlink() && m.len() > 0)
            };
            let icon_on_disk = is_nonempty_regular(
                icons_root
                    .join(&paste.app_instance_id)
                    .join(format!("{source}.png")),
            ) || is_nonempty_regular(icons_root.join(format!("{source}.png")));
            if icon_on_disk && SourceIcon::new(&provider, &paste.app_instance_id, source).is_some()
            {
                let icon_path = card.source_icon_path.as_deref().unwrap_or_else(|| {
                    panic!(
                        "row {} has cached source icon for {source:?} but card.source_icon_path is None",
                        paste.id
                    )
                });
                assert!(Path::new(icon_path).is_file());
                verified_icons += 1;
            }
        }
    }

    println!(
        "initial audit passed: {} rows ({counts_by_kind:?}), images={verified_images}, \
         files={verified_files}, opengraph={verified_opengraph}, icons={verified_icons}",
        all_rows.len()
    );

    // 2. Sampled write-lifecycle replay per PasteType: title update, content edit, tagging.
    let samples = pick_samples_by_type(&all_rows);
    assert!(
        samples.len() >= 5,
        "expected diverse PasteTypes in 2.x backup, got {:?}",
        samples.keys().collect::<Vec<_>>()
    );

    let replay_tag = service
        .create_tag("S6ReplayTag", 0xFF33_66CC_u32 as i64)
        .unwrap();
    let mut edited_titles_by_id: HashMap<i64, String> = HashMap::new();
    let mut edited_text_by_id: HashMap<i64, String> = HashMap::new();
    let mut edited_html_by_id: HashMap<i64, String> = HashMap::new();
    let mut edited_color_by_id: HashMap<i64, i32> = HashMap::new();
    let mut tagged_ids: HashSet<i64> = HashSet::new();

    for (&type_code, picks) in &samples {
        for (idx, sample) in picks.iter().enumerate() {
            let token = format!("S6ReplayTitleT{type_code}I{idx}Row{}", sample.id);
            service
                .update_paste_title(sample.id, &token)
                .unwrap_or_else(|err| {
                    panic!(
                        "update_paste_title failed (possible false CAS conflict) on row {} (type={type_code}): {err}",
                        sample.id
                    )
                });
            let reloaded = service.get_paste_detail(sample.id).unwrap().paste;
            let reloaded_card = PasteCardViewModel::from_paste_data(&reloaded, &assets);
            assert_eq!(reloaded_card.title.as_deref(), Some(token.as_str()));
            assert_no_suspicious_card_literals(&reloaded, &reloaded_card, "after-title-edit");

            let search_hits = service
                .query_page(&PastePageQuery {
                    search_terms: vec![token.clone()],
                    local: None,
                    paste_type_codes: Vec::new(),
                    include_unknown_paste_type: false,
                    tag_id: None,
                    limit: 20,
                    after: None,
                })
                .unwrap();
            assert!(
                search_hits.items.iter().any(|p| p.id == sample.id),
                "FTS search for updated title {token} missed row {}",
                sample.id
            );
            edited_titles_by_id.insert(sample.id, token.clone());

            // Content edit per editable type (immediately after title update to catch CAS drift).
            match PasteType::from_code(type_code) {
                PasteType::TEXT => {
                    let PasteEditTarget::Text {
                        original_content_hash,
                        text,
                        ..
                    } = service.load_paste_for_edit(sample.id).unwrap()
                    else {
                        panic!("expected Text edit target for row {}", sample.id);
                    };
                    let new_text = format!("{text}\n[s6-edited-{}]", sample.id);
                    let outcome = service
                        .update_paste_text_content(
                            sample.id,
                            new_text.clone(),
                            &original_content_hash,
                        )
                        .unwrap();
                    assert_eq!(
                        outcome,
                        PasteEditOutcome::Updated,
                        "false CAS conflict editing TEXT row {}",
                        sample.id
                    );
                    let after_edit = service.get_paste_detail(sample.id).unwrap().paste;
                    assert!(after_edit.is_valid());
                    assert_eq!(
                        after_edit
                            .paste_appear_item
                            .as_ref()
                            .and_then(PasteItem::user_edit_name)
                            .as_deref(),
                        Some(token.as_str()),
                        "TEXT edit must preserve user_edit_name on row {}",
                        sample.id
                    );
                    edited_text_by_id.insert(sample.id, new_text);
                }
                PasteType::HTML => {
                    let PasteEditTarget::Html {
                        original_content_hash,
                        background_argb,
                        ..
                    } = service.load_paste_for_edit(sample.id).unwrap()
                    else {
                        panic!("expected Html edit target for row {}", sample.id);
                    };
                    let new_html = format!("<p>S6 Edited HTML {}</p>", sample.id);
                    let plain = format!("S6 Edited HTML {}", sample.id);
                    let outcome = service
                        .update_paste_html_content(
                            sample.id,
                            new_html.clone(),
                            plain.clone(),
                            &original_content_hash,
                        )
                        .unwrap();
                    assert_eq!(
                        outcome,
                        PasteEditOutcome::Updated,
                        "false CAS conflict editing HTML row {}",
                        sample.id
                    );
                    let after_edit = service.get_paste_detail(sample.id).unwrap().paste;
                    assert!(after_edit.is_valid());
                    let after_card = PasteCardViewModel::from_paste_data(&after_edit, &assets);
                    assert_eq!(after_card.title.as_deref(), Some(token.as_str()));
                    assert_eq!(after_card.rich_background_argb, background_argb);
                    edited_html_by_id.insert(sample.id, new_html);
                }
                PasteType::COLOR => {
                    let PasteItem::Color(color_item) = reloaded.paste_appear_item.as_ref().unwrap()
                    else {
                        panic!("expected Color appear item for row {}", sample.id);
                    };
                    let new_color = 0xFF12_3456_u32 as i32;
                    let target_color = if color_item.color == new_color {
                        0xFF65_4321_u32 as i32
                    } else {
                        new_color
                    };
                    let outcome = service
                        .update_paste_color(sample.id, target_color, color_item.color)
                        .unwrap();
                    assert_eq!(
                        outcome,
                        PasteEditOutcome::Updated,
                        "false CAS conflict editing COLOR row {}",
                        sample.id
                    );
                    let after_edit = service.get_paste_detail(sample.id).unwrap().paste;
                    assert!(after_edit.is_valid());
                    let after_card = PasteCardViewModel::from_paste_data(&after_edit, &assets);
                    assert_eq!(after_card.color_argb, Some(target_color));
                    assert_eq!(after_card.title.as_deref(), Some(token.as_str()));
                    edited_color_by_id.insert(sample.id, target_color);
                }
                _ => {}
            }

            // Tagging replay across every sampled type.
            let pinned = service.toggle_paste_tag(sample.id, replay_tag.id).unwrap();
            assert!(pinned.contains(&replay_tag.id));
            tagged_ids.insert(sample.id);
        }
    }

    let tagged_page = service
        .query_page(&PastePageQuery {
            search_terms: Vec::new(),
            local: None,
            paste_type_codes: Vec::new(),
            include_unknown_paste_type: false,
            tag_id: Some(replay_tag.id),
            limit: 200,
            after: None,
        })
        .unwrap();
    let queried_tagged_ids: HashSet<i64> = tagged_page.items.iter().map(|p| p.id).collect();
    assert_eq!(
        queried_tagged_ids, tagged_ids,
        "tag query must return the exact tagged sample set"
    );
    println!(
        "write replay passed: {} titles updated, {} text / {} html / {} color edited, {} tagged",
        edited_titles_by_id.len(),
        edited_text_by_id.len(),
        edited_html_by_id.len(),
        edited_color_by_id.len(),
        tagged_ids.len()
    );

    // Snapshot expected `(paste_type, hash)` multiset before export so we can verify zero loss.
    let pre_export_rows = paste_dao.get_paste_data_list(i64::MAX).unwrap();
    let mut expected_signatures: HashMap<(i32, String), usize> = HashMap::new();
    for row in &pre_export_rows {
        *expected_signatures
            .entry((row.paste_type, row.hash.clone()))
            .or_default() += 1;
    }

    // 3. Full `.data` export -> import into a fresh empty DB and storage root.
    let export_dir = workspace.path().join("exports");
    fs::create_dir_all(&export_dir).unwrap();
    let all_type_codes: Vec<i32> = PasteType::ALL.iter().map(|t| t.code).collect();
    let export_outcome = service.export_pastes(
        &PasteExportRequest {
            types: all_type_codes.clone(),
            only_tagged: false,
            max_file_size_bytes: None,
            export_dir: export_dir.clone(),
        },
        |_| {},
    );
    let (archive_name, exported_count) = match export_outcome {
        PasteExportOutcome::Success {
            file_name,
            exported_count,
        } => (file_name, exported_count),
        other => panic!("expected full export Success, got {other:?}"),
    };
    assert_eq!(
        exported_count as usize,
        pre_export_rows.len(),
        "full export unexpectedly skipped rows (exported={exported_count}, active={})",
        pre_export_rows.len()
    );

    let fresh_root = workspace.path().join("fresh-import");
    fs::create_dir_all(fresh_root.join("data")).unwrap();
    let fresh_db = Arc::new(Database::open(&fresh_root.join("data/crosspaste.db")).unwrap());
    let (fresh_dao, _, fresh_service) =
        build_service("replay-fresh-target", fresh_db.clone(), fresh_root.clone());
    let fresh_assets = PasteAssetResolver::from_root(fresh_root.clone());

    let import_outcome = fresh_service.import_pastes(&export_dir.join(&archive_name), |_| {});
    assert_eq!(
        import_outcome,
        PasteImportOutcome::Completed {
            success_count: exported_count,
            total_count: exported_count,
        },
        "import into empty DB lost or failed rows"
    );

    let invalid_loaded_sql_count: i64 = fresh_db
        .connection()
        .query_row(
            "SELECT COUNT(*) FROM PasteDataEntity \
             WHERE pasteState = 1 AND (pasteAppearItem IS NULL OR pasteAppearItem = '')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        invalid_loaded_sql_count, 0,
        "found LOADED rows with NULL/empty pasteAppearItem after import"
    );

    let imported_rows = fresh_dao.get_paste_data_list(i64::MAX).unwrap();
    assert_eq!(imported_rows.len(), exported_count as usize);

    let mut imported_signatures: HashMap<(i32, String), usize> = HashMap::new();
    let mut imported_titles: HashSet<String> = HashSet::new();
    let mut imported_texts: HashSet<String> = HashSet::new();
    let mut imported_htmls: HashSet<String> = HashSet::new();
    let mut imported_colors: HashSet<i32> = HashSet::new();
    let mut imported_images_ok = 0usize;

    for paste in &imported_rows {
        assert_eq!(paste.paste_state, paste_state::LOADED);
        assert!(
            paste.is_valid(),
            "imported LOADED row {} (type={}) is invalid",
            paste.id,
            paste.paste_type
        );
        *imported_signatures
            .entry((paste.paste_type, paste.hash.clone()))
            .or_default() += 1;

        let card = PasteCardViewModel::from_paste_data(paste, &fresh_assets);
        assert_no_suspicious_card_literals(paste, &card, "post-import");

        if let Some(title) = card.title.clone() {
            imported_titles.insert(title);
        }
        match paste.paste_appear_item.as_ref() {
            Some(PasteItem::Text(t)) => {
                imported_texts.insert(t.text.clone());
            }
            Some(PasteItem::Html(h)) => {
                imported_htmls.insert(h.html.clone());
            }
            Some(PasteItem::Color(c)) => {
                imported_colors.insert(c.color);
            }
            Some(PasteItem::Images(_)) => {
                let primary = card.primary_file_path.as_deref().unwrap_or_else(|| {
                    panic!("imported image row {} lost primary_file_path", paste.id)
                });
                let thumb = card.thumbnail_path.as_deref().unwrap_or_else(|| {
                    panic!("imported image row {} lost thumbnail_path", paste.id)
                });
                assert!(
                    Path::new(primary).starts_with(&fresh_root) && Path::new(primary).is_file(),
                    "imported image row {} not stored under fresh root: {primary}",
                    paste.id
                );
                assert_eq!(primary, thumb);
                assert!(
                    card.image_width.is_some_and(|w| w > 0)
                        && card.image_height.is_some_and(|h| h > 0),
                    "imported image row {} has broken image dimensions: {:?}",
                    paste.id,
                    (card.image_width, card.image_height)
                );
                imported_images_ok += 1;
            }
            _ => {}
        }
    }

    assert_eq!(
        imported_signatures, expected_signatures,
        "exported vs imported (paste_type, hash) multiset mismatch"
    );
    assert_eq!(
        imported_images_ok, verified_images,
        "imported image count mismatch"
    );
    for title in edited_titles_by_id.values() {
        assert!(
            imported_titles.contains(title),
            "edited title {title:?} lost across export/import"
        );
    }
    for text in edited_text_by_id.values() {
        assert!(
            imported_texts.contains(text),
            "edited TEXT content lost across export/import"
        );
    }
    for html in edited_html_by_id.values() {
        assert!(
            imported_htmls.contains(html),
            "edited HTML content lost across export/import"
        );
    }
    for color in edited_color_by_id.values() {
        assert!(
            imported_colors.contains(color),
            "edited COLOR {color} lost across export/import"
        );
    }

    // 4. Tagged-only `.data` export -> import into a second empty DB.
    //    `only_tagged: true` exports every active row linked to ANY tag (including pre-existing
    //    tags in the backup), not just the newly created `replay_tag`.
    let mut expected_tagged_signatures: HashMap<(i32, String), usize> = HashMap::new();
    let mut expected_tagged_count = 0usize;
    for row in &pre_export_rows {
        if !tag_dao.get_paste_tags(row.id).unwrap().is_empty() {
            *expected_tagged_signatures
                .entry((row.paste_type, row.hash.clone()))
                .or_default() += 1;
            expected_tagged_count += 1;
        }
    }
    assert!(
        expected_tagged_count >= tagged_ids.len(),
        "every newly tagged sample must be included in the tagged export set"
    );

    let tagged_export_dir = workspace.path().join("exports-tagged");
    fs::create_dir_all(&tagged_export_dir).unwrap();
    let tagged_export = service.export_pastes(
        &PasteExportRequest {
            types: all_type_codes,
            only_tagged: true,
            max_file_size_bytes: None,
            export_dir: tagged_export_dir.clone(),
        },
        |_| {},
    );
    let (tagged_archive, tagged_exported_count) = match tagged_export {
        PasteExportOutcome::Success {
            file_name,
            exported_count,
        } => (file_name, exported_count),
        other => panic!("expected tagged export Success, got {other:?}"),
    };
    assert_eq!(tagged_exported_count as usize, expected_tagged_count);

    let tagged_root = workspace.path().join("fresh-tagged-import");
    fs::create_dir_all(tagged_root.join("data")).unwrap();
    let tagged_db = Arc::new(Database::open(&tagged_root.join("data/crosspaste.db")).unwrap());
    let (tagged_dao, _, tagged_service) =
        build_service("replay-tagged-target", tagged_db, tagged_root);
    assert_eq!(
        tagged_service.import_pastes(&tagged_export_dir.join(&tagged_archive), |_| {}),
        PasteImportOutcome::Completed {
            success_count: tagged_exported_count,
            total_count: tagged_exported_count,
        }
    );
    let imported_tagged_rows = tagged_dao.get_paste_data_list(i64::MAX).unwrap();
    assert_eq!(imported_tagged_rows.len(), expected_tagged_count);
    let mut imported_tagged_signatures: HashMap<(i32, String), usize> = HashMap::new();
    for paste in &imported_tagged_rows {
        assert_eq!(paste.paste_state, paste_state::LOADED);
        assert!(
            paste.is_valid(),
            "imported tagged row {} (type={}) is invalid",
            paste.id,
            paste.paste_type
        );
        *imported_tagged_signatures
            .entry((paste.paste_type, paste.hash.clone()))
            .or_default() += 1;
    }
    assert_eq!(
        imported_tagged_signatures, expected_tagged_signatures,
        "tagged export vs import (paste_type, hash) multiset mismatch"
    );

    println!(
        "export/import replay passed: {exported_count} full rows ({imported_images_ok} images) \
         and {tagged_exported_count} tagged rows round-tripped with zero data loss and zero invalid LOADED rows"
    );
}
