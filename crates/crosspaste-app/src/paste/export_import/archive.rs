//! Shared ZIP archive safety limits, quotas, path validation, indexing, and bounded streaming I/O.

use std::collections::HashMap;
use std::fmt;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::path::Path;

use crosspaste_core::paste::file_transfer_limits::MAX_SINGLE_FILE_SIZE;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

/// Maximum uncompressed bytes allowed for a single ZIP entry during export and import (8 GiB),
/// matching `file_transfer_limits::MAX_SINGLE_FILE_SIZE` while still allowing 4 GiB+ ZIP64 files.
pub(super) const MAX_ARCHIVE_ENTRY_BYTES: u64 = MAX_SINGLE_FILE_SIZE;

/// Maximum cumulative uncompressed bytes allowed across a single archive during export and import
/// (32 GiB).
pub(super) const MAX_ARCHIVE_TOTAL_BYTES: u64 = 32 * 1024 * 1024 * 1024;

/// Maximum byte length of a single line in `paste.data` (64 MiB, excluding trailing `\r\n`/`\n`).
pub(super) const MAX_PASTE_DATA_LINE_BYTES: usize = 64 * 1024 * 1024;

/// Shared capacity limits enforced symmetrically by both export and import so archives produced by
/// this build never fail restoration due to tighter import bounds.
#[derive(Debug, Clone, Copy)]
pub(super) struct ArchiveLimits {
    pub(super) max_entry_bytes: u64,
    pub(super) max_total_bytes: u64,
    pub(super) max_paste_data_line_bytes: usize,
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

pub(super) struct ExportQuota {
    pub(super) limits: ArchiveLimits,
    /// Uncompressed bytes already written to the ZIP stream.
    pub(super) written_zip_bytes: u64,
    /// Bytes already staged into the temporary `paste.data` file (archived on finalize).
    staged_paste_data_bytes: u64,
}

impl ExportQuota {
    pub(super) fn new(limits: ArchiveLimits) -> Self {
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

    pub(super) fn remaining_total_bytes(&self) -> u64 {
        self.limits
            .max_total_bytes
            .saturating_sub(self.projected_total_bytes())
    }

    pub(super) fn check_paste_data_line(&self, encoded_line_len: usize) -> io::Result<u64> {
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

    pub(super) fn check_planned_resource_files(
        &self,
        file_sizes: &[u64],
        line_bytes: u64,
    ) -> io::Result<()> {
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

    pub(super) fn record_paste_data_line(&mut self, line_bytes: u64) {
        self.staged_paste_data_bytes = self.staged_paste_data_bytes.saturating_add(line_bytes);
    }

    pub(super) fn record_zip_bytes(&mut self, bytes: u64) {
        self.written_zip_bytes = self.written_zip_bytes.saturating_add(bytes);
    }
}

/// Files at or above this uncompressed size (4 GiB minus a 16 MiB deflate-expansion margin) use
/// ZIP64 headers (`large_file(true)`) so entries near or exceeding the 4 GiB ZIP32 limit never
/// abort the entire export archive.
const ZIP64_LARGE_FILE_THRESHOLD: u64 = u32::MAX as u64 - 16 * 1024 * 1024;

#[cfg(test)]
pub(super) fn add_file_to_zip<W: Write + io::Seek>(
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

pub(super) fn add_file_to_zip_bounded<W: Write + io::Seek>(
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

pub(super) struct ImportQuota {
    pub(super) max_entry_bytes: u64,
    pub(super) max_total_bytes: u64,
    pub(super) extracted_total_bytes: u64,
}

impl ImportQuota {
    pub(super) fn new(limits: ArchiveLimits) -> Self {
        Self {
            max_entry_bytes: limits.max_entry_bytes,
            max_total_bytes: limits.max_total_bytes,
            extracted_total_bytes: 0,
        }
    }

    pub(super) fn remaining_total_bytes(&self) -> u64 {
        self.max_total_bytes
            .saturating_sub(self.extracted_total_bytes)
    }
}

#[derive(Debug)]
pub(super) enum ExtractError {
    EntryTooLarge { limit: u64 },
    TotalLimitExceeded { limit: u64 },
    Io(io::Error),
}

impl ExtractError {
    pub(super) fn is_limit_exceeded(&self) -> bool {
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

pub(super) struct IndexedZipEntry {
    pub(super) zip_index: usize,
    pub(super) is_dir: bool,
    pub(super) rel_segments: Vec<String>,
}

pub(super) struct ArchiveIndex {
    pub(super) paste_data_entry: Option<usize>,
    pub(super) import_count: u64,
    pub(super) resources: HashMap<(String, u64), Vec<IndexedZipEntry>>,
}

/// Reads the next line from `reader` without allowing a single line to allocate unbounded memory.
/// Strips a trailing `\n` (and preceding `\r` for CRLF), matching `BufRead::lines`.
pub(super) fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    max_bytes: usize,
) -> io::Result<Option<String>> {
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

/// Parses a ZIP entry name into structurally safe path segments without rejecting POSIX-legal
/// filename characters (such as `:` or `?`) that `zip::ZipFile::enclosed_name` rejects on Windows.
/// Always rejects Zip-Slip traversal (`..`, `.`), absolute paths, root Windows drive prefixes,
/// empty segments, and NUL/control characters.
pub(super) fn parse_zip_entry_segments(raw_name: &str) -> Option<Vec<String>> {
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

pub(super) fn index_archive<R: io::Read + io::Seek>(
    archive: &mut ZipArchive<R>,
) -> io::Result<ArchiveIndex> {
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

pub(super) fn extract_zip_entry_to_file<R: io::Read + io::Seek>(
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

pub(super) fn copy_bounded_to_file<R: Read>(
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
