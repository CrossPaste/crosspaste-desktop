//! Kotlin-compatible clipboard history export and import (`.data` ZIP archives).
//!
//! Ports Kotlin `PasteExportService.kt`, `PasteImportService.kt`, and `CompressUtils.desktop.kt`.
//! Archive layout:
//! - `<appInstanceId>/<1-based-index>/<fileName>[/...]` — streamed file/directory resources
//! - `paste.data` — one Base64-encoded `PasteData::to_stored_json()` JSON line per exported item
//! - `<exportedCount>.count` — empty count marker file

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use crosspaste_core::codec;
use crosspaste_core::paste::file_transfer_limits::MAX_SINGLE_FILE_SIZE;
use crosspaste_core::paste::search_content::create_search_content;
use crosspaste_core::paste::{FileInfoTree, PasteData, PasteItem, paste_state, reader};
use crosspaste_core::text::cmp_utf16;
use crosspaste_core::time::now_epoch_millis;
use crosspaste_storage::paste::SqlPasteDao;
use crosspaste_storage::paste::files::{
    get_file_paths, is_valid_transfer_component, resolve_non_conflict_component,
    resolve_non_conflict_component_with, sanitize_local_component, validate_import_paths,
};
use crosspaste_storage::path::{
    AppFileType, UserDataPathProvider, create_paste_relative_path, is_inside,
};
use indexmap::IndexMap;
use tracing::{error, warn};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

const EXPORT_BATCH_SIZE: i64 = 100;

/// Maximum uncompressed bytes allowed for a single ZIP entry during export and import (8 GiB),
/// matching `file_transfer_limits::MAX_SINGLE_FILE_SIZE` while still allowing 4 GiB+ ZIP64 files.
const MAX_ARCHIVE_ENTRY_BYTES: u64 = MAX_SINGLE_FILE_SIZE;

/// Maximum cumulative uncompressed bytes allowed across a single archive during export and import
/// (32 GiB).
const MAX_ARCHIVE_TOTAL_BYTES: u64 = 32 * 1024 * 1024 * 1024;

/// Maximum byte length of a single line in `paste.data` (64 MiB, excluding trailing `\r\n`/`\n`).
const MAX_PASTE_DATA_LINE_BYTES: usize = 64 * 1024 * 1024;

/// Shared capacity limits enforced symmetrically by both export and import so archives produced by
/// this build never fail restoration due to tighter import bounds.
#[derive(Debug, Clone, Copy)]
struct ArchiveLimits {
    max_entry_bytes: u64,
    max_total_bytes: u64,
    max_paste_data_line_bytes: usize,
}

impl Default for ArchiveLimits {
    fn default() -> Self {
        Self {
            max_entry_bytes: MAX_ARCHIVE_ENTRY_BYTES,
            max_total_bytes: MAX_ARCHIVE_TOTAL_BYTES,
            max_paste_data_line_bytes: MAX_PASTE_DATA_LINE_BYTES,
        }
    }
}

struct ExportQuota {
    limits: ArchiveLimits,
    /// Uncompressed bytes already written to the ZIP stream.
    written_zip_bytes: u64,
    /// Bytes already staged into the temporary `paste.data` file (archived on finalize).
    staged_paste_data_bytes: u64,
}

impl ExportQuota {
    fn new(limits: ArchiveLimits) -> Self {
        Self {
            limits,
            written_zip_bytes: 0,
            staged_paste_data_bytes: 0,
        }
    }

    fn projected_total_bytes(&self) -> u64 {
        self.written_zip_bytes
            .saturating_add(self.staged_paste_data_bytes)
    }

    fn remaining_total_bytes(&self) -> u64 {
        self.limits
            .max_total_bytes
            .saturating_sub(self.projected_total_bytes())
    }

    fn check_paste_data_line(&self, encoded_line_len: usize) -> io::Result<u64> {
        if encoded_line_len > self.limits.max_paste_data_line_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "exported paste.data line exceeds maximum size of {} bytes",
                    self.limits.max_paste_data_line_bytes
                ),
            ));
        }
        let line_bytes = (encoded_line_len as u64).saturating_add(1);
        let next_paste_data_bytes = self
            .staged_paste_data_bytes
            .checked_add(line_bytes)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "exported paste.data exceeds maximum uncompressed size of {} bytes",
                        self.limits.max_entry_bytes
                    ),
                )
            })?;
        if next_paste_data_bytes > self.limits.max_entry_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "exported paste.data exceeds maximum uncompressed size of {} bytes",
                    self.limits.max_entry_bytes
                ),
            ));
        }
        let next_total = self
            .written_zip_bytes
            .checked_add(next_paste_data_bytes)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "export archive exceeds maximum total uncompressed size of {} bytes",
                        self.limits.max_total_bytes
                    ),
                )
            })?;
        if next_total > self.limits.max_total_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "export archive exceeds maximum total uncompressed size of {} bytes",
                    self.limits.max_total_bytes
                ),
            ));
        }
        Ok(line_bytes)
    }

    fn check_planned_resource_files(&self, file_sizes: &[u64], line_bytes: u64) -> io::Result<()> {
        let mut paste_resource_bytes = 0u64;
        for &file_len in file_sizes {
            if file_len > self.limits.max_entry_bytes {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "exported file exceeds maximum uncompressed size of {} bytes",
                        self.limits.max_entry_bytes
                    ),
                ));
            }
            paste_resource_bytes = paste_resource_bytes.checked_add(file_len).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "export archive exceeds maximum total uncompressed size of {} bytes",
                        self.limits.max_total_bytes
                    ),
                )
            })?;
        }
        let projected_paste_bytes =
            paste_resource_bytes
                .checked_add(line_bytes)
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!(
                            "export archive exceeds maximum total uncompressed size of {} bytes",
                            self.limits.max_total_bytes
                        ),
                    )
                })?;
        if projected_paste_bytes > self.remaining_total_bytes() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "export archive exceeds maximum total uncompressed size of {} bytes",
                    self.limits.max_total_bytes
                ),
            ));
        }
        Ok(())
    }

    fn record_paste_data_line(&mut self, line_bytes: u64) {
        self.staged_paste_data_bytes = self.staged_paste_data_bytes.saturating_add(line_bytes);
    }

    fn record_zip_bytes(&mut self, bytes: u64) {
        self.written_zip_bytes = self.written_zip_bytes.saturating_add(bytes);
    }
}

/// Parameters for exporting clipboard history into a Kotlin-compatible `.data` archive.
#[derive(Debug, Clone)]
pub struct PasteExportRequest {
    pub types: Vec<i32>,
    pub only_tagged: bool,
    pub max_file_size_bytes: Option<i64>,
    pub export_dir: PathBuf,
}

/// Terminal outcome of an export run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasteExportOutcome {
    Success {
        file_name: String,
        exported_count: u64,
    },
    Partial {
        file_name: String,
        exported_count: u64,
    },
    Empty,
    Failed {
        message: String,
    },
}

/// Terminal outcome of an import run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasteImportOutcome {
    Completed {
        success_count: u64,
        total_count: u64,
    },
    Failed {
        message: String,
    },
}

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

fn export_pastes_with_limits<F>(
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

/// Files at or above this uncompressed size (4 GiB minus a 16 MiB deflate-expansion margin) use
/// ZIP64 headers (`large_file(true)`) so entries near or exceeding the 4 GiB ZIP32 limit never
/// abort the entire export archive.
const ZIP64_LARGE_FILE_THRESHOLD: u64 = u32::MAX as u64 - 16 * 1024 * 1024;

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

#[cfg(test)]
fn add_file_to_zip<W: Write + io::Seek>(
    zip: &mut ZipWriter<W>,
    entry_name: &str,
    file_path: &Path,
) -> io::Result<()> {
    add_file_to_zip_bounded(
        zip,
        entry_name,
        file_path,
        MAX_ARCHIVE_ENTRY_BYTES,
        MAX_ARCHIVE_TOTAL_BYTES,
    )?;
    Ok(())
}

fn add_file_to_zip_bounded<W: Write + io::Seek>(
    zip: &mut ZipWriter<W>,
    entry_name: &str,
    file_path: &Path,
    max_entry_bytes: u64,
    remaining_total_bytes: u64,
) -> io::Result<u64> {
    let link_meta = fs::symlink_metadata(file_path)?;
    if link_meta.file_type().is_symlink() || !link_meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "refusing to archive symlink or non-regular file: {}",
                file_path.display()
            ),
        ));
    }
    let file = File::open(file_path)?;
    let file_meta = file.metadata()?;
    if !file_meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "refusing to archive non-regular file: {}",
                file_path.display()
            ),
        ));
    }
    let file_len = file_meta.len();
    if file_len > max_entry_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("exported file exceeds maximum uncompressed size of {max_entry_bytes} bytes"),
        ));
    }
    if file_len > remaining_total_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "export archive exceeds maximum total uncompressed size",
        ));
    }
    let effective_limit = max_entry_bytes.min(remaining_total_bytes);
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .large_file(file_len >= ZIP64_LARGE_FILE_THRESHOLD);
    zip.start_file(entry_name, options)
        .map_err(io::Error::other)?;
    let take_cap = effective_limit.saturating_add(1);
    let mut reader = BufReader::new(file).take(take_cap);
    let copied = io::copy(&mut reader, zip)?;
    if copied > effective_limit {
        if copied > max_entry_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "exported file exceeds maximum uncompressed size of {max_entry_bytes} bytes"
                ),
            ));
        }
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "export archive exceeds maximum total uncompressed size",
        ));
    }
    Ok(copied)
}

struct ImportQuota {
    max_entry_bytes: u64,
    max_total_bytes: u64,
    extracted_total_bytes: u64,
}

impl ImportQuota {
    fn new(limits: ArchiveLimits) -> Self {
        Self {
            max_entry_bytes: limits.max_entry_bytes,
            max_total_bytes: limits.max_total_bytes,
            extracted_total_bytes: 0,
        }
    }

    fn remaining_total_bytes(&self) -> u64 {
        self.max_total_bytes
            .saturating_sub(self.extracted_total_bytes)
    }
}

#[derive(Debug)]
enum ExtractError {
    EntryTooLarge { limit: u64 },
    TotalLimitExceeded { limit: u64 },
    Io(io::Error),
}

impl ExtractError {
    fn is_limit_exceeded(&self) -> bool {
        matches!(
            self,
            Self::EntryTooLarge { .. } | Self::TotalLimitExceeded { .. }
        )
    }
}

impl fmt::Display for ExtractError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EntryTooLarge { limit } => {
                write!(
                    f,
                    "ZIP entry exceeds maximum uncompressed size of {limit} bytes"
                )
            }
            Self::TotalLimitExceeded { limit } => {
                write!(
                    f,
                    "import archive exceeds maximum total uncompressed size of {limit} bytes"
                )
            }
            Self::Io(err) => err.fmt(f),
        }
    }
}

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

fn import_pastes_with_limits<F>(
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

struct IndexedZipEntry {
    zip_index: usize,
    is_dir: bool,
    rel_segments: Vec<String>,
}

struct ArchiveIndex {
    paste_data_entry: Option<usize>,
    import_count: u64,
    resources: HashMap<(String, u64), Vec<IndexedZipEntry>>,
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

/// Reads the next line from `reader` without allowing a single line to allocate unbounded memory.
/// Strips a trailing `\n` (and preceding `\r` for CRLF), matching `BufRead::lines`.
fn read_bounded_line<R: BufRead>(reader: &mut R, max_bytes: usize) -> io::Result<Option<String>> {
    let mut buf = Vec::new();
    // Allow up to `max_bytes` payload bytes plus `\r\n` (2 bytes) before stopping.
    let read_cap = (max_bytes as u64).saturating_add(2);
    let bytes_read = reader.by_ref().take(read_cap).read_until(b'\n', &mut buf)?;
    if bytes_read == 0 {
        return Ok(None);
    }

    if buf.last() == Some(&b'\n') {
        buf.pop();
        if buf.last() == Some(&b'\r') {
            buf.pop();
        }
        if buf.len() > max_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("paste.data line exceeds maximum size of {max_bytes} bytes"),
            ));
        }
    } else if buf.len() > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("paste.data line exceeds maximum size of {max_bytes} bytes"),
        ));
    }

    String::from_utf8(buf).map(Some).map_err(|err| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("paste.data line is not valid UTF-8: {err}"),
        )
    })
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

/// Parses a ZIP entry name into structurally safe path segments without rejecting POSIX-legal
/// filename characters (such as `:` or `?`) that `zip::ZipFile::enclosed_name` rejects on Windows.
/// Always rejects Zip-Slip traversal (`..`, `.`), absolute paths, root Windows drive prefixes,
/// empty segments, and NUL/control characters.
fn parse_zip_entry_segments(raw_name: &str) -> Option<Vec<String>> {
    if raw_name.is_empty()
        || raw_name.starts_with(['/', '\\'])
        || raw_name.chars().any(char::is_control)
    {
        return None;
    }
    let trimmed = raw_name.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return None;
    }
    let segments: Vec<String> = trimmed.split(['/', '\\']).map(str::to_owned).collect();
    if segments
        .iter()
        .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return None;
    }
    // Reject Windows drive prefixes at archive root (e.g. `C:\evil.txt`).
    let first_bytes = segments[0].as_bytes();
    if first_bytes.len() >= 2 && first_bytes[0].is_ascii_alphabetic() && first_bytes[1] == b':' {
        return None;
    }
    Some(segments)
}

fn index_archive<R: io::Read + io::Seek>(archive: &mut ZipArchive<R>) -> io::Result<ArchiveIndex> {
    let mut paste_data_entry = None;
    let mut import_count = 0u64;
    let mut resources: HashMap<(String, u64), Vec<IndexedZipEntry>> = HashMap::new();

    for i in 0..archive.len() {
        let entry = archive.by_index_raw(i).map_err(io::Error::other)?;
        let raw_name = entry.name().map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "Zip entry has invalid UTF-8 name: {}",
                    String::from_utf8_lossy(entry.name_raw())
                ),
            )
        })?;
        let Some(segments) = parse_zip_entry_segments(&raw_name) else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Zip entry outside target dir: {raw_name}"),
            ));
        };
        let is_dir = entry.is_dir() || raw_name.ends_with(['/', '\\']);
        if segments.len() == 1 && !is_dir {
            if segments[0] == "paste.data" {
                paste_data_entry = Some(i);
            } else if let Some(count) = segments[0]
                .strip_suffix(".count")
                .and_then(|s| s.parse::<u64>().ok())
            {
                import_count = count;
            }
        } else if segments.len() >= 3
            && let Ok(record_index) = segments[1].parse::<u64>()
        {
            resources
                .entry((segments[0].clone(), record_index))
                .or_default()
                .push(IndexedZipEntry {
                    zip_index: i,
                    is_dir,
                    rel_segments: segments[2..].to_vec(),
                });
        }
    }

    Ok(ArchiveIndex {
        paste_data_entry,
        import_count,
        resources,
    })
}

fn extract_zip_entry_to_file<R: io::Read + io::Seek>(
    archive: &mut ZipArchive<R>,
    zip_index: usize,
    out_path: &Path,
    create_new: bool,
    quota: &mut ImportQuota,
) -> Result<(), ExtractError> {
    let remaining_total = quota.remaining_total_bytes();
    let entry = archive
        .by_index(zip_index)
        .map_err(|err| ExtractError::Io(io::Error::other(err)))?;
    let declared_size = entry.size();
    if declared_size > quota.max_entry_bytes {
        return Err(ExtractError::EntryTooLarge {
            limit: quota.max_entry_bytes,
        });
    }
    if declared_size > remaining_total {
        return Err(ExtractError::TotalLimitExceeded {
            limit: quota.max_total_bytes,
        });
    }

    copy_bounded_to_file(entry, out_path, create_new, quota)
}

fn copy_bounded_to_file<R: Read>(
    reader: R,
    out_path: &Path,
    create_new: bool,
    quota: &mut ImportQuota,
) -> Result<(), ExtractError> {
    let remaining_total = quota.remaining_total_bytes();
    let effective_limit = quota.max_entry_bytes.min(remaining_total);
    if let Some(parent) = out_path.parent() {
        fs::create_dir_all(parent).map_err(ExtractError::Io)?;
    }
    let file = if create_new {
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(out_path)
    } else {
        File::create(out_path)
    }
    .map_err(ExtractError::Io)?;

    let take_cap = effective_limit.saturating_add(1);
    let mut limited = reader.take(take_cap);
    let copy_res: io::Result<u64> = (|| {
        let mut out_file = BufWriter::new(file);
        let copied = io::copy(&mut limited, &mut out_file)?;
        out_file.flush()?;
        Ok(copied)
    })();

    // Always charge every byte consumed from `reader` before inspecting `copy_res` so entries
    // that fail late (for example, CRC mismatch at EOF) cannot bypass the cumulative byte quota.
    let consumed = take_cap.saturating_sub(limited.limit());
    quota.extracted_total_bytes = quota.extracted_total_bytes.saturating_add(consumed);

    let copied = match copy_res {
        Ok(copied) => copied,
        Err(err) => {
            let _ = fs::remove_file(out_path);
            if consumed > effective_limit {
                if consumed > quota.max_entry_bytes {
                    return Err(ExtractError::EntryTooLarge {
                        limit: quota.max_entry_bytes,
                    });
                }
                return Err(ExtractError::TotalLimitExceeded {
                    limit: quota.max_total_bytes,
                });
            }
            return Err(ExtractError::Io(err));
        }
    };

    if copied.max(consumed) > effective_limit {
        let _ = fs::remove_file(out_path);
        if copied.max(consumed) > quota.max_entry_bytes {
            return Err(ExtractError::EntryTooLarge {
                limit: quota.max_entry_bytes,
            });
        }
        return Err(ExtractError::TotalLimitExceeded {
            limit: quota.max_total_bytes,
        });
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crate::app_info_factory::create_app_info;
    use crosspaste_core::paste::{
        FileInfoTree, PasteCollection, PasteData, PasteItem, PasteType, create, paste_state,
    };
    use crosspaste_storage::Database;
    use crosspaste_storage::paste::{SqlPasteDao, SqlPasteTagDao};
    use crosspaste_storage::path::{AppFileType, UserDataPathProvider};
    use indexmap::IndexMap;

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

        let mut archive =
            ZipArchive::new(BufReader::new(File::open(&archive_path).unwrap())).unwrap();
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
        let appear_paths =
            get_file_paths(restored.paste_appear_item.as_ref().unwrap(), &dst.provider);
        let collection_paths =
            get_file_paths(&restored.paste_collection.paste_items[0], &dst.provider);
        assert_eq!(appear_paths.len(), 1);
        assert_eq!(collection_paths.len(), 2);
        assert_ne!(appear_paths[0], collection_paths[0]);
        assert_eq!(fs::read(&appear_paths[0]).unwrap(), b"from-colon");
        assert_eq!(fs::read(&collection_paths[0]).unwrap(), b"from-underscore");

        let PasteItem::Files(col_files) = &restored.paste_collection.paste_items[0] else {
            panic!("expected collection Files item");
        };
        let Some(FileInfoTree::Dir { tree: doc_tree, .. }) =
            col_files.file_info_tree_map.get("docs")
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
        let mut archive =
            ZipArchive::new(BufReader::new(File::open(&archive_path).unwrap())).unwrap();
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
        let PasteItem::Files(restored_files) =
            restored_file_paste.paste_appear_item.as_ref().unwrap()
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
        let err = copy_bounded_to_file(&mut entry_stream, &entry_out, true, &mut entry_quota)
            .unwrap_err();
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
        let err = copy_bounded_to_file(&mut second_stream, &second_out, true, &mut total_quota)
            .unwrap_err();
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
        let outcome =
            import_pastes_with_limits(&dst_cap.dao, &archive_path, cap_limits, &mut |_| {});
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
            panic!(
                "expected Failed when CRC-failing entries exhaust total quota, got {crc_outcome:?}"
            );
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
}
