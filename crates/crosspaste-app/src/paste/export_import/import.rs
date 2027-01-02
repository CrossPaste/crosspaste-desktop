//! Clipboard history import from Kotlin-compatible `.data` ZIP archives.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufReader};
use std::path::{Path, PathBuf};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use crosspaste_core::paste::search_content::create_search_content;
use crosspaste_core::paste::{FileInfoTree, PasteData, PasteItem, paste_state, reader};
use crosspaste_core::time::now_epoch_millis;
use crosspaste_storage::paste::SqlPasteDao;
use crosspaste_storage::paste::files::{
    resolve_non_conflict_component_with, sanitize_local_component, validate_import_paths,
};
use crosspaste_storage::path::{
    AppFileType, UserDataPathProvider, create_paste_relative_path, is_inside,
};
use indexmap::IndexMap;
use tracing::error;
use zip::ZipArchive;

use super::PasteImportOutcome;
use super::archive::{
    ArchiveLimits, ImportQuota, IndexedZipEntry, extract_zip_entry_to_file, index_archive,
    read_bounded_line,
};

enum ImportSingleOutcome {
    Imported,
    Skipped,
    Abort(String),
}

enum PasteImportStepError {
    Skip(String),
    Abort(String),
}

/// Imports clipboard history records from a Kotlin-compatible `.data` archive into managed
/// storage and SQLite.
pub fn import_pastes<F>(
    paste_dao: &SqlPasteDao,
    archive_path: &Path,
    mut on_progress: F,
) -> PasteImportOutcome
where
    F: FnMut(f32),
{
    import_pastes_with_limits(
        paste_dao,
        archive_path,
        ArchiveLimits::default(),
        &mut on_progress,
    )
}

pub(super) fn import_pastes_with_limits<F>(
    paste_dao: &SqlPasteDao,
    archive_path: &Path,
    limits: ArchiveLimits,
    on_progress: &mut F,
) -> PasteImportOutcome
where
    F: FnMut(f32),
{
    let provider = paste_dao.user_data_path_provider();
    let epoch_ms = now_epoch_millis();
    let temp_base = provider
        .resolve(AppFileType::Temp)
        .join(format!("import-{epoch_ms}"));

    let outcome = run_import(
        paste_dao,
        provider,
        archive_path,
        &temp_base,
        limits,
        on_progress,
    );
    let _ = fs::remove_dir_all(&temp_base);
    outcome
}

fn run_import<F>(
    paste_dao: &SqlPasteDao,
    provider: &UserDataPathProvider,
    archive_path: &Path,
    temp_base: &Path,
    limits: ArchiveLimits,
    on_progress: &mut F,
) -> PasteImportOutcome
where
    F: FnMut(f32),
{
    if let Err(err) = fs::create_dir_all(temp_base) {
        error!(%err, "Failed to create import temp directory");
        return PasteImportOutcome::Failed {
            message: err.to_string(),
        };
    }

    let archive_file = match File::open(archive_path) {
        Ok(file) => file,
        Err(err) => {
            error!(path = %archive_path.display(), %err, "Failed to open import archive");
            return PasteImportOutcome::Failed {
                message: err.to_string(),
            };
        }
    };
    let mut archive = match ZipArchive::new(BufReader::new(archive_file)) {
        Ok(archive) => archive,
        Err(err) => {
            error!(path = %archive_path.display(), %err, "Failed to read import archive");
            return PasteImportOutcome::Failed {
                message: err.to_string(),
            };
        }
    };

    let archive_index = match index_archive(&mut archive) {
        Ok(index) => index,
        Err(err) => {
            error!(path = %archive_path.display(), %err, "Failed to index import archive");
            return PasteImportOutcome::Failed {
                message: err.to_string(),
            };
        }
    };

    let Some(paste_data_idx) = archive_index.paste_data_entry else {
        return PasteImportOutcome::Failed {
            message: "Failed to find paste.data file".into(),
        };
    };

    let mut quota = ImportQuota::new(limits);
    let paste_data_file = temp_base.join("paste.data");
    if let Err(err) = extract_zip_entry_to_file(
        &mut archive,
        paste_data_idx,
        &paste_data_file,
        false,
        &mut quota,
    ) {
        error!(path = %archive_path.display(), %err, "Failed to extract paste.data");
        return PasteImportOutcome::Failed {
            message: err.to_string(),
        };
    }

    let file = match File::open(&paste_data_file) {
        Ok(file) => file,
        Err(err) => {
            return PasteImportOutcome::Failed {
                message: err.to_string(),
            };
        }
    };

    let mut total_count = 0u64;
    let mut success_count = 0u64;
    let mut reader = BufReader::new(file);

    loop {
        let line = match read_bounded_line(&mut reader, limits.max_paste_data_line_bytes) {
            Ok(Some(line)) => line,
            Ok(None) => break,
            Err(err) => {
                error!(%err, "Failed reading paste.data line");
                return PasteImportOutcome::Failed {
                    message: err.to_string(),
                };
            }
        };
        if line.trim().is_empty() {
            continue;
        }
        total_count += 1;
        match decode_paste_line(&line) {
            Ok(paste_data) => {
                match import_single_paste(
                    &mut archive,
                    &archive_index.resources,
                    paste_dao,
                    provider,
                    total_count,
                    paste_data,
                    &mut quota,
                ) {
                    ImportSingleOutcome::Imported => {
                        success_count += 1;
                    }
                    ImportSingleOutcome::Skipped => {}
                    ImportSingleOutcome::Abort(message) => {
                        return PasteImportOutcome::Failed { message };
                    }
                }
            }
            Err(err) => {
                error!(index = total_count, %err, "Error parsing paste data during import");
            }
        }
        let progress = if archive_index.import_count > 0 {
            (total_count as f32 / archive_index.import_count as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };
        on_progress(progress);
    }

    on_progress(1.0);
    PasteImportOutcome::Completed {
        success_count,
        total_count,
    }
}

fn decode_paste_line(line: &str) -> Result<PasteData, String> {
    let bytes = STANDARD
        .decode(line.trim())
        .map_err(|e| format!("base64 decode error: {e}"))?;
    let json = String::from_utf8(bytes).map_err(|e| format!("utf8 decode error: {e}"))?;
    PasteData::from_stored_json(&json).ok_or_else(|| "invalid PasteData JSON".to_owned())
}

fn import_single_paste<R: io::Read + io::Seek>(
    archive: &mut ZipArchive<R>,
    resources: &HashMap<(String, u64), Vec<IndexedZipEntry>>,
    paste_dao: &SqlPasteDao,
    provider: &UserDataPathProvider,
    index: u64,
    mut paste_data: PasteData,
    quota: &mut ImportQuota,
) -> ImportSingleOutcome {
    if paste_data.paste_appear_item.is_none() {
        error!(index, "Rejected imported paste without pasteAppearItem");
        return ImportSingleOutcome::Skipped;
    }
    if let Err(err) = validate_import_paths(&paste_data) {
        error!(index, %err, "Rejected unsafe import record paths");
        return ImportSingleOutcome::Skipped;
    }
    crosspaste_core::paste::native_formats::sanitize_native_formats_in_paste(
        &mut paste_data,
        crosspaste_core::paste::native_formats::MAX_NATIVE_FORMATS_TOTAL_BYTES,
    );

    let has_files = paste_data
        .appear_items()
        .any(|item| matches!(item, PasteItem::Files(_) | PasteItem::Images(_)));
    let initial_row = if has_files {
        PasteData {
            paste_appear_item: None,
            paste_collection: crosspaste_core::paste::PasteCollection {
                paste_items: Vec::new(),
            },
            ..paste_data.clone()
        }
    } else {
        paste_data.clone()
    };

    let id = match paste_dao.create_paste_data(&initial_row, Some(paste_state::LOADING)) {
        Ok(id) => id,
        Err(err) => {
            error!(index, %err, "Failed to insert imported paste row");
            return ImportSingleOutcome::Skipped;
        }
    };

    let mut touched_paste_dirs: Vec<(PathBuf, PathBuf)> = Vec::new();

    let result: Result<(), PasteImportStepError> = (|| {
        paste_data.id = id;
        let coordinate = paste_data.paste_coordinate();
        let paste_entries = resources.get(&(paste_data.app_instance_id.clone(), index));
        let case_insensitive = cfg!(any(windows, target_os = "macos"));
        // Share deduplication across all file/image items of this paste keyed by actual target
        // directory, so multiple items landing in the same `<root>/<appInstanceId>/<date>/<id>`
        // never silently overwrite each other.
        let mut dir_taken: HashMap<PathBuf, HashSet<String>> = HashMap::new();

        for item in paste_data
            .paste_appear_item
            .iter_mut()
            .chain(&mut paste_data.paste_collection.paste_items)
        {
            let app_file_type = match item {
                PasteItem::Images(_) => AppFileType::Image,
                PasteItem::Files(_) => AppFileType::File,
                _ => continue,
            };
            let (PasteItem::Files(files) | PasteItem::Images(files)) = item else {
                unreachable!()
            };
            let managed_root = provider.resolve(app_file_type);
            let paste_dir_rel = create_paste_relative_path(&coordinate, "_");
            let paste_dir =
                managed_root.join(Path::new(&paste_dir_rel).parent().ok_or_else(|| {
                    PasteImportStepError::Skip("invalid paste coordinate directory".to_owned())
                })?);
            if is_inside(&paste_dir, &managed_root) && paste_dir != managed_root {
                touched_paste_dirs.push((paste_dir.clone(), managed_root.clone()));
            }

            let mut segment_map: HashMap<(Vec<String>, String), String> = HashMap::new();
            files.base_path = None;

            for relative_path in &mut files.relative_path_list {
                let orig_top = relative_path
                    .rsplit(['/', '\\'])
                    .next()
                    .unwrap_or_default()
                    .to_owned();
                let mut matching: Vec<&IndexedZipEntry> = paste_entries
                    .into_iter()
                    .flatten()
                    .filter(|entry| entry.rel_segments.first() == Some(&orig_top))
                    .collect();
                if matching.is_empty() {
                    return Err(PasteImportStepError::Skip(format!(
                        "missing import resource: {}/{index}/{orig_top}",
                        paste_data.app_instance_id
                    )));
                }
                matching.sort_by(|a, b| {
                    a.rel_segments
                        .len()
                        .cmp(&b.rel_segments.len())
                        .then_with(|| a.rel_segments.cmp(&b.rel_segments))
                });

                for entry in matching {
                    let mapped_segments = map_import_segments(
                        &paste_dir,
                        &entry.rel_segments,
                        &mut dir_taken,
                        &mut segment_map,
                        case_insensitive,
                    );
                    let target_path = mapped_segments
                        .iter()
                        .fold(paste_dir.clone(), |path, seg| path.join(seg));
                    if !is_inside(&target_path, &managed_root) {
                        return Err(PasteImportStepError::Skip(format!(
                            "import target escapes managed root: {}",
                            target_path.display()
                        )));
                    }
                    if entry.is_dir {
                        fs::create_dir_all(&target_path)
                            .map_err(|e| PasteImportStepError::Skip(e.to_string()))?;
                    } else {
                        extract_zip_entry_to_file(
                            archive,
                            entry.zip_index,
                            &target_path,
                            true,
                            quota,
                        )
                        .map_err(|err| {
                            if err.is_limit_exceeded() {
                                PasteImportStepError::Abort(err.to_string())
                            } else {
                                PasteImportStepError::Skip(err.to_string())
                            }
                        })?;
                    }
                }

                let local_top = segment_map
                    .get(&(Vec::new(), orig_top.clone()))
                    .cloned()
                    .unwrap_or(orig_top);
                *relative_path =
                    create_paste_relative_path(&coordinate, &local_top).replace('\\', "/");
            }

            let old_trees = std::mem::take(&mut files.file_info_tree_map);
            files.file_info_tree_map = rewrite_imported_tree_map(old_trees, &[], &segment_map);
        }

        let item_search = paste_data
            .paste_appear_item
            .as_ref()
            .and_then(reader::get_search_content);
        paste_data.paste_search_content = Some(create_search_content(
            paste_data.source.as_deref(),
            item_search.as_deref(),
        ));

        if has_files {
            paste_dao
                .update_file_path(&paste_data)
                .map_err(|e| PasteImportStepError::Skip(e.to_string()))?;
        }

        paste_dao
            .update_paste_state(id, paste_state::LOADED)
            .map_err(|e| PasteImportStepError::Skip(e.to_string()))?;
        Ok(())
    })();

    match result {
        Ok(()) => ImportSingleOutcome::Imported,
        Err(err) => {
            for (paste_dir, managed_root) in touched_paste_dirs {
                if is_inside(&paste_dir, &managed_root) && paste_dir != managed_root {
                    let _ = fs::remove_dir_all(&paste_dir);
                    // Best-effort prune empty `<date>` and `<appInstanceId>` ancestors if unused.
                    let mut ancestor = paste_dir.parent();
                    for _ in 0..2 {
                        let Some(dir) = ancestor else {
                            break;
                        };
                        if !is_inside(dir, &managed_root) || dir == managed_root {
                            break;
                        }
                        if fs::remove_dir(dir).is_err() {
                            break;
                        }
                        ancestor = dir.parent();
                    }
                }
            }
            // Queue a delete task so any DB state or residual files are reclaimed cleanly.
            let _ = paste_dao.mark_delete_paste_data(id);
            match err {
                PasteImportStepError::Skip(reason) => {
                    error!(index, id, %reason, "Error importing paste data; reclaiming row");
                    ImportSingleOutcome::Skipped
                }
                PasteImportStepError::Abort(reason) => {
                    error!(index, id, %reason, "Aborting import after exceeding safety limit");
                    ImportSingleOutcome::Abort(reason)
                }
            }
        }
    }
}

fn map_import_segments(
    paste_dir: &Path,
    orig_segments: &[String],
    dir_taken: &mut HashMap<PathBuf, HashSet<String>>,
    segment_map: &mut HashMap<(Vec<String>, String), String>,
    case_insensitive: bool,
) -> Vec<String> {
    let mut mapped = Vec::with_capacity(orig_segments.len());
    let mut orig_parent = Vec::new();
    let mut current_dir = paste_dir.to_path_buf();
    for seg in orig_segments {
        let key = (orig_parent.clone(), seg.clone());
        let local_seg = if let Some(existing) = segment_map.get(&key) {
            existing.clone()
        } else {
            let sanitized = sanitize_local_component(seg);
            let taken = dir_taken.entry(current_dir.clone()).or_default();
            // Probe the real target directory as well as `taken` so OS-level equivalences
            // (such as NFC vs NFD Unicode filenames on macOS APFS/HFS+) are deduplicated rather
            // than silently colliding on disk.
            let resolved = resolve_non_conflict_component_with(
                &sanitized,
                taken,
                case_insensitive,
                |candidate| fs::symlink_metadata(current_dir.join(candidate)).is_err(),
            );
            segment_map.insert(key, resolved.clone());
            resolved
        };
        current_dir.push(&local_seg);
        mapped.push(local_seg);
        orig_parent.push(seg.clone());
    }
    mapped
}

fn rewrite_imported_tree_map(
    entries: IndexMap<String, FileInfoTree>,
    parent_orig: &[String],
    segment_map: &HashMap<(Vec<String>, String), String>,
) -> IndexMap<String, FileInfoTree> {
    let mut rewritten = IndexMap::with_capacity(entries.len());
    for (orig_name, tree) in entries {
        let local_name = segment_map
            .get(&(parent_orig.to_vec(), orig_name.clone()))
            .cloned()
            .unwrap_or_else(|| orig_name.clone());
        let updated_tree = match tree {
            FileInfoTree::File { size, hash } => FileInfoTree::File { size, hash },
            FileInfoTree::Dir {
                tree: children,
                size,
                hash,
            } => {
                let mut child_parent = parent_orig.to_vec();
                child_parent.push(orig_name);
                FileInfoTree::Dir {
                    tree: rewrite_imported_tree_map(children, &child_parent, segment_map),
                    size,
                    hash,
                }
            }
        };
        rewritten.insert(local_name, updated_tree);
    }
    rewritten
}
