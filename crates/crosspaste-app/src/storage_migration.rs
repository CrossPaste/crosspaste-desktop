//! Storage path migration and large-file destination validation.
//!
//! Ports Kotlin `DesktopMigration.kt` and `LargeFileDestination.kt`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crosspaste_core::file_utils::copy_path;
use crosspaste_storage::DB_NAME;
use crosspaste_storage::paste::rewrite_managed_base_paths;
use crosspaste_storage::path::{AppFileType, UserDataPathProvider, normalize_dir_for_comparison};
use tracing::{error, info, warn};

use crate::config::{AppConfig, ConfigManager, SyncedBackupUpdateError};
use crate::paths;

/// Human-readable message returned when storage migration is attempted in a debug build.
///
/// Debug builds always pin storage to `.dev-data` (ignoring custom `storage.customPath` in
/// `config.json`), so allowing migration in debug builds would move `.dev-data` away and
/// relaunch into an empty database.
pub const DEBUG_MIGRATION_DISABLED_MESSAGE: &str = "Storage migration is disabled in debug builds";

/// Every managed storage subdirectory copied during a storage migration (matching Kotlin
/// `DesktopMigration.types`).
const MIGRATION_FILE_TYPES: [AppFileType; 13] = [
    AppFileType::File,
    AppFileType::Image,
    AppFileType::Html,
    AppFileType::Rtf,
    AppFileType::Icon,
    AppFileType::Favicon,
    AppFileType::FileExtIcon,
    AppFileType::OpenGraph,
    AppFileType::Video,
    AppFileType::Temp,
    AppFileType::Marketing,
    AppFileType::Plugin,
    AppFileType::PluginData,
];

/// Kotlin `AppConfig.resolveLargeFileDestination`: returns the configured large-file folder, or
/// the platform Downloads directory when unconfigured.
pub fn resolve_large_file_destination(config: &AppConfig) -> PathBuf {
    let trimmed = config.sync.large_file_destination_path.trim();
    if !trimmed.is_empty() {
        return PathBuf::from(trimmed);
    }
    paths::downloads_dir().unwrap_or_else(|_| PathBuf::from("Downloads"))
}

/// Kotlin `validateLargeFileDestination`: returns the i18n error key when `destination` cannot
/// hold received large files, or `None` when usable.
///
/// Unlike storage migration, a non-empty directory is allowed (e.g., `Downloads`).
pub fn validate_large_file_destination(
    destination: &Path,
    managed_storage_path: &Path,
) -> Option<&'static str> {
    if !destination.exists() {
        return Some("directory_not_exist");
    }
    if !destination.is_dir() {
        return Some("not_a_directory");
    }
    if is_inside(destination, managed_storage_path) {
        return Some("cant_select_child_directory");
    }
    if !has_write_permission(destination) {
        return Some("no_write_permission");
    }
    None
}

/// Kotlin `DesktopMigration.checkMigrationPath`: returns the i18n error key when `migration_path`
/// cannot be selected as a new storage root, or `None` when usable.
pub fn check_migration_path(
    migration_path: &Path,
    current_storage_path: &Path,
) -> Option<&'static str> {
    if !migration_path.exists() {
        return Some("directory_not_exist");
    }
    if !migration_path.is_dir() {
        return Some("not_a_directory");
    }

    let migration_norm = normalize_dir_for_comparison(migration_path);
    let current_norm = normalize_dir_for_comparison(current_storage_path);

    // Match Kotlin's order:
    // 1. currentStoragePath inside migrationPath (or same dir) -> cant_select_child_directory
    //    Wait: Kotlin compares `currentStoragePathString.startsWith(migrationPathString)` first
    //    (where migrationPathString has trailing sep), then `migrationPathString.startsWith(currentStoragePathString)`.
    if current_norm.starts_with(&migration_norm) && current_norm != migration_norm {
        return Some("cant_select_child_directory");
    }
    if migration_norm.starts_with(&current_norm) {
        return Some("cant_select_parent_directory");
    }

    let has_visible_entries = match fs::read_dir(migration_path) {
        Ok(entries) => entries
            .flatten()
            .any(|entry| !entry.file_name().to_string_lossy().starts_with('.')),
        Err(_) => return Some("no_write_permission"),
    };
    if has_visible_entries {
        return Some("directory_not_empty");
    }

    if !has_write_permission(migration_path) {
        return Some("no_write_permission");
    }
    None
}

/// Kotlin `DesktopMigration.migration`: copies the SQLite database (plus any lingering `-wal`)
/// and every managed asset directory from `current_storage_root` into `target_path`, durably
/// points `config.json` at `target_path`, and finally deletes the copied origin directories.
///
/// Caller MUST stop all services and close SQLite before invoking this, while still holding
/// `app.lock`.
pub fn migrate_storage(
    current_storage_root: &Path,
    target_path: &Path,
    config_manager: &ConfigManager,
) -> Result<(), String> {
    if let Some(error_key) = check_migration_path(target_path, current_storage_root) {
        return Err(error_key.to_owned());
    }

    let origin_provider = UserDataPathProvider::new(current_storage_root.to_path_buf());
    let target_provider = UserDataPathProvider::new(target_path.to_path_buf());

    let origin_data_dir = origin_provider.resolve(AppFileType::Data);
    let origin_db = origin_data_dir.join(DB_NAME);
    let origin_wal = origin_data_dir.join(format!("{DB_NAME}-wal"));

    let origin_type_dirs: Vec<(AppFileType, PathBuf)> = MIGRATION_FILE_TYPES
        .iter()
        .map(|&ty| (ty, origin_provider.resolve(ty)))
        .collect();

    let mut created_target_paths: Vec<PathBuf> = Vec::new();
    let copy_result: io::Result<()> = (|| {
        info!(from = %current_storage_root.display(), to = %target_path.display(), "Migrating storage data");
        let target_data_dir = target_provider.resolve(AppFileType::Data);
        let target_db = target_data_dir.join(DB_NAME);
        if origin_db.exists() {
            created_target_paths.push(target_data_dir.clone());
            fs::create_dir_all(&target_data_dir)?;
            copy_path(&origin_db, &target_db)?;
            if origin_wal.exists() {
                copy_path(&origin_wal, &target_data_dir.join(format!("{DB_NAME}-wal")))?;
            }
        }

        let mut migrated_dirs: Vec<(PathBuf, PathBuf)> = Vec::new();
        for (ty, origin_dir) in &origin_type_dirs {
            if !origin_dir.exists() {
                continue;
            }
            let target_dir = target_provider.resolve(*ty);
            created_target_paths.push(target_dir.clone());
            copy_path(origin_dir, &target_dir)?;
            migrated_dirs.push((origin_dir.clone(), target_dir));
        }

        // Rebind absolute `basePath` values pointing inside actually-migrated directories in the
        // copied target database before switching `config.json` and deleting origin directories.
        if target_db.exists() && !migrated_dirs.is_empty() {
            let rewritten =
                rewrite_managed_base_paths(&target_db, &migrated_dirs).map_err(io::Error::other)?;
            if rewritten > 0 {
                info!(
                    rewritten,
                    from = %current_storage_root.display(),
                    to = %target_path.display(),
                    "Rebound managed basePath references in migrated database"
                );
            }
        }

        Ok(())
    })();

    if let Err(err) = copy_result {
        error!(%err, "Storage migration failed; rolling back created migration paths");
        for path in created_target_paths.iter().rev() {
            if path.exists() {
                delete_quietly(path);
            }
        }
        return Err(err.to_string());
    }

    // Commit both `config.json.bak` and `config.json` to `target_path` under one lock so
    // corruption recovery can never roll back to the soon-to-be-deleted origin directory.
    // On a clean rollback, delete the staged target copy and leave origin + config untouched.
    // If rolling back `.bak` also fails, preserve both origin and target copies for recovery.
    let target_str = target_path.to_string_lossy().into_owned();
    match config_manager.update_with_synced_backup(|cfg| {
        cfg.storage.custom_path = target_str;
        cfg.storage.use_default_path = false;
    }) {
        Ok(_) => {}
        Err(SyncedBackupUpdateError::RolledBack(err)) => {
            error!(
                %err,
                "Storage migration config commit failed and rolled back cleanly; removing staged target copy"
            );
            for path in created_target_paths.iter().rev() {
                if path.exists() {
                    delete_quietly(path);
                }
            }
            return Err(err.to_string());
        }
        Err(SyncedBackupUpdateError::PartialCommit {
            write_error,
            rollback_error,
        }) => {
            error!(
                %write_error,
                ?rollback_error,
                "Storage migration config commit could not be confirmed rolled back; preserving both origin and target data copies for recovery"
            );
            return Err(match rollback_error {
                Some(rb) => format!(
                    "storage migration could not cleanly roll back config backup (write error: {write_error}; backup rollback error: {rb}); both origin and target data were preserved for recovery"
                ),
                None => format!(
                    "storage migration replaced config.json and config.json.bak but failed to confirm directory durability ({write_error}); both origin and target data were preserved for recovery"
                ),
            });
        }
    }

    // Both config.json and config.json.bak now point at the target copy; clean up origin data and
    // managed asset directories.
    if origin_data_dir.exists() {
        delete_quietly(&origin_data_dir);
    }
    for (_, origin_dir) in &origin_type_dirs {
        if origin_dir.exists() {
            delete_quietly(origin_dir);
        }
    }

    Ok(())
}

fn delete_quietly(path: &Path) {
    let result = if path.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    };
    match result {
        Ok(()) => info!(path = %path.display(), "Deleted migrated origin path"),
        Err(err) => warn!(path = %path.display(), %err, "Failed to delete migrated path"),
    }
}

fn has_write_permission(dir: &Path) -> bool {
    tempfile::tempfile_in(dir).is_ok()
}

/// Whether `child` sits at or below `parent` (resolving symlinks and comparing with OS case
/// semantics via [`crosspaste_storage::path::is_inside`]).
pub fn is_inside(child: &Path, parent: &Path) -> bool {
    crosspaste_storage::path::is_inside(child, parent)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_large_file_destination_matches_kotlin_rules() {
        let dir = tempfile::tempdir().unwrap();
        let managed = dir.path().join("managed");
        let managed_child = managed.join("sub");
        let external = dir.path().join("external");
        let missing = dir.path().join("missing");
        let file = dir.path().join("file.txt");
        fs::create_dir_all(&managed_child).unwrap();
        fs::create_dir_all(&external).unwrap();
        fs::write(&file, b"hi").unwrap();
        fs::write(external.join("existing.txt"), b"ok").unwrap();

        assert_eq!(
            validate_large_file_destination(&missing, &managed),
            Some("directory_not_exist")
        );
        assert_eq!(
            validate_large_file_destination(&file, &managed),
            Some("not_a_directory")
        );
        assert_eq!(
            validate_large_file_destination(&managed, &managed),
            Some("cant_select_child_directory")
        );
        assert_eq!(
            validate_large_file_destination(&managed_child, &managed),
            Some("cant_select_child_directory")
        );
        // Non-empty external directory is valid.
        assert_eq!(validate_large_file_destination(&external, &managed), None);
    }

    #[test]
    fn check_migration_path_rejects_invalid_targets_and_allows_hidden_only_dir() {
        let dir = tempfile::tempdir().unwrap();
        let current = dir.path().join("current");
        let child = current.join("nested");
        let non_empty = dir.path().join("non-empty");
        let target = dir.path().join("target");
        fs::create_dir_all(&child).unwrap();
        fs::create_dir_all(&non_empty).unwrap();
        fs::create_dir_all(&target).unwrap();
        fs::write(non_empty.join("data.txt"), b"x").unwrap();
        fs::write(target.join(".DS_Store"), b"ignored").unwrap();

        assert_eq!(
            check_migration_path(&dir.path().join("missing"), &current),
            Some("directory_not_exist")
        );
        assert_eq!(
            check_migration_path(dir.path(), &current),
            Some("cant_select_child_directory")
        );
        assert_eq!(
            check_migration_path(&child, &current),
            Some("cant_select_parent_directory")
        );
        assert_eq!(
            check_migration_path(&current, &current),
            Some("cant_select_parent_directory")
        );
        assert_eq!(
            check_migration_path(&non_empty, &current),
            Some("directory_not_empty")
        );
        assert_eq!(check_migration_path(&target, &current), None);
    }

    #[test]
    fn migrate_storage_copies_db_and_assets_updates_config_and_cleans_origin() {
        let dir = tempfile::tempdir().unwrap();
        let user_dir = dir.path().join("user");
        let origin = dir.path().join("origin");
        let target = dir.path().join("target");
        fs::create_dir_all(&user_dir).unwrap();
        fs::create_dir_all(origin.join("data")).unwrap();
        fs::create_dir_all(origin.join("images/peer")).unwrap();
        fs::create_dir_all(&target).unwrap();

        {
            let db =
                crosspaste_storage::Database::open(&origin.join("data").join(DB_NAME)).unwrap();
            db.connection()
                .execute(
                    "INSERT INTO TagEntity(name, color, sortOrder) VALUES ('keep', 1, 0)",
                    [],
                )
                .unwrap();
        }
        fs::write(origin.join("images/peer/a.png"), b"png-bytes").unwrap();
        // Non-storage file in origin (e.g. .metadata) must remain untouched.
        fs::write(origin.join(".metadata"), b"keep-me").unwrap();

        let config_manager = ConfigManager::for_user_dir(&user_dir, AppConfig::default());
        migrate_storage(&origin, &target, &config_manager).unwrap();

        let migrated_db =
            crosspaste_storage::Database::open(&target.join("data").join(DB_NAME)).unwrap();
        let tag: String = migrated_db
            .connection()
            .query_row("SELECT name FROM TagEntity", [], |row| row.get(0))
            .unwrap();
        assert_eq!(tag, "keep");
        assert_eq!(
            fs::read(target.join("images/peer/a.png")).unwrap(),
            b"png-bytes"
        );
        assert!(!origin.join("data").exists());
        assert!(!origin.join("images").exists());
        assert!(origin.join(".metadata").exists());

        let updated = config_manager.current();
        assert!(!updated.storage.use_default_path);
        assert_eq!(updated.storage.custom_path, target.to_string_lossy());
    }

    #[test]
    fn migrate_storage_rollback_preserves_preexisting_hidden_files() {
        let dir = tempfile::tempdir().unwrap();
        // Make `user_dir` a regular file so writing `appConfig.json` fails after copying data.
        let blocked_user_dir = dir.path().join("blocked-user-dir");
        fs::write(&blocked_user_dir, b"not-a-dir").unwrap();

        let origin = dir.path().join("origin");
        let target = dir.path().join("target");
        fs::create_dir_all(origin.join("data")).unwrap();
        fs::create_dir_all(origin.join("images/peer")).unwrap();
        fs::create_dir_all(&target).unwrap();

        crosspaste_storage::Database::open(&origin.join("data").join(DB_NAME)).unwrap();
        fs::write(origin.join("images/peer/a.png"), b"png-bytes").unwrap();
        fs::write(target.join(".existing"), b"user-hidden").unwrap();
        fs::write(target.join(".DS_Store"), b"finder-meta").unwrap();

        let config_manager = ConfigManager::for_user_dir(&blocked_user_dir, AppConfig::default());
        let err = migrate_storage(&origin, &target, &config_manager).unwrap_err();
        assert!(!err.is_empty());

        // Pre-existing hidden files in target must survive rollback, while copied dirs are removed.
        assert_eq!(fs::read(target.join(".existing")).unwrap(), b"user-hidden");
        assert_eq!(fs::read(target.join(".DS_Store")).unwrap(), b"finder-meta");
        assert!(!target.join("data").exists());
        assert!(!target.join("images").exists());
        // Origin must remain untouched.
        assert!(origin.join("data").join(DB_NAME).exists());
        assert!(origin.join("images/peer/a.png").exists());
    }

    #[test]
    fn migrate_storage_rewrites_managed_base_paths_and_keeps_external_paths() {
        use std::sync::Arc;

        use crosspaste_core::paste::{
            PasteCollection, PasteData, PasteItem, PasteType, create, paste_state,
        };
        use crosspaste_storage::paste::SqlPasteDao;
        use crosspaste_storage::paste::files::get_file_paths;
        use indexmap::IndexMap;

        let dir = tempfile::tempdir().unwrap();
        let user_dir = dir.path().join("user");
        let origin = dir.path().join("origin");
        let target = dir.path().join("target");
        let external = dir.path().join("external");
        fs::create_dir_all(&user_dir).unwrap();
        fs::create_dir_all(origin.join("data")).unwrap();
        fs::create_dir_all(&target).unwrap();
        fs::create_dir_all(&external).unwrap();

        let managed_file_dir = origin.join("files/local/2026-01-01/1");
        fs::create_dir_all(&managed_file_dir).unwrap();
        fs::write(managed_file_dir.join("doc.pdf"), b"pdf-body").unwrap();
        fs::write(external.join("outside.txt"), b"ext-body").unwrap();

        let (managed_ref_id, external_ref_id) = {
            let db = Arc::new(
                crosspaste_storage::Database::open(&origin.join("data").join(DB_NAME)).unwrap(),
            );
            let provider = Arc::new(UserDataPathProvider::new(origin.clone()));
            let dao = SqlPasteDao::new(
                crate::app_info_factory::create_app_info("local".into()),
                db,
                provider,
            );

            let managed_ref_item = PasteItem::Files(create::files(
                Vec::new(),
                Some(managed_file_dir.to_string_lossy().into_owned()),
                vec!["doc.pdf".into()],
                IndexMap::new(),
                None,
            ));
            let managed_ref = PasteData {
                app_instance_id: "local".into(),
                paste_type: PasteType::FILE.code,
                paste_appear_item: Some(managed_ref_item.clone()),
                paste_collection: PasteCollection {
                    paste_items: vec![managed_ref_item],
                },
                size: 8,
                hash: "h-managed-ref".into(),
                create_time: 1000,
                paste_state: paste_state::LOADED,
                ..PasteData::default()
            };
            let id1 = dao
                .create_paste_data(&managed_ref, Some(paste_state::LOADED))
                .unwrap();

            let external_ref_item = PasteItem::Files(create::files(
                Vec::new(),
                Some(external.to_string_lossy().into_owned()),
                vec!["outside.txt".into()],
                IndexMap::new(),
                None,
            ));
            let external_ref = PasteData {
                app_instance_id: "local".into(),
                paste_type: PasteType::FILE.code,
                paste_appear_item: Some(external_ref_item),
                size: 8,
                hash: "h-external-ref".into(),
                create_time: 2000,
                paste_state: paste_state::LOADED,
                ..PasteData::default()
            };
            let id2 = dao
                .create_paste_data(&external_ref, Some(paste_state::LOADED))
                .unwrap();
            (id1, id2)
        };

        let config_manager = ConfigManager::for_user_dir(&user_dir, AppConfig::default());
        migrate_storage(&origin, &target, &config_manager).unwrap();

        let target_db = Arc::new(
            crosspaste_storage::Database::open(&target.join("data").join(DB_NAME)).unwrap(),
        );
        let target_provider = Arc::new(UserDataPathProvider::new(target.clone()));
        let target_dao = SqlPasteDao::new(
            crate::app_info_factory::create_app_info("local".into()),
            target_db,
            target_provider.clone(),
        );

        let migrated_managed = target_dao
            .get_no_delete_paste_data(managed_ref_id)
            .unwrap()
            .unwrap();
        let resolved_managed = get_file_paths(
            migrated_managed.paste_appear_item.as_ref().unwrap(),
            &target_provider,
        );
        assert_eq!(
            resolved_managed,
            vec![target.join("files/local/2026-01-01/1/doc.pdf")]
        );
        assert!(resolved_managed[0].exists());

        let migrated_external = target_dao
            .get_no_delete_paste_data(external_ref_id)
            .unwrap()
            .unwrap();
        let resolved_external = get_file_paths(
            migrated_external.paste_appear_item.as_ref().unwrap(),
            &target_provider,
        );
        assert_eq!(resolved_external, vec![external.join("outside.txt")]);
    }

    #[test]
    fn migrate_storage_rewrites_collection_refs_preserves_unknown_items_and_skips_unmigrated_dirs()
    {
        use std::sync::Arc;

        use crosspaste_core::paste::{
            PasteCollection, PasteData, PasteItem, PasteType, create, paste_state,
        };
        use crosspaste_storage::paste::SqlPasteDao;
        use crosspaste_storage::paste::files::get_file_paths;
        use indexmap::IndexMap;

        let dir = tempfile::tempdir().unwrap();
        let user_dir = dir.path().join("user");
        let origin = dir.path().join("origin");
        let target = dir.path().join("target");
        fs::create_dir_all(&user_dir).unwrap();
        fs::create_dir_all(origin.join("data")).unwrap();
        fs::create_dir_all(&target).unwrap();

        let managed_files_dir = origin.join("files/local/2026-01-01/1");
        let managed_images_dir = origin.join("images/local/2026-01-01/2");
        let personal_dir = origin.join("personal");
        fs::create_dir_all(&managed_files_dir).unwrap();
        fs::create_dir_all(&managed_images_dir).unwrap();
        fs::create_dir_all(&personal_dir).unwrap();
        fs::write(managed_files_dir.join("doc.pdf"), b"pdf").unwrap();
        fs::write(managed_images_dir.join("pic.png"), b"png").unwrap();
        fs::write(personal_dir.join("notes.txt"), b"personal").unwrap();

        let (collection_only_id, mixed_collection_id, personal_id) = {
            let db = Arc::new(
                crosspaste_storage::Database::open(&origin.join("data").join(DB_NAME)).unwrap(),
            );
            let provider = Arc::new(UserDataPathProvider::new(origin.clone()));
            let dao = SqlPasteDao::new(
                crate::app_info_factory::create_app_info("local".into()),
                db.clone(),
                provider,
            );

            // Row A: HTML appear item (no `basePath`), managed image reference ONLY in collection.
            let row_a = PasteData {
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
                        Some(managed_images_dir.to_string_lossy().into_owned()),
                        vec!["pic.png".into()],
                        IndexMap::new(),
                        None,
                    ))],
                },
                size: 3,
                hash: "h-col-only".into(),
                create_time: 1000,
                paste_state: paste_state::LOADED,
                ..PasteData::default()
            };
            let id_a = dao
                .create_paste_data(&row_a, Some(paste_state::LOADED))
                .unwrap();

            // Row B: Managed file in appear item + collection containing BOTH a readable Text item
            // and an undecodable future item JSON string.
            let row_b = PasteData {
                app_instance_id: "local".into(),
                paste_type: PasteType::FILE.code,
                paste_appear_item: Some(PasteItem::Files(create::files(
                    Vec::new(),
                    Some(managed_files_dir.to_string_lossy().into_owned()),
                    vec!["doc.pdf".into()],
                    IndexMap::new(),
                    None,
                ))),
                size: 3,
                hash: "h-mixed-col".into(),
                create_time: 2000,
                paste_state: paste_state::LOADED,
                ..PasteData::default()
            };
            let id_b = dao
                .create_paste_data(&row_b, Some(paste_state::LOADED))
                .unwrap();
            let text_item_json =
                PasteItem::Text(create::text(Vec::new(), "readable-text".into(), None))
                    .to_stored_json();
            let unknown_item_json = r#"{"type":"FutureUnknownType","payload":"keep-me"}"#;
            let raw_collection = serde_json::json!([text_item_json, unknown_item_json]).to_string();
            db.connection()
                .execute(
                    "UPDATE PasteDataEntity SET pasteCollection = ?1 WHERE id = ?2",
                    (&raw_collection, id_b),
                )
                .unwrap();

            // Row C: Personal directory directly under `origin` (NOT in `MIGRATION_FILE_TYPES`).
            let row_c = PasteData {
                app_instance_id: "local".into(),
                paste_type: PasteType::FILE.code,
                paste_appear_item: Some(PasteItem::Files(create::files(
                    Vec::new(),
                    Some(personal_dir.to_string_lossy().into_owned()),
                    vec!["notes.txt".into()],
                    IndexMap::new(),
                    None,
                ))),
                size: 8,
                hash: "h-personal".into(),
                create_time: 3000,
                paste_state: paste_state::LOADED,
                ..PasteData::default()
            };
            let id_c = dao
                .create_paste_data(&row_c, Some(paste_state::LOADED))
                .unwrap();

            (id_a, id_b, id_c)
        };

        let config_manager = ConfigManager::for_user_dir(&user_dir, AppConfig::default());
        migrate_storage(&origin, &target, &config_manager).unwrap();

        let target_db = Arc::new(
            crosspaste_storage::Database::open(&target.join("data").join(DB_NAME)).unwrap(),
        );
        let target_provider = Arc::new(UserDataPathProvider::new(target.clone()));
        let target_dao = SqlPasteDao::new(
            crate::app_info_factory::create_app_info("local".into()),
            target_db.clone(),
            target_provider.clone(),
        );

        // Row A: collection-only managed image reference was rewritten and exists in target.
        let migrated_a = target_dao
            .get_no_delete_paste_data(collection_only_id)
            .unwrap()
            .unwrap();
        let resolved_a = get_file_paths(
            &migrated_a.paste_collection.paste_items[0],
            &target_provider,
        );
        assert_eq!(
            resolved_a,
            vec![target.join("images/local/2026-01-01/2/pic.png")]
        );
        assert!(resolved_a[0].exists());

        // Row B: appear item was rewritten AND readable + unknown collection entries survived.
        let migrated_b = target_dao
            .get_no_delete_paste_data(mixed_collection_id)
            .unwrap()
            .unwrap();
        let resolved_b = get_file_paths(
            migrated_b.paste_appear_item.as_ref().unwrap(),
            &target_provider,
        );
        assert_eq!(
            resolved_b,
            vec![target.join("files/local/2026-01-01/1/doc.pdf")]
        );
        assert_eq!(migrated_b.paste_collection.paste_items.len(), 1);
        let raw_b_col: String = target_db
            .connection()
            .query_row(
                "SELECT pasteCollection FROM PasteDataEntity WHERE id = ?1",
                [mixed_collection_id],
                |row| row.get(0),
            )
            .unwrap();
        assert!(
            raw_b_col.contains("FutureUnknownType"),
            "undecodable collection item must remain verbatim"
        );

        // Row C: unmigrated personal folder stayed in `origin/personal` and was NOT rewritten.
        assert!(personal_dir.join("notes.txt").exists());
        let migrated_c = target_dao
            .get_no_delete_paste_data(personal_id)
            .unwrap()
            .unwrap();
        let resolved_c = get_file_paths(
            migrated_c.paste_appear_item.as_ref().unwrap(),
            &target_provider,
        );
        assert_eq!(resolved_c, vec![personal_dir.join("notes.txt")]);
    }

    #[test]
    fn migrate_storage_syncs_config_backup_before_deleting_origin_and_preserves_both_on_bak_error()
    {
        use crate::config::{CONFIG_FILE_NAME, ConfigStore, JsonConfigStore};

        // Case 1: Successful migration syncs `.bak` to target before deleting origin, so
        // corrupting `config.json` immediately after migration still recovers `target`.
        let dir = tempfile::tempdir().unwrap();
        let user_dir = dir.path().join("user");
        let origin = dir.path().join("origin");
        let target = dir.path().join("target");
        fs::create_dir_all(&user_dir).unwrap();
        fs::create_dir_all(origin.join("data")).unwrap();
        fs::create_dir_all(&target).unwrap();
        fs::write(origin.join("data").join(DB_NAME), b"sqlite-bytes").unwrap();

        let store = JsonConfigStore::for_user_dir(&user_dir);
        store.save(&AppConfig::default()).unwrap();
        let config_manager = ConfigManager::for_user_dir(&user_dir, AppConfig::default());
        migrate_storage(&origin, &target, &config_manager).unwrap();
        assert!(!origin.join("data").exists());
        assert!(target.join("data").join(DB_NAME).exists());

        fs::write(user_dir.join(CONFIG_FILE_NAME), b"{ corrupted").unwrap();
        let recovered = store.load().unwrap();
        assert!(!recovered.storage.use_default_path);
        assert_eq!(
            recovered.storage.custom_path,
            target.to_string_lossy().as_ref()
        );

        // Case 2: If writing `.bak` fails before primary is modified, migration rolls back staged
        // target data cleanly and subsequent reload still selects the untouched origin storage.
        let dir2 = tempfile::tempdir().unwrap();
        let user_dir2 = dir2.path().join("user");
        let origin2 = dir2.path().join("origin");
        let target2 = dir2.path().join("target");
        fs::create_dir_all(&user_dir2).unwrap();
        fs::create_dir_all(origin2.join("data")).unwrap();
        fs::create_dir_all(&target2).unwrap();
        fs::write(origin2.join("data").join(DB_NAME), b"sqlite-bytes-2").unwrap();

        let store2 = JsonConfigStore::for_user_dir(&user_dir2);
        store2.save(&AppConfig::default()).unwrap();
        // Make `config.json.bak` a directory so the pre-commit `.bak` write fails portably.
        fs::create_dir(user_dir2.join("config.json.bak")).unwrap();

        let config_manager2 = ConfigManager::for_user_dir(&user_dir2, AppConfig::default());
        assert!(migrate_storage(&origin2, &target2, &config_manager2).is_err());
        assert!(origin2.join("data").join(DB_NAME).exists());
        assert!(
            !target2.join("data").exists(),
            "cleanly rolled-back migration must remove staged target copy"
        );
        // Simulate restart: persisted config and in-memory snapshot still select origin.
        let reloaded2 = store2.load().unwrap();
        assert!(reloaded2.storage.use_default_path);
        assert!(reloaded2.storage.custom_path.is_empty());
        assert!(config_manager2.current().storage.use_default_path);
        assert!(config_manager2.current().storage.custom_path.is_empty());

        // Case 3: If rollback itself cannot be confirmed (`PartialCommit`), preserve both origin
        // and target copies intact and surface an explicit recovery error.
        struct PartialCommitStore(JsonConfigStore);
        impl ConfigStore for PartialCommitStore {
            fn load(&self) -> io::Result<AppConfig> {
                self.0.load()
            }
            fn update(
                &self,
                mutator: &mut (dyn FnMut(&mut AppConfig) -> io::Result<()> + Send),
            ) -> io::Result<AppConfig> {
                self.0.update(mutator)
            }
            fn update_if(
                &self,
                missing_baseline: Option<&AppConfig>,
                mutator: &mut (dyn FnMut(&mut AppConfig) -> io::Result<bool> + Send),
            ) -> io::Result<(bool, AppConfig)> {
                self.0.update_if(missing_baseline, mutator)
            }
            fn update_with_synced_backup(
                &self,
                _missing_baseline: Option<&AppConfig>,
                _mutator: &mut (dyn FnMut(&mut AppConfig) -> io::Result<()> + Send),
            ) -> Result<AppConfig, SyncedBackupUpdateError> {
                Err(SyncedBackupUpdateError::PartialCommit {
                    write_error: io::Error::other("simulated primary write failure"),
                    rollback_error: Some(io::Error::other("simulated bak rollback failure")),
                })
            }
        }

        let dir3 = tempfile::tempdir().unwrap();
        let user_dir3 = dir3.path().join("user");
        let origin3 = dir3.path().join("origin");
        let target3 = dir3.path().join("target");
        fs::create_dir_all(&user_dir3).unwrap();
        fs::create_dir_all(origin3.join("data")).unwrap();
        fs::create_dir_all(&target3).unwrap();
        fs::write(origin3.join("data").join(DB_NAME), b"sqlite-bytes-3").unwrap();

        let inner_store3 = JsonConfigStore::for_user_dir(&user_dir3);
        inner_store3.save(&AppConfig::default()).unwrap();
        let config_manager3 = ConfigManager::new(
            std::sync::Arc::new(PartialCommitStore(inner_store3)),
            AppConfig::default(),
        );
        let err3 = migrate_storage(&origin3, &target3, &config_manager3).unwrap_err();
        assert!(err3.contains("preserved for recovery"));
        assert!(origin3.join("data").join(DB_NAME).exists());
        assert!(target3.join("data").join(DB_NAME).exists());
    }
}
