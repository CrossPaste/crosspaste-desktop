//! Safe single-package ZIP folder archival & extraction for CrossPaste Cloud.
//!
//! Aligned with `crosspaste-mobile` `CloudFolderArchive.kt` (PR #2849) and `#5483` ZIP security
//! invariants:
//! - Enforces `<= MAX_FILES` (200) regular files and `<= MAX_BYTES` (100 MiB) uncompressed AND
//!   compressed archive size.
//! - Filters OS junk metadata (`.DS_Store`, `Thumbs.db`, `__MACOSX`).
//! - Rejects symlinks and special files on both pack (no-follow `symlink_metadata` + canonical
//!   root containment) and extract (ZIP central-directory Unix mode bits `S_IFLNK` / non-regular
//!   file types, `zip::read::ZipFile::is_symlink()`, and no-symlink parent-directory traversal).
//! - Rejects Zip-Slip path traversal (`../`, absolute paths, backslashes, Windows drive prefixes,
//!   colons, NUL / ASCII control chars) and ZIP bombs via bounded streaming `Read::take(limit + 1)`
//!   counting actual inflated bytes (defeating spoofed central-directory sizes).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use crosspaste_storage::paste::files::resolve_non_conflict_component_with;
use crosspaste_storage::path::normalize_windows_verbatim_path;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

/// Maximum regular files permitted in a single cloud folder archive.
pub const MAX_FOLDER_ARCHIVE_FILES: usize = 200;
/// Maximum total uncompressed (and compressed) bytes permitted in a single cloud folder archive.
pub const MAX_FOLDER_ARCHIVE_BYTES: u64 = 100 * 1024 * 1024;
/// OS junk entries filtered out automatically when packing folders.
pub const IGNORED_ARCHIVE_NAMES: &[&str] = &[".DS_Store", "Thumbs.db", "__MACOSX"];

const UNIX_FILE_TYPE_MASK: u32 = 0o170000;
const UNIX_SYMLINK_MODE: u32 = 0o120000;
const UNIX_REGULAR_FILE_MODE: u32 = 0o100000;
const UNIX_DIRECTORY_MODE: u32 = 0o040000;
const COPY_BUF_SIZE: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CloudArchiveErrorReason {
    EmptyInput,
    MissingEntry,
    SymlinkNotAllowed,
    UnsupportedFileType,
    InvalidPath,
    TooManyFiles,
    ArchiveTooLarge,
    InvalidArchive,
    Io,
}

impl CloudArchiveErrorReason {
    pub fn wire_code(self) -> &'static str {
        match self {
            Self::EmptyInput => "empty_input",
            Self::MissingEntry => "missing_entry",
            Self::SymlinkNotAllowed => "symlink_not_allowed",
            Self::UnsupportedFileType => "unsupported_file_type",
            Self::InvalidPath => "invalid_path",
            Self::TooManyFiles => "too_many_files",
            Self::ArchiveTooLarge => "archive_too_large",
            Self::InvalidArchive => "invalid_archive",
            Self::Io => "io_error",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudArchiveError {
    pub reason: CloudArchiveErrorReason,
    pub message: String,
}

impl CloudArchiveError {
    pub fn new(reason: CloudArchiveErrorReason, message: impl Into<String>) -> Self {
        Self {
            reason,
            message: message.into(),
        }
    }

    fn io(err: io::Error) -> Self {
        Self::new(CloudArchiveErrorReason::Io, err.to_string())
    }
}

impl fmt::Display for CloudArchiveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CloudArchiveError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudFolderArchivePackResult {
    pub archive_path: PathBuf,
    pub archive_size_bytes: u64,
    pub file_count: usize,
    pub total_plaintext_bytes: u64,
    pub top_level_names: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudFolderArchiveExtractResult {
    pub target_dir: PathBuf,
    pub file_count: usize,
    pub total_extracted_bytes: u64,
    pub top_level_names: Vec<String>,
}

struct PlannedFile {
    entry_name: String,
    source_path: PathBuf,
    size_bytes: u64,
}

/// Validates one archive path component against traversal, separators, drive prefixes, and
/// ASCII control characters.
pub fn validate_path_segment(segment: &str) -> Result<(), CloudArchiveError> {
    if segment.is_empty() || segment == "." || segment == ".." {
        return Err(CloudArchiveError::new(
            CloudArchiveErrorReason::InvalidPath,
            format!("Invalid archive path segment: '{segment}'"),
        ));
    }
    for ch in segment.chars() {
        if matches!(ch, '/' | '\\' | ':' | '\0') || ch.is_ascii_control() {
            return Err(CloudArchiveError::new(
                CloudArchiveErrorReason::InvalidPath,
                format!("Unsafe character in archive path segment: '{segment}'"),
            ));
        }
    }
    Ok(())
}

/// Validates and streams `entries` (`(top_level_name, local_path)`) into a single ZIP file at
/// `destination_zip_path` with constant memory (`O(64 KiB)`).
pub fn pack_to_zip(
    entries: &[(String, PathBuf)],
    destination_zip_path: &Path,
    max_bytes: u64,
    max_files: usize,
) -> Result<CloudFolderArchivePackResult, CloudArchiveError> {
    if entries.is_empty() {
        return Err(CloudArchiveError::new(
            CloudArchiveErrorReason::EmptyInput,
            "No entries to archive",
        ));
    }
    if max_bytes == 0 || max_files == 0 {
        return Err(CloudArchiveError::new(
            CloudArchiveErrorReason::InvalidPath,
            "Archive limits must be positive",
        ));
    }

    let mut planned_files = Vec::new();
    let mut top_level_names = Vec::new();
    let mut seen_top = BTreeSet::new();
    let mut total_plain_bytes: u64 = 0;

    for (raw_top_name, source_path) in entries {
        validate_path_segment(raw_top_name)?;
        if is_ignored_name(raw_top_name) {
            continue;
        }
        let meta = fs::symlink_metadata(source_path).map_err(|err| {
            CloudArchiveError::new(
                CloudArchiveErrorReason::MissingEntry,
                format!("Archive source does not exist or is unreadable ({raw_top_name}): {err}"),
            )
        })?;
        if meta.file_type().is_symlink() {
            return Err(CloudArchiveError::new(
                CloudArchiveErrorReason::SymlinkNotAllowed,
                format!("Symbolic links cannot be archived for cloud sync: {raw_top_name}"),
            ));
        }

        let root_canonical = canonical_normalized(source_path)?;
        if seen_top.insert(raw_top_name.clone()) {
            top_level_names.push(raw_top_name.clone());
        }

        if meta.is_file() {
            let file_size = meta.len();
            if planned_files.len() + 1 > max_files {
                return Err(CloudArchiveError::new(
                    CloudArchiveErrorReason::TooManyFiles,
                    format!("Folder archive exceeds maximum of {max_files} files"),
                ));
            }
            let next_total = total_plain_bytes.checked_add(file_size).ok_or_else(|| {
                CloudArchiveError::new(
                    CloudArchiveErrorReason::ArchiveTooLarge,
                    format!("Folder archive exceeds maximum size of {max_bytes} bytes"),
                )
            })?;
            if next_total > max_bytes {
                return Err(CloudArchiveError::new(
                    CloudArchiveErrorReason::ArchiveTooLarge,
                    format!("Folder archive exceeds maximum size of {max_bytes} bytes"),
                ));
            }
            planned_files.push(PlannedFile {
                entry_name: raw_top_name.clone(),
                source_path: source_path.clone(),
                size_bytes: file_size,
            });
            total_plain_bytes = next_total;
        } else if meta.is_dir() {
            collect_directory_entries(
                source_path,
                raw_top_name,
                &root_canonical,
                max_bytes,
                max_files,
                &mut planned_files,
                &mut total_plain_bytes,
            )?;
        } else {
            return Err(CloudArchiveError::new(
                CloudArchiveErrorReason::UnsupportedFileType,
                format!("Unsupported non-regular file in archive source: {raw_top_name}"),
            ));
        }
    }

    if planned_files.is_empty() {
        return Err(CloudArchiveError::new(
            CloudArchiveErrorReason::EmptyInput,
            "Archive contains no eligible files after filtering",
        ));
    }

    if let Some(parent) = destination_zip_path.parent() {
        fs::create_dir_all(parent).map_err(CloudArchiveError::io)?;
    }

    let pack_res = (|| -> Result<u64, CloudArchiveError> {
        let out_file = File::create(destination_zip_path).map_err(CloudArchiveError::io)?;
        let mut zip = ZipWriter::new(BufWriter::new(out_file));
        let options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .unix_permissions(0o644);
        let mut buf = vec![0u8; COPY_BUF_SIZE];
        let mut streamed_plain_total: u64 = 0;

        for planned in &planned_files {
            // Re-verify symlink / regular-file status immediately before reading (TOCTOU guard).
            let meta = fs::symlink_metadata(&planned.source_path).map_err(|err| {
                CloudArchiveError::new(
                    CloudArchiveErrorReason::MissingEntry,
                    format!(
                        "Archive entry vanished during pack ({}): {err}",
                        planned.entry_name
                    ),
                )
            })?;
            if meta.file_type().is_symlink() {
                return Err(CloudArchiveError::new(
                    CloudArchiveErrorReason::SymlinkNotAllowed,
                    format!(
                        "Archive entry changed to symlink during pack: {}",
                        planned.entry_name
                    ),
                ));
            }
            if !meta.is_file() {
                return Err(CloudArchiveError::new(
                    CloudArchiveErrorReason::UnsupportedFileType,
                    format!(
                        "Archive entry changed to non-regular file during pack: {}",
                        planned.entry_name
                    ),
                ));
            }

            let remaining = max_bytes.saturating_sub(streamed_plain_total);
            if planned.size_bytes > remaining {
                return Err(CloudArchiveError::new(
                    CloudArchiveErrorReason::ArchiveTooLarge,
                    format!("Folder archive exceeds maximum size of {max_bytes} bytes"),
                ));
            }

            zip.start_file(&planned.entry_name, options)
                .map_err(|e| CloudArchiveError::new(CloudArchiveErrorReason::Io, e.to_string()))?;

            let file = File::open(&planned.source_path).map_err(CloudArchiveError::io)?;
            let mut bounded = file.take(remaining.saturating_add(1));
            let mut entry_written: u64 = 0;
            loop {
                let n = bounded.read(&mut buf).map_err(CloudArchiveError::io)?;
                if n == 0 {
                    break;
                }
                entry_written = entry_written.saturating_add(n as u64);
                streamed_plain_total = streamed_plain_total.saturating_add(n as u64);
                if streamed_plain_total > max_bytes {
                    return Err(CloudArchiveError::new(
                        CloudArchiveErrorReason::ArchiveTooLarge,
                        format!("Folder archive grew beyond maximum size of {max_bytes} bytes"),
                    ));
                }
                zip.write_all(&buf[..n]).map_err(CloudArchiveError::io)?;
            }
            let _ = entry_written;
        }

        let mut writer = zip
            .finish()
            .map_err(|e| CloudArchiveError::new(CloudArchiveErrorReason::Io, e.to_string()))?;
        writer.flush().map_err(CloudArchiveError::io)?;
        let inner_file = writer
            .into_inner()
            .map_err(|e| CloudArchiveError::io(e.into_error()))?;
        inner_file.sync_all().map_err(CloudArchiveError::io)?;

        let archive_size = fs::symlink_metadata(destination_zip_path)
            .map_err(CloudArchiveError::io)?
            .len();
        if archive_size > max_bytes {
            return Err(CloudArchiveError::new(
                CloudArchiveErrorReason::ArchiveTooLarge,
                format!(
                    "Compressed folder archive ({archive_size} bytes) exceeds limit {max_bytes} bytes"
                ),
            ));
        }
        Ok(archive_size)
    })();

    match pack_res {
        Ok(archive_size_bytes) => Ok(CloudFolderArchivePackResult {
            archive_path: destination_zip_path.to_path_buf(),
            archive_size_bytes,
            file_count: planned_files.len(),
            total_plaintext_bytes: total_plain_bytes,
            top_level_names,
        }),
        Err(err) => {
            let _ = fs::remove_file(destination_zip_path);
            Err(err)
        }
    }
}

/// Validates and extracts a single-package cloud folder ZIP archive into `target_dir`, enforcing
/// strict Zip-Slip, symlink, special-file, file-count, and actual inflated byte caps (ZIP bomb
/// guard). Cleans up `target_dir` completely on any failure.
pub fn extract_safe_zip(
    zip_path: &Path,
    target_dir: &Path,
    max_bytes: u64,
    max_files: usize,
) -> Result<CloudFolderArchiveExtractResult, CloudArchiveError> {
    if max_bytes == 0 || max_files == 0 {
        return Err(CloudArchiveError::new(
            CloudArchiveErrorReason::InvalidPath,
            "Archive limits must be positive",
        ));
    }

    let zip_file = File::open(zip_path).map_err(|err| {
        CloudArchiveError::new(
            CloudArchiveErrorReason::InvalidArchive,
            format!("Failed to open archive: {err}"),
        )
    })?;
    let mut archive = ZipArchive::new(zip_file).map_err(|err| {
        CloudArchiveError::new(
            CloudArchiveErrorReason::InvalidArchive,
            format!("Invalid ZIP archive: {err}"),
        )
    })?;

    let max_total_entries = max_files.saturating_mul(4).saturating_add(256);
    if archive.len() > max_total_entries {
        return Err(CloudArchiveError::new(
            CloudArchiveErrorReason::TooManyFiles,
            format!(
                "Archive contains too many entries ({} > {max_total_entries})",
                archive.len()
            ),
        ));
    }

    // Pass 1: Pre-validate every entry header BEFORE touching the filesystem.
    let mut declared_files = 0usize;
    let mut declared_bytes: u64 = 0;
    for i in 0..archive.len() {
        let entry = archive.by_index_raw(i).map_err(|err| {
            CloudArchiveError::new(
                CloudArchiveErrorReason::InvalidArchive,
                format!("Failed to inspect ZIP entry {i}: {err}"),
            )
        })?;
        let raw_name = entry
            .name()
            .map_err(|err| {
                CloudArchiveError::new(
                    CloudArchiveErrorReason::InvalidArchive,
                    format!("Failed to decode ZIP entry {i} name: {err}"),
                )
            })?
            .into_owned();
        let is_dir = raw_name.ends_with('/');
        validate_archive_entry_path(&raw_name)?;

        if entry.is_symlink() {
            return Err(CloudArchiveError::new(
                CloudArchiveErrorReason::SymlinkNotAllowed,
                format!("Archive contains forbidden symbolic link entry: {raw_name}"),
            ));
        }
        if let Some(mode) = entry.unix_mode() {
            let file_type = mode & UNIX_FILE_TYPE_MASK;
            if file_type == UNIX_SYMLINK_MODE {
                return Err(CloudArchiveError::new(
                    CloudArchiveErrorReason::SymlinkNotAllowed,
                    format!("Archive contains forbidden symbolic link entry: {raw_name}"),
                ));
            }
            if file_type != 0
                && file_type != UNIX_REGULAR_FILE_MODE
                && file_type != UNIX_DIRECTORY_MODE
            {
                return Err(CloudArchiveError::new(
                    CloudArchiveErrorReason::UnsupportedFileType,
                    format!(
                        "Archive contains unsupported special file entry: {raw_name} (mode=0x{file_type:x})"
                    ),
                ));
            }
        }

        if !is_dir {
            declared_files += 1;
            if declared_files > max_files {
                return Err(CloudArchiveError::new(
                    CloudArchiveErrorReason::TooManyFiles,
                    format!("Archive exceeds maximum of {max_files} files"),
                ));
            }
            let entry_size = entry.size();
            declared_bytes = declared_bytes.checked_add(entry_size).ok_or_else(|| {
                CloudArchiveError::new(
                    CloudArchiveErrorReason::ArchiveTooLarge,
                    format!("Archive declared uncompressed size exceeds {max_bytes} bytes"),
                )
            })?;
            if entry_size > max_bytes || declared_bytes > max_bytes {
                return Err(CloudArchiveError::new(
                    CloudArchiveErrorReason::ArchiveTooLarge,
                    format!("Archive declared uncompressed size exceeds {max_bytes} bytes"),
                ));
            }
        }
    }

    if declared_files == 0 {
        return Err(CloudArchiveError::new(
            CloudArchiveErrorReason::EmptyInput,
            "Archive contains no files to extract",
        ));
    }

    // Pass 2: Extract entries with strict runtime inflated-byte accounting and symlink checks.
    fs::create_dir_all(target_dir).map_err(CloudArchiveError::io)?;
    if fs::symlink_metadata(target_dir)
        .map_err(CloudArchiveError::io)?
        .file_type()
        .is_symlink()
    {
        return Err(CloudArchiveError::new(
            CloudArchiveErrorReason::SymlinkNotAllowed,
            "Extraction target directory is a symbolic link",
        ));
    }

    let extract_res = (|| -> Result<CloudFolderArchiveExtractResult, CloudArchiveError> {
        let mut file_count = 0usize;
        let mut total_extracted_bytes: u64 = 0;
        let mut top_level_set = BTreeSet::new();
        let mut buf = vec![0u8; COPY_BUF_SIZE];
        // Track per-directory taken names (case-insensitive) and directory mappings so folders
        // created on case-sensitive filesystems (e.g. Linux `report.txt` + `Report.txt`) never
        // silently overwrite each other on case-insensitive macOS/Windows volumes.
        let mut used_names_by_dir: HashMap<PathBuf, HashSet<String>> = HashMap::new();
        let mut dir_mapping: HashMap<(PathBuf, String), String> = HashMap::new();

        for i in 0..archive.len() {
            let mut entry = archive.by_index(i).map_err(|err| {
                CloudArchiveError::new(
                    CloudArchiveErrorReason::InvalidArchive,
                    format!("Failed to read ZIP entry {i}: {err}"),
                )
            })?;
            let raw_name = entry
                .name()
                .map_err(|err| {
                    CloudArchiveError::new(
                        CloudArchiveErrorReason::InvalidArchive,
                        format!("Failed to decode ZIP entry {i} name: {err}"),
                    )
                })?
                .into_owned();
            let segments = validate_archive_entry_path(&raw_name)?;
            let is_dir = raw_name.ends_with('/');
            let dir_segment_count = if is_dir {
                segments.len()
            } else {
                segments.len().saturating_sub(1)
            };

            let mut resolved_segments: Vec<String> = Vec::with_capacity(segments.len());
            let mut current_dir = target_dir.to_path_buf();
            for seg in &segments[..dir_segment_count] {
                let exact_seg = (*seg).to_owned();
                let resolved_dir_name = if let Some(existing) =
                    dir_mapping.get(&(current_dir.clone(), exact_seg.clone()))
                {
                    existing.clone()
                } else {
                    let taken = used_names_by_dir.entry(current_dir.clone()).or_default();
                    let unique =
                        resolve_non_conflict_component_with(seg, taken, true, |candidate| {
                            fs::symlink_metadata(current_dir.join(candidate)).is_err()
                        });
                    dir_mapping.insert((current_dir.clone(), exact_seg), unique.clone());
                    unique
                };
                current_dir.push(&resolved_dir_name);
                resolved_segments.push(resolved_dir_name);
            }

            if is_dir {
                let seg_refs: Vec<&str> = resolved_segments.iter().map(String::as_str).collect();
                if let Some(first) = seg_refs.first() {
                    top_level_set.insert((*first).to_owned());
                }
                ensure_no_symlink_ancestors(target_dir, &seg_refs)?;
                fs::create_dir_all(&current_dir).map_err(CloudArchiveError::io)?;
                ensure_no_symlink_ancestors(target_dir, &seg_refs)?;
                continue;
            }

            file_count += 1;
            if file_count > max_files {
                return Err(CloudArchiveError::new(
                    CloudArchiveErrorReason::TooManyFiles,
                    format!("Archive exceeds maximum of {max_files} files"),
                ));
            }

            if !resolved_segments.is_empty() {
                let parent_refs: Vec<&str> = resolved_segments.iter().map(String::as_str).collect();
                ensure_no_symlink_ancestors(target_dir, &parent_refs)?;
                fs::create_dir_all(&current_dir).map_err(CloudArchiveError::io)?;
                ensure_no_symlink_ancestors(target_dir, &parent_refs)?;
            }

            let leaf = *segments.last().expect("validated non-empty segments");
            let taken = used_names_by_dir.entry(current_dir.clone()).or_default();
            let resolved_leaf =
                resolve_non_conflict_component_with(leaf, taken, true, |candidate| {
                    fs::symlink_metadata(current_dir.join(candidate)).is_err()
                });
            resolved_segments.push(resolved_leaf.clone());
            let seg_refs: Vec<&str> = resolved_segments.iter().map(String::as_str).collect();
            if let Some(first) = seg_refs.first() {
                top_level_set.insert((*first).to_owned());
            }
            ensure_no_symlink_ancestors(target_dir, &seg_refs)?;

            let out_path = current_dir.join(&resolved_leaf);
            let mut out_file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&out_path)
                .map_err(CloudArchiveError::io)?;
            let remaining = max_bytes.saturating_sub(total_extracted_bytes);
            let mut limited = (&mut entry).take(remaining.saturating_add(1));

            loop {
                let n = limited.read(&mut buf).map_err(|err| {
                    CloudArchiveError::new(
                        CloudArchiveErrorReason::InvalidArchive,
                        format!("Failed to decompress ZIP entry '{raw_name}': {err}"),
                    )
                })?;
                if n == 0 {
                    break;
                }
                total_extracted_bytes = total_extracted_bytes.saturating_add(n as u64);
                if total_extracted_bytes > max_bytes {
                    return Err(CloudArchiveError::new(
                        CloudArchiveErrorReason::ArchiveTooLarge,
                        format!(
                            "Archive actual inflated bytes exceed maximum limit of {max_bytes} bytes"
                        ),
                    ));
                }
                out_file
                    .write_all(&buf[..n])
                    .map_err(CloudArchiveError::io)?;
            }
            out_file.sync_all().map_err(CloudArchiveError::io)?;
        }

        Ok(CloudFolderArchiveExtractResult {
            target_dir: target_dir.to_path_buf(),
            file_count,
            total_extracted_bytes,
            top_level_names: top_level_set.into_iter().collect(),
        })
    })();

    if extract_res.is_err() {
        let _ = fs::remove_dir_all(target_dir);
    }
    extract_res
}

fn is_ignored_name(name: &str) -> bool {
    IGNORED_ARCHIVE_NAMES.contains(&name)
}

fn canonical_normalized(path: &Path) -> Result<PathBuf, CloudArchiveError> {
    let canonical = fs::canonicalize(path).map_err(|err| {
        CloudArchiveError::new(
            CloudArchiveErrorReason::MissingEntry,
            format!("Failed to canonicalize path {}: {err}", path.display()),
        )
    })?;
    Ok(normalize_windows_verbatim_path(&canonical))
}

fn collect_directory_entries(
    dir_path: &Path,
    entry_prefix: &str,
    root_canonical: &Path,
    max_bytes: u64,
    max_files: usize,
    planned_files: &mut Vec<PlannedFile>,
    total_plain_bytes: &mut u64,
) -> Result<(), CloudArchiveError> {
    let mut children: Vec<fs::DirEntry> = fs::read_dir(dir_path)
        .map_err(|err| {
            CloudArchiveError::new(
                CloudArchiveErrorReason::MissingEntry,
                format!("Failed to list directory during archive pack ({entry_prefix}): {err}"),
            )
        })?
        .collect::<io::Result<Vec<_>>>()
        .map_err(CloudArchiveError::io)?;

    children.sort_by(|a, b| {
        a.file_name()
            .as_encoded_bytes()
            .cmp(b.file_name().as_encoded_bytes())
    });

    for child in children {
        let child_name = child.file_name().into_string().map_err(|_| {
            CloudArchiveError::new(
                CloudArchiveErrorReason::InvalidPath,
                format!("Non-UTF-8 file name under {entry_prefix}"),
            )
        })?;
        if is_ignored_name(&child_name) {
            continue;
        }
        validate_path_segment(&child_name)?;

        let child_path = child.path();
        let meta = fs::symlink_metadata(&child_path).map_err(|err| {
            CloudArchiveError::new(
                CloudArchiveErrorReason::MissingEntry,
                format!("Failed to inspect archive child ({entry_prefix}/{child_name}): {err}"),
            )
        })?;
        if meta.file_type().is_symlink() {
            return Err(CloudArchiveError::new(
                CloudArchiveErrorReason::SymlinkNotAllowed,
                format!(
                    "Symbolic links cannot be archived for cloud sync: {entry_prefix}/{child_name}"
                ),
            ));
        }

        let child_canonical = canonical_normalized(&child_path)?;
        if !child_canonical.starts_with(root_canonical) {
            return Err(CloudArchiveError::new(
                CloudArchiveErrorReason::SymlinkNotAllowed,
                format!(
                    "Archive entry resolves outside source folder root: {entry_prefix}/{child_name}"
                ),
            ));
        }

        let child_entry_name = format!("{entry_prefix}/{child_name}");
        if meta.is_dir() {
            collect_directory_entries(
                &child_path,
                &child_entry_name,
                root_canonical,
                max_bytes,
                max_files,
                planned_files,
                total_plain_bytes,
            )?;
        } else if meta.is_file() {
            let file_size = meta.len();
            if planned_files.len() + 1 > max_files {
                return Err(CloudArchiveError::new(
                    CloudArchiveErrorReason::TooManyFiles,
                    format!("Folder archive exceeds maximum of {max_files} files"),
                ));
            }
            let next_total = total_plain_bytes.checked_add(file_size).ok_or_else(|| {
                CloudArchiveError::new(
                    CloudArchiveErrorReason::ArchiveTooLarge,
                    format!("Folder archive exceeds maximum size of {max_bytes} bytes"),
                )
            })?;
            if next_total > max_bytes {
                return Err(CloudArchiveError::new(
                    CloudArchiveErrorReason::ArchiveTooLarge,
                    format!("Folder archive exceeds maximum size of {max_bytes} bytes"),
                ));
            }
            planned_files.push(PlannedFile {
                entry_name: child_entry_name,
                source_path: child_path,
                size_bytes: file_size,
            });
            *total_plain_bytes = next_total;
        } else {
            return Err(CloudArchiveError::new(
                CloudArchiveErrorReason::UnsupportedFileType,
                format!("Unsupported non-regular file in archive: {child_entry_name}"),
            ));
        }
    }

    Ok(())
}

fn validate_archive_entry_path(raw_name: &str) -> Result<Vec<&str>, CloudArchiveError> {
    if raw_name.is_empty()
        || raw_name.starts_with('/')
        || raw_name.starts_with('\\')
        || raw_name.contains('\\')
    {
        return Err(CloudArchiveError::new(
            CloudArchiveErrorReason::InvalidPath,
            format!("Invalid or absolute archive entry path: '{raw_name}'"),
        ));
    }
    let trimmed = raw_name.strip_suffix('/').unwrap_or(raw_name);
    if trimmed.is_empty() {
        return Err(CloudArchiveError::new(
            CloudArchiveErrorReason::InvalidPath,
            format!("Empty archive entry path: '{raw_name}'"),
        ));
    }
    let segments: Vec<&str> = trimmed.split('/').collect();
    for segment in &segments {
        validate_path_segment(segment)?;
    }
    Ok(segments)
}

fn ensure_no_symlink_ancestors(
    target_dir: &Path,
    segments: &[&str],
) -> Result<(), CloudArchiveError> {
    if fs::symlink_metadata(target_dir).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(CloudArchiveError::new(
            CloudArchiveErrorReason::SymlinkNotAllowed,
            "Extraction target directory is a symbolic link",
        ));
    }
    let mut cursor = target_dir.to_path_buf();
    for seg in segments {
        cursor.push(seg);
        if fs::symlink_metadata(&cursor).is_ok_and(|m| m.file_type().is_symlink()) {
            return Err(CloudArchiveError::new(
                CloudArchiveErrorReason::SymlinkNotAllowed,
                format!("Refusing to traverse symbolic link during extraction: {seg}"),
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_and_extract_round_trip_filters_os_junk() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("project");
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::write(src.join("hello.txt"), b"hello world").unwrap();
        fs::write(src.join(".DS_Store"), b"junk").unwrap();
        fs::write(src.join("Thumbs.db"), b"junk").unwrap();
        fs::create_dir_all(src.join("__MACOSX")).unwrap();
        fs::write(src.join("__MACOSX").join("._hello.txt"), b"junk").unwrap();
        fs::write(src.join("sub").join("nested.bin"), b"0123456789").unwrap();

        let zip_path = dir.path().join("out.zip");
        let packed = pack_to_zip(
            &[("project".to_owned(), src.clone())],
            &zip_path,
            MAX_FOLDER_ARCHIVE_BYTES,
            MAX_FOLDER_ARCHIVE_FILES,
        )
        .unwrap();
        assert_eq!(packed.file_count, 2);
        assert_eq!(packed.total_plaintext_bytes, 21);
        assert_eq!(packed.top_level_names, vec!["project"]);

        let extract_dir = dir.path().join("extracted");
        let extracted = extract_safe_zip(
            &zip_path,
            &extract_dir,
            MAX_FOLDER_ARCHIVE_BYTES,
            MAX_FOLDER_ARCHIVE_FILES,
        )
        .unwrap();
        assert_eq!(extracted.file_count, 2);
        assert_eq!(extracted.total_extracted_bytes, 21);
        assert_eq!(
            fs::read(extract_dir.join("project/hello.txt")).unwrap(),
            b"hello world"
        );
        assert_eq!(
            fs::read(extract_dir.join("project/sub/nested.bin")).unwrap(),
            b"0123456789"
        );
        assert!(!extract_dir.join("project/.DS_Store").exists());
        assert!(!extract_dir.join("project/Thumbs.db").exists());
        assert!(!extract_dir.join("project/__MACOSX").exists());
    }

    #[test]
    fn pack_rejects_too_many_files_and_oversized_folder() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("many");
        fs::create_dir_all(&src).unwrap();
        for i in 0..5 {
            fs::write(src.join(format!("f{i}.txt")), b"abcd").unwrap();
        }
        let zip_path = dir.path().join("many.zip");
        let err = pack_to_zip(&[("many".to_owned(), src.clone())], &zip_path, 1024, 4).unwrap_err();
        assert_eq!(err.reason, CloudArchiveErrorReason::TooManyFiles);
        assert!(!zip_path.exists());

        let err = pack_to_zip(&[("many".to_owned(), src)], &zip_path, 10, 10).unwrap_err();
        assert_eq!(err.reason, CloudArchiveErrorReason::ArchiveTooLarge);
        assert!(!zip_path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn pack_rejects_symlink_inside_folder() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("secret.txt");
        fs::write(&outside, b"top-secret").unwrap();
        let src = dir.path().join("folder");
        fs::create_dir_all(&src).unwrap();
        std::os::unix::fs::symlink(&outside, src.join("escape.txt")).unwrap();

        let zip_path = dir.path().join("evil.zip");
        let err = pack_to_zip(
            &[("folder".to_owned(), src)],
            &zip_path,
            MAX_FOLDER_ARCHIVE_BYTES,
            MAX_FOLDER_ARCHIVE_FILES,
        )
        .unwrap_err();
        assert_eq!(err.reason, CloudArchiveErrorReason::SymlinkNotAllowed);
        assert!(!zip_path.exists());
    }

    #[test]
    fn extract_rejects_zip_slip_symlink_entry_and_zip_bomb() {
        let dir = tempfile::tempdir().unwrap();

        // 1. Zip-Slip path traversal
        let slip_zip = dir.path().join("slip.zip");
        {
            let mut zw = ZipWriter::new(File::create(&slip_zip).unwrap());
            zw.start_file("../escape.txt", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(b"evil").unwrap();
            zw.finish().unwrap();
        }
        let err = extract_safe_zip(&slip_zip, &dir.path().join("out1"), 1024, 10).unwrap_err();
        assert_eq!(err.reason, CloudArchiveErrorReason::InvalidPath);

        // 2. Unix symlink mode entry inside ZIP
        let sym_zip = dir.path().join("sym.zip");
        {
            let mut zw = ZipWriter::new(File::create(&sym_zip).unwrap());
            zw.add_symlink("folder/link", "/etc/passwd", SimpleFileOptions::default())
                .unwrap();
            zw.finish().unwrap();
        }
        let err = extract_safe_zip(&sym_zip, &dir.path().join("out2"), 1024, 10).unwrap_err();
        assert_eq!(err.reason, CloudArchiveErrorReason::SymlinkNotAllowed);

        // 3. ZIP bomb (highly compressible payload exceeding max_bytes)
        let bomb_zip = dir.path().join("bomb.zip");
        {
            let mut zw = ZipWriter::new(File::create(&bomb_zip).unwrap());
            let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            zw.start_file("folder/zeros.bin", opts).unwrap();
            let zeros = vec![0u8; 256 * 1024];
            zw.write_all(&zeros).unwrap();
            zw.finish().unwrap();
        }
        let out3 = dir.path().join("out3");
        let err = extract_safe_zip(&bomb_zip, &out3, 64 * 1024, 10).unwrap_err();
        assert_eq!(err.reason, CloudArchiveErrorReason::ArchiveTooLarge);
        assert!(!out3.exists());
    }

    #[test]
    fn extract_preserves_case_colliding_files_without_silent_overwrite() {
        let dir = tempfile::tempdir().unwrap();
        let zip_path = dir.path().join("case_collision.zip");
        {
            let mut zw = ZipWriter::new(File::create(&zip_path).unwrap());
            zw.start_file("folder/report.txt", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(b"lowercase-content").unwrap();
            zw.start_file("folder/Report.txt", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(b"uppercase-content").unwrap();
            zw.start_file("Folder/other.txt", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(b"sibling-dir-content").unwrap();
            zw.finish().unwrap();
        }
        let out_dir = dir.path().join("out");
        let extracted = extract_safe_zip(&zip_path, &out_dir, 4096, 10).unwrap();
        assert_eq!(extracted.file_count, 3);
        assert_eq!(
            fs::read(out_dir.join("folder/report.txt")).unwrap(),
            b"lowercase-content"
        );
        assert_eq!(
            fs::read(out_dir.join("folder/Report(1).txt")).unwrap(),
            b"uppercase-content"
        );
        assert_eq!(
            fs::read(out_dir.join("Folder(1)/other.txt")).unwrap(),
            b"sibling-dir-content"
        );
    }
}
