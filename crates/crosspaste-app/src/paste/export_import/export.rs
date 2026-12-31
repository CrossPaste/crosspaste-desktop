//! Clipboard history export into Kotlin-compatible `.data` ZIP archives.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use crosspaste_core::codec;
use crosspaste_core::paste::{FileInfoTree, PasteData, PasteItem};
use crosspaste_core::text::cmp_utf16;
use crosspaste_core::time::now_epoch_millis;
use crosspaste_storage::paste::SqlPasteDao;
use crosspaste_storage::paste::files::{
    get_file_paths, is_valid_transfer_component, resolve_non_conflict_component,
    sanitize_local_component,
};
use crosspaste_storage::path::{AppFileType, UserDataPathProvider};
use indexmap::IndexMap;
use tracing::{error, warn};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use super::archive::{ArchiveLimits, ExportQuota, add_file_to_zip_bounded};
use super::{PasteExportOutcome, PasteExportRequest};

const EXPORT_BATCH_SIZE: i64 = 100;

/// Exports matching clipboard history records to `crosspaste-export-<epochMs>.data` in
/// `request.export_dir`.
pub fn export_pastes<F>(
    paste_dao: &SqlPasteDao,
    request: &PasteExportRequest,
    mut on_progress: F,
) -> PasteExportOutcome
where
    F: FnMut(f32),
{
    export_pastes_with_limits(
        paste_dao,
        request,
        ArchiveLimits::default(),
        &mut on_progress,
    )
}

pub(super) fn export_pastes_with_limits<F>(
    paste_dao: &SqlPasteDao,
    request: &PasteExportRequest,
    limits: ArchiveLimits,
    on_progress: &mut F,
) -> PasteExportOutcome
where
    F: FnMut(f32),
{
    let provider = paste_dao.user_data_path_provider();
    let epoch_ms = now_epoch_millis();
    let temp_base = provider
        .resolve(AppFileType::Temp)
        .join(format!("export-{epoch_ms}"));
    let export_file_name = format!("crosspaste-export-{epoch_ms}.data");
    let export_file_path = request.export_dir.join(&export_file_name);

    let outcome = run_export(
        paste_dao,
        provider,
        request,
        &temp_base,
        &export_file_path,
        &export_file_name,
        limits,
        on_progress,
    );

    let _ = fs::remove_dir_all(&temp_base);
    outcome
}

#[allow(clippy::too_many_arguments)]
fn run_export<F>(
    paste_dao: &SqlPasteDao,
    provider: &UserDataPathProvider,
    request: &PasteExportRequest,
    temp_base: &Path,
    export_file_path: &Path,
    export_file_name: &str,
    limits: ArchiveLimits,
    on_progress: &mut F,
) -> PasteExportOutcome
where
    F: FnMut(f32),
{
    if let Err(err) = fs::create_dir_all(temp_base) {
        error!(%err, "Failed to create export staging directory");
        return PasteExportOutcome::Failed {
            message: err.to_string(),
        };
    }

    let output_file = match File::create(export_file_path) {
        Ok(file) => file,
        Err(err) => {
            error!(path = %export_file_path.display(), %err, "Failed to create export output file");
            return PasteExportOutcome::Failed {
                message: err.to_string(),
            };
        }
    };

    let paste_data_file = temp_base.join("paste.data");
    let mut next_index: u64 = 1;
    let mut export_error = false;
    let mut quota = ExportQuota::new(limits);

    let zip_result: io::Result<()> = (|| {
        let mut zip = ZipWriter::new(BufWriter::new(output_file));
        {
            let mut paste_data_sink = BufWriter::new(File::create(&paste_data_file)?);
            let total_expected = paste_dao
                .get_export_count(&request.types, request.only_tagged)
                .unwrap_or(0)
                .max(0) as u64;

            let mut after_id = -1i64;
            loop {
                let batch = match paste_dao.get_export_paste_batch(
                    after_id,
                    EXPORT_BATCH_SIZE,
                    &request.types,
                    request.only_tagged,
                ) {
                    Ok(batch) => batch,
                    Err(err) => {
                        export_error = true;
                        error!(%err, "Failed to read paste batch for export");
                        break;
                    }
                };
                if batch.is_empty() {
                    break;
                }
                if let Some(last) = batch.last() {
                    after_id = last.id;
                }
                for paste_data in &batch {
                    let written = export_single_paste(
                        &mut zip,
                        provider,
                        request,
                        next_index,
                        paste_data,
                        &mut paste_data_sink,
                        &mut quota,
                    )?;
                    next_index += written;
                    let exported_count = next_index - 1;
                    let progress = if total_expected > 0 && exported_count < total_expected {
                        (exported_count as f32 / total_expected as f32).clamp(0.0, 0.99)
                    } else {
                        0.99
                    };
                    on_progress(progress);
                }
            }
            paste_data_sink.flush()?;
        }

        let exported_count = next_index - 1;
        if exported_count > 0 {
            let remaining_for_paste_data = quota
                .limits
                .max_total_bytes
                .saturating_sub(quota.written_zip_bytes);
            let paste_data_written = add_file_to_zip_bounded(
                &mut zip,
                "paste.data",
                &paste_data_file,
                quota.limits.max_entry_bytes,
                remaining_for_paste_data,
            )?;
            quota.record_zip_bytes(paste_data_written);

            let count_name = format!("{exported_count}.count");
            let count_file = temp_base.join(&count_name);
            File::create(&count_file)?;
            let remaining_for_count = quota
                .limits
                .max_total_bytes
                .saturating_sub(quota.written_zip_bytes);
            let count_written = add_file_to_zip_bounded(
                &mut zip,
                &count_name,
                &count_file,
                quota.limits.max_entry_bytes,
                remaining_for_count,
            )?;
            quota.record_zip_bytes(count_written);
        }
        let mut inner = zip.finish()?;
        inner.flush()?;
        Ok(())
    })();

    let exported_count = next_index - 1;
    if zip_result.is_err() || exported_count == 0 {
        let _ = fs::remove_file(export_file_path);
    }

    if let Err(err) = zip_result {
        error!(%err, "Failed to write export archive");
        return PasteExportOutcome::Failed {
            message: err.to_string(),
        };
    }

    on_progress(1.0);
    if export_error && exported_count == 0 {
        PasteExportOutcome::Failed {
            message: "failed to read clipboard history".into(),
        }
    } else if exported_count > 0 {
        if export_error {
            PasteExportOutcome::Partial {
                file_name: export_file_name.to_owned(),
                exported_count,
            }
        } else {
            PasteExportOutcome::Success {
                file_name: export_file_name.to_owned(),
                exported_count,
            }
        }
    } else {
        PasteExportOutcome::Empty
    }
}

enum PlannedZipEntry {
    Dir(String),
    File {
        entry_name: String,
        path: PathBuf,
        size: u64,
    },
}

/// Streams one paste's files and appends its Base64 JSON line to `paste.data`.
/// Returns `Ok(1)` if exported, `Ok(0)` if skipped (oversized/missing/duplicate/stale invalid
/// names), or `Err` if writing to the ZIP stream fails or exceeds shared archive limits.
///
/// Any existing file or nested directory component that is not a valid transfer component (for
/// example, Unix filenames containing literal `\` or ASCII control characters) is sanitized and
/// deduplicated in the exported ZIP entries and exported `PasteData` copy so the resulting `.data`
/// archive always re-imports cleanly across platforms without modifying the local database row.
/// If a stale non-portable `file_info_tree_map` entry no longer exists on disk, the paste is
/// skipped before writing anything to the archive.
fn export_single_paste<W: Write + io::Seek>(
    zip: &mut ZipWriter<W>,
    provider: &UserDataPathProvider,
    request: &PasteExportRequest,
    index: u64,
    paste_data: &PasteData,
    paste_data_sink: &mut impl Write,
    quota: &mut ExportQuota,
) -> io::Result<u64> {
    let mut item_paths: Vec<Vec<PathBuf>> = Vec::new();
    let mut seen_names = HashSet::new();
    for item in paste_data.appear_items() {
        let (PasteItem::Files(files) | PasteItem::Images(files)) = item else {
            continue;
        };
        if let Some(limit) = request.max_file_size_bytes
            && files.size > limit
        {
            return Ok(0);
        }
        let paths = get_file_paths(item, provider);
        if paths.len() != files.relative_path_list.len() {
            warn!(id = paste_data.id, "Export skips paste with missing files");
            return Ok(0);
        }
        for path in &paths {
            let meta = match fs::symlink_metadata(path) {
                Ok(meta) => meta,
                Err(err) => {
                    warn!(
                        id = paste_data.id,
                        path = %path.display(),
                        %err,
                        "Export skips paste with missing or unreadable file"
                    );
                    return Ok(0);
                }
            };
            if meta.file_type().is_symlink() {
                warn!(
                    id = paste_data.id,
                    path = %path.display(),
                    "Export skips paste with symlink path"
                );
                return Ok(0);
            }
            if !meta.is_file() && !meta.is_dir() {
                warn!(
                    id = paste_data.id,
                    path = %path.display(),
                    "Export skips paste with non-regular file"
                );
                return Ok(0);
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                warn!(
                    id = paste_data.id,
                    "Export skips paste with non-UTF-8 file name"
                );
                return Ok(0);
            };
            if !seen_names.insert(name.to_owned()) {
                warn!(
                    id = paste_data.id,
                    "Export skips paste with duplicate file names"
                );
                return Ok(0);
            }
        }
        item_paths.push(paths);
    }

    if item_paths.is_empty() {
        let stored_json = paste_data.to_stored_json();
        let encoded = STANDARD.encode(stored_json.as_bytes());
        let line_bytes = quota.check_paste_data_line(encoded.len())?;
        paste_data_sink.write_all(encoded.as_bytes())?;
        paste_data_sink.write_all(b"\n")?;
        quota.record_paste_data_line(line_bytes);
        return Ok(1);
    }

    // Reserve already-valid top-level names first so sanitizing an unsafe sibling (e.g.
    // `client\invoice.pdf` -> `client_invoice.pdf`) never renames an untouched valid file.
    let mut top_taken: HashSet<String> = seen_names
        .iter()
        .filter(|name| is_valid_transfer_component(name))
        .cloned()
        .collect();
    let mut top_export_names: HashMap<String, String> = HashMap::with_capacity(seen_names.len());
    let mut segment_map: HashMap<(Vec<String>, String), String> = HashMap::new();

    for path in item_paths.iter().flatten() {
        let orig_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        let export_name = if is_valid_transfer_component(orig_name) {
            orig_name.to_owned()
        } else {
            let sanitized = sanitize_local_component(orig_name);
            let resolved = resolve_non_conflict_component(&sanitized, &mut top_taken, false);
            segment_map.insert((Vec::new(), orig_name.to_owned()), resolved.clone());
            resolved
        };
        top_export_names.insert(orig_name.to_owned(), export_name);
    }

    let mut planned_entries = Vec::new();
    let mut skipped_tree_entries: HashSet<(Vec<String>, String)> = HashSet::new();
    for file_path in item_paths.iter().flatten() {
        let orig_top = file_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        let export_top = &top_export_names[orig_top];
        let entry_prefix = format!("{}/{index}/{export_top}", paste_data.app_instance_id);
        if let Err(err) = plan_zip_entries(
            &entry_prefix,
            file_path,
            &[orig_top.to_owned()],
            &mut segment_map,
            &mut skipped_tree_entries,
            &mut planned_entries,
        ) {
            warn!(
                id = paste_data.id,
                path = %file_path.display(),
                %err,
                "Export skips paste due to unreadable or symlink source path"
            );
            return Ok(0);
        }
    }

    let needs_tree_prune = tree_has_skipped_entry(paste_data, &skipped_tree_entries);
    let stored_json = if segment_map.is_empty()
        && !needs_tree_prune
        && !has_invalid_export_tree_component(paste_data)
    {
        paste_data.to_stored_json()
    } else {
        let mut exported_paste = paste_data.clone();
        let mut paths_iter = item_paths.iter();
        let mut pruned_any_tree_entry = false;
        let mut appear_pruned = false;
        let mut total_removed_size = 0i64;
        let has_appear_item = exported_paste.paste_appear_item.is_some();
        for (item_idx, item) in exported_paste
            .paste_appear_item
            .iter_mut()
            .chain(&mut exported_paste.paste_collection.paste_items)
            .enumerate()
        {
            let (PasteItem::Files(files) | PasteItem::Images(files)) = item else {
                continue;
            };
            let Some(paths) = paths_iter.next() else {
                break;
            };
            let is_reference = files.base_path.is_some();
            for (relative_path, disk_path) in files.relative_path_list.iter_mut().zip(paths) {
                let orig_top = disk_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or_default();
                let export_top = &top_export_names[orig_top];
                if export_top != orig_top {
                    *relative_path = if is_reference {
                        export_top.clone()
                    } else {
                        match relative_path.rfind(['/', '\\']) {
                            Some(sep) => format!("{}/{export_top}", &relative_path[..sep]),
                            None => export_top.clone(),
                        }
                    };
                }
            }
            let old_trees = std::mem::take(&mut files.file_info_tree_map);
            let Some((rewritten, removed_size, pruned_count)) =
                rewrite_export_tree_map(old_trees, &[], &segment_map, &skipped_tree_entries)
            else {
                warn!(
                    id = paste_data.id,
                    "Export skips paste with stale non-portable file tree entries"
                );
                return Ok(0);
            };
            files.file_info_tree_map = rewritten;
            if pruned_count > 0 {
                pruned_any_tree_entry = true;
                if has_appear_item && item_idx == 0 {
                    appear_pruned = true;
                }
                total_removed_size = total_removed_size.saturating_add(removed_size);
                files.size = files.size.saturating_sub(removed_size).max(0);
                files.count = files
                    .file_info_tree_map
                    .values()
                    .map(FileInfoTree::count)
                    .fold(0i64, i64::saturating_add);
                files.hash = compute_files_item_hash(&files.file_info_tree_map);
            }
        }
        if appear_pruned && let Some(appear) = &exported_paste.paste_appear_item {
            exported_paste.hash = appear.hash().to_owned();
        }
        if pruned_any_tree_entry {
            exported_paste.size = exported_paste
                .size
                .saturating_sub(total_removed_size)
                .max(0);
        }
        exported_paste.to_stored_json()
    };

    let encoded = STANDARD.encode(stored_json.as_bytes());
    let line_bytes = quota.check_paste_data_line(encoded.len())?;
    let planned_file_sizes: Vec<u64> = planned_entries
        .iter()
        .filter_map(|entry| match entry {
            PlannedZipEntry::File { size, .. } => Some(*size),
            PlannedZipEntry::Dir(_) => None,
        })
        .collect();
    quota.check_planned_resource_files(&planned_file_sizes, line_bytes)?;

    for entry in planned_entries {
        match entry {
            PlannedZipEntry::Dir(dir_entry) => {
                zip.add_directory(
                    dir_entry,
                    SimpleFileOptions::default().compression_method(CompressionMethod::Stored),
                )
                .map_err(io::Error::other)?;
            }
            PlannedZipEntry::File {
                entry_name, path, ..
            } => {
                let remaining_for_resource =
                    quota.remaining_total_bytes().saturating_sub(line_bytes);
                let written = add_file_to_zip_bounded(
                    zip,
                    &entry_name,
                    &path,
                    quota.limits.max_entry_bytes,
                    remaining_for_resource,
                )?;
                quota.record_zip_bytes(written);
            }
        }
    }

    paste_data_sink.write_all(encoded.as_bytes())?;
    paste_data_sink.write_all(b"\n")?;
    quota.record_paste_data_line(line_bytes);
    Ok(1)
}

fn has_invalid_export_tree_component(paste_data: &PasteData) -> bool {
    for item in paste_data.appear_items() {
        let (PasteItem::Files(files) | PasteItem::Images(files)) = item else {
            continue;
        };
        let mut stack: Vec<&FileInfoTree> = Vec::new();
        for (name, tree) in &files.file_info_tree_map {
            if !is_valid_transfer_component(name) {
                return true;
            }
            stack.push(tree);
        }
        while let Some(tree) = stack.pop() {
            if let FileInfoTree::Dir { tree: children, .. } = tree {
                for (name, child) in children {
                    if !is_valid_transfer_component(name) {
                        return true;
                    }
                    stack.push(child);
                }
            }
        }
    }
    false
}

fn tree_has_skipped_entry(
    paste_data: &PasteData,
    skipped_entries: &HashSet<(Vec<String>, String)>,
) -> bool {
    if skipped_entries.is_empty() {
        return false;
    }
    for item in paste_data.appear_items() {
        let (PasteItem::Files(files) | PasteItem::Images(files)) = item else {
            continue;
        };
        let mut stack: Vec<(Vec<String>, &FileInfoTree)> = Vec::new();
        for (name, tree) in &files.file_info_tree_map {
            if skipped_entries.contains(&(Vec::new(), name.clone())) {
                return true;
            }
            stack.push((vec![name.clone()], tree));
        }
        while let Some((parent, tree)) = stack.pop() {
            if let FileInfoTree::Dir { tree: children, .. } = tree {
                for (name, child) in children {
                    if skipped_entries.contains(&(parent.clone(), name.clone())) {
                        return true;
                    }
                    let mut next_parent = parent.clone();
                    next_parent.push(name.clone());
                    stack.push((next_parent, child));
                }
            }
        }
    }
    false
}

/// Recomputes a directory `FileInfoTree::Dir` hash using the same rule as
/// `FileInfoTreeBuilder::build`: hash of child hashes ordered by UTF-8 name bytes, or hash of
/// `dir_name` when empty.
fn compute_dir_tree_hash(dir_name: &str, children: &IndexMap<String, FileInfoTree>) -> String {
    if children.is_empty() {
        return codec::hash_str(dir_name);
    }
    let mut sorted: Vec<(&String, &FileInfoTree)> = children.iter().collect();
    sorted.sort_by(|(a, _), (b, _)| a.as_bytes().cmp(b.as_bytes()));
    let hashes: Vec<&str> = sorted.iter().map(|(_, tree)| tree.hash()).collect();
    codec::hash_strings(&hashes)
}

/// Recomputes a `FilesPasteItem` hash using the same rule as `create::files`: hash of top-level
/// tree hashes ordered by UTF-16 code units.
fn compute_files_item_hash(trees: &IndexMap<String, FileInfoTree>) -> String {
    let mut names: Vec<&String> = trees.keys().collect();
    names.sort_by(|a, b| cmp_utf16(a, b));
    let hashes: Vec<&str> = names.iter().map(|n| trees[*n].hash()).collect();
    codec::hash_strings(&hashes)
}

/// Rewrites `entries` using only mappings built from actual archived resources, pruning entries
/// that were intentionally skipped (such as symlinks inside referenced directories) and
/// recomputing hashes for any pruned directories. Returns `None` if an invalid (non-transferable)
/// tree key has no archived counterpart on disk, so stale referenced directories never fabricate
/// non-existent tree nodes.
fn rewrite_export_tree_map(
    entries: IndexMap<String, FileInfoTree>,
    parent_orig: &[String],
    segment_map: &HashMap<(Vec<String>, String), String>,
    skipped_entries: &HashSet<(Vec<String>, String)>,
) -> Option<(IndexMap<String, FileInfoTree>, i64, usize)> {
    let mut rewritten = IndexMap::with_capacity(entries.len());
    let mut total_removed_size = 0i64;
    let mut total_pruned = 0usize;
    for (orig_name, tree) in entries {
        if skipped_entries.contains(&(parent_orig.to_vec(), orig_name.clone())) {
            total_removed_size = total_removed_size.saturating_add(tree.size().max(0));
            total_pruned += 1;
            continue;
        }
        let export_name =
            if let Some(mapped) = segment_map.get(&(parent_orig.to_vec(), orig_name.clone())) {
                mapped.clone()
            } else if is_valid_transfer_component(&orig_name) {
                orig_name.clone()
            } else {
                return None;
            };
        let updated_tree = match tree {
            FileInfoTree::File { size, hash } => FileInfoTree::File { size, hash },
            FileInfoTree::Dir {
                tree: children,
                size,
                hash,
            } => {
                let mut child_parent = parent_orig.to_vec();
                child_parent.push(orig_name);
                let (rewritten_children, child_removed_size, child_pruned) =
                    rewrite_export_tree_map(children, &child_parent, segment_map, skipped_entries)?;
                total_removed_size = total_removed_size.saturating_add(child_removed_size);
                total_pruned += child_pruned;
                let updated_hash = if child_pruned > 0 {
                    compute_dir_tree_hash(&export_name, &rewritten_children)
                } else {
                    hash
                };
                FileInfoTree::Dir {
                    tree: rewritten_children,
                    size: size.saturating_sub(child_removed_size).max(0),
                    hash: updated_hash,
                }
            }
        };
        rewritten.insert(export_name, updated_tree);
    }
    Some((rewritten, total_removed_size, total_pruned))
}

fn plan_zip_entries(
    entry_name: &str,
    path: &Path,
    orig_parent: &[String],
    segment_map: &mut HashMap<(Vec<String>, String), String>,
    skipped_entries: &mut HashSet<(Vec<String>, String)>,
    planned: &mut Vec<PlannedZipEntry>,
) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() || (!meta.is_dir() && !meta.is_file()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "refusing to export symlink or non-regular path: {}",
                path.display()
            ),
        ));
    }
    if meta.is_dir() {
        plan_dir_entries(
            entry_name,
            path,
            orig_parent,
            segment_map,
            skipped_entries,
            planned,
        )
    } else {
        planned.push(PlannedZipEntry::File {
            entry_name: entry_name.to_owned(),
            path: path.to_path_buf(),
            size: meta.len(),
        });
        Ok(())
    }
}

fn plan_dir_entries(
    entry_prefix: &str,
    current: &Path,
    orig_parent: &[String],
    segment_map: &mut HashMap<(Vec<String>, String), String>,
    skipped_entries: &mut HashSet<(Vec<String>, String)>,
    planned: &mut Vec<PlannedZipEntry>,
) -> io::Result<()> {
    let trimmed_prefix = entry_prefix.trim_end_matches('/');
    planned.push(PlannedZipEntry::Dir(format!("{trimmed_prefix}/")));

    let mut children: Vec<(PathBuf, String, bool, u64)> = Vec::new();
    for entry in fs::read_dir(current)? {
        let entry = entry?;
        let child_path = entry.path();
        let orig_name = entry.file_name().to_string_lossy().into_owned();
        let meta = match fs::symlink_metadata(&child_path) {
            Ok(meta) => meta,
            Err(err) => {
                warn!(
                    path = %child_path.display(),
                    %err,
                    "Export skips unreadable directory entry"
                );
                skipped_entries.insert((orig_parent.to_vec(), orig_name));
                continue;
            }
        };
        if meta.file_type().is_symlink() {
            warn!(
                path = %child_path.display(),
                "Export skips symlink entry inside directory"
            );
            skipped_entries.insert((orig_parent.to_vec(), orig_name));
            continue;
        }
        if !meta.is_dir() && !meta.is_file() {
            warn!(
                path = %child_path.display(),
                "Export skips non-regular entry inside directory"
            );
            skipped_entries.insert((orig_parent.to_vec(), orig_name));
            continue;
        }
        children.push((child_path, orig_name, meta.is_dir(), meta.len()));
    }
    children.sort_by(|a, b| a.1.cmp(&b.1));

    let mut child_taken: HashSet<String> = children
        .iter()
        .filter(|(_, name, _, _)| is_valid_transfer_component(name))
        .map(|(_, name, _, _)| name.clone())
        .collect();

    for (child_path, orig_name, is_dir, size) in children {
        let export_name = if is_valid_transfer_component(&orig_name) {
            orig_name.clone()
        } else {
            let sanitized = sanitize_local_component(&orig_name);
            let resolved = resolve_non_conflict_component(&sanitized, &mut child_taken, false);
            segment_map.insert((orig_parent.to_vec(), orig_name.clone()), resolved.clone());
            resolved
        };
        let full_entry = format!("{trimmed_prefix}/{export_name}");
        if is_dir {
            let mut next_parent = orig_parent.to_vec();
            next_parent.push(orig_name);
            plan_dir_entries(
                &full_entry,
                &child_path,
                &next_parent,
                segment_map,
                skipped_entries,
                planned,
            )?;
        } else {
            planned.push(PlannedZipEntry::File {
                entry_name: full_entry,
                path: child_path,
                size,
            });
        }
    }
    Ok(())
}
