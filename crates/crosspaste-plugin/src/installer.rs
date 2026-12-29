//! Hardened official plugin archive verification, safe extraction (ZIP & `tar.gz`),
//! manifest/contract validation, atomic installation/in-place upgrade with rollback, and uninstall.
//!
//! Security invariants enforced on every install/upgrade:
//! - Exact compressed size and SHA-256 verification before extraction.
//! - Rejects path traversal (`..`, absolute paths, drive letters, backslashes, NUL/control chars,
//!   Windows reserved device names, excessive nesting depth).
//! - Rejects symlinks, hardlinks, FIFOs, sockets, and device nodes inside archives (both ZIP and
//!   `tar.gz`), and verifies no target ancestor inside staging is a symlink.
//! - Defends against ZIP and gzip bombs via bounded streaming reads (`Read::take(cap + 1)`) for
//!   single-entry, cumulative uncompressed bytes, decompressed tar stream bytes, and entry count.
//! - Sanitizes Unix file permissions (`0o755` for executables, `0o644` for regular files; strips
//!   setuid/setgid/sticky/world-writable bits).
//! - Validates extracted `manifest.json` against the release manifest, host `PluginEnvironment`,
//!   and declared relative executable path before touching the live plugins directory.
//! - Stops and pauses any running `ServicePluginSupervisor` worker before atomic directory swap or
//!   removal, and rolls back automatically if replacing the live plugin directory fails.

use std::collections::HashSet;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use crosspaste_storage::path::is_inside;
use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};
use uuid::Uuid;
use zip::ZipArchive;

use crate::catalog::{
    ArchiveFormat, MAX_PLUGIN_ARCHIVE_BYTES, MAX_PLUGIN_MANIFEST_BYTES, ReleaseArtifact,
    ReleaseManifest, bytes_to_lower_hex,
};
use crate::compatibility::{PluginEnvironment, PluginProblem, check_plugin_compatibility};
use crate::manifest::PluginManifest;
use crate::repository::{
    LocalPlugin, MANIFEST_FILE_NAME, PluginEnableApproval, PluginRepository, PluginSource,
};
use crate::service::{ServicePluginSupervisor, ShutdownReason};

const STAGING_DIR_PREFIX: &str = ".crosspaste-staging-";
const BACKUP_DIR_PREFIX: &str = ".crosspaste-backup-";
const TRASH_DIR_PREFIX: &str = ".crosspaste-trash-";

/// Maximum uncompressed size of a single file inside a plugin archive (256 MiB).
pub const DEFAULT_MAX_ARCHIVE_ENTRY_BYTES: u64 = 256 * 1024 * 1024;
/// Maximum cumulative uncompressed bytes extracted from one plugin archive (512 MiB).
pub const DEFAULT_MAX_ARCHIVE_TOTAL_BYTES: u64 = 512 * 1024 * 1024;
/// Maximum number of entries allowed in a single plugin archive.
pub const DEFAULT_MAX_ARCHIVE_ENTRIES: usize = 4_096;
/// Maximum directory nesting depth inside a plugin archive.
pub const DEFAULT_MAX_ARCHIVE_PATH_DEPTH: usize = 32;

const WINDOWS_RESERVED_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Hardened capacity limits enforced during official plugin archive extraction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PluginArchiveLimits {
    pub max_compressed_bytes: u64,
    pub max_entry_bytes: u64,
    pub max_total_bytes: u64,
    pub max_entries: usize,
    pub max_path_depth: usize,
}

impl Default for PluginArchiveLimits {
    fn default() -> Self {
        Self {
            max_compressed_bytes: MAX_PLUGIN_ARCHIVE_BYTES,
            max_entry_bytes: DEFAULT_MAX_ARCHIVE_ENTRY_BYTES,
            max_total_bytes: DEFAULT_MAX_ARCHIVE_TOTAL_BYTES,
            max_entries: DEFAULT_MAX_ARCHIVE_ENTRIES,
            max_path_depth: DEFAULT_MAX_ARCHIVE_PATH_DEPTH,
        }
    }
}

/// Structured error returned by the plugin archive verifier & atomic installer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginInstallError {
    Network(String),
    ManifestInvalid(String),
    Incompatible(PluginProblem),
    SizeMismatch { expected: u64, actual: u64 },
    ChecksumMismatch { expected: String, actual: String },
    UnsafeArchive(String),
    ArchiveLimitExceeded(String),
    Cancelled,
    AlreadyInProgress,
    NotInstalled(String),
    StoreManaged,
    AppBundledCannotUninstall(String),
    Io(String),
}

impl fmt::Display for PluginInstallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Network(msg) => write!(f, "network error: {msg}"),
            Self::ManifestInvalid(msg) => write!(f, "invalid plugin manifest: {msg}"),
            Self::Incompatible(problem) => write!(f, "plugin is incompatible: {problem:?}"),
            Self::SizeMismatch { expected, actual } => {
                write!(
                    f,
                    "archive size mismatch (expected {expected} bytes, got {actual} bytes)"
                )
            }
            Self::ChecksumMismatch { expected, actual } => {
                write!(
                    f,
                    "archive SHA-256 mismatch (expected {expected}, got {actual})"
                )
            }
            Self::UnsafeArchive(msg) => write!(f, "unsafe plugin archive rejected: {msg}"),
            Self::ArchiveLimitExceeded(msg) => write!(f, "plugin archive exceeds limits: {msg}"),
            Self::Cancelled => write!(f, "plugin installation cancelled"),
            Self::AlreadyInProgress => write!(f, "plugin installation is already in progress"),
            Self::NotInstalled(id) => write!(f, "plugin '{id}' is not installed"),
            Self::StoreManaged => write!(
                f,
                "in-app remote plugin downloads are disabled in Microsoft Store builds"
            ),
            Self::AppBundledCannotUninstall(id) => {
                write!(f, "app-bundled plugin '{id}' cannot be uninstalled")
            }
            Self::Io(msg) => write!(f, "filesystem error: {msg}"),
        }
    }
}

impl std::error::Error for PluginInstallError {}

/// Summary of an archive extraction pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExtractionSummary {
    pub files_extracted: usize,
    pub directories_created: usize,
    pub total_bytes_extracted: u64,
}

/// Outcome returned after atomically installing or upgrading an official plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledPluginOutcome {
    pub plugin_id: String,
    pub version: String,
    pub directory: PathBuf,
    pub was_upgrade: bool,
    pub auto_enabled: bool,
    pub requires_enable_consent: bool,
    pub manifest: PluginManifest,
}

/// Returns `true` if upgrading from `previous` to `next` changes the plugin identity/runtime or
/// adds any capability, network host, or process paste-type/output permission not previously granted.
pub fn permissions_expanded(previous: &PluginManifest, next: &PluginManifest) -> bool {
    if previous.id != next.id || previous.runtime != next.runtime {
        return true;
    }
    let old_caps: HashSet<&str> = previous.capabilities.iter().map(String::as_str).collect();
    if next
        .capabilities
        .iter()
        .any(|cap| !old_caps.contains(cap.as_str()))
    {
        return true;
    }
    let old_hosts: HashSet<&str> = previous.hosts.iter().map(String::as_str).collect();
    if next
        .hosts
        .iter()
        .any(|host| !old_hosts.contains(host.as_str()))
    {
        return true;
    }
    if next.is_process() {
        if previous.output != next.output {
            return true;
        }
        let old_types: HashSet<&str> = previous.paste_types.iter().map(String::as_str).collect();
        if next
            .paste_types
            .iter()
            .any(|ty| !old_types.contains(ty.as_str()))
        {
            return true;
        }
    }
    false
}

/// Computes `(lowercase_sha256_hex, size_bytes)` for a regular file on disk using streaming I/O.
pub fn compute_file_sha256_and_size(path: &Path) -> Result<(String, u64), PluginInstallError> {
    let meta = fs::symlink_metadata(path)
        .map_err(|e| PluginInstallError::Io(format!("stat archive '{}': {e}", path.display())))?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(PluginInstallError::UnsafeArchive(
            "downloaded archive is not a regular file".to_owned(),
        ));
    }
    let file = File::open(path)
        .map_err(|e| PluginInstallError::Io(format!("open archive '{}': {e}", path.display())))?;
    let mut reader = BufReader::new(file);
    let mut hasher = Sha256::new();
    let mut total: u64 = 0;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| PluginInstallError::Io(format!("read archive: {e}")))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total = total.saturating_add(n as u64);
    }
    Ok((bytes_to_lower_hex(&hasher.finalize()), total))
}

/// Verifies exact file size and lowercase SHA-256 digest of a downloaded plugin archive.
pub fn verify_archive_integrity(
    path: &Path,
    expected_size: u64,
    expected_sha256: &str,
) -> Result<(), PluginInstallError> {
    let (actual_sha, actual_size) = compute_file_sha256_and_size(path)?;
    if actual_size != expected_size {
        return Err(PluginInstallError::SizeMismatch {
            expected: expected_size,
            actual: actual_size,
        });
    }
    let expected = expected_sha256.trim().to_ascii_lowercase();
    if actual_sha != expected {
        return Err(PluginInstallError::ChecksumMismatch {
            expected,
            actual: actual_sha,
        });
    }
    Ok(())
}

/// Safely extracts a `.zip` or `.tar.gz` plugin archive into `dest_dir` enforcing strict
/// path traversal, symlink/special-file, and decompression bomb limits.
pub fn extract_archive_safely(
    archive_path: &Path,
    format: ArchiveFormat,
    dest_dir: &Path,
    limits: PluginArchiveLimits,
) -> Result<ExtractionSummary, PluginInstallError> {
    let archive_meta = fs::symlink_metadata(archive_path)
        .map_err(|e| PluginInstallError::Io(format!("stat archive: {e}")))?;
    if archive_meta.file_type().is_symlink() || !archive_meta.is_file() {
        return Err(PluginInstallError::UnsafeArchive(
            "archive path is not a regular file".to_owned(),
        ));
    }
    if archive_meta.len() > limits.max_compressed_bytes {
        return Err(PluginInstallError::ArchiveLimitExceeded(format!(
            "compressed archive size {} exceeds limit {}",
            archive_meta.len(),
            limits.max_compressed_bytes
        )));
    }

    fs::create_dir_all(dest_dir)
        .map_err(|e| PluginInstallError::Io(format!("create staging extract dir: {e}")))?;
    let dest_meta = fs::symlink_metadata(dest_dir)
        .map_err(|e| PluginInstallError::Io(format!("stat staging extract dir: {e}")))?;
    if dest_meta.file_type().is_symlink() || !dest_meta.is_dir() {
        return Err(PluginInstallError::UnsafeArchive(
            "extraction root is not a real directory".to_owned(),
        ));
    }

    match format {
        ArchiveFormat::Zip => extract_zip_safely(archive_path, dest_dir, limits),
        ArchiveFormat::TarGz => extract_tar_gz_safely(archive_path, dest_dir, limits),
    }
}

fn extract_zip_safely(
    archive_path: &Path,
    dest_dir: &Path,
    limits: PluginArchiveLimits,
) -> Result<ExtractionSummary, PluginInstallError> {
    let file = File::open(archive_path)
        .map_err(|e| PluginInstallError::Io(format!("open zip archive: {e}")))?;
    let mut archive = ZipArchive::new(file)
        .map_err(|e| PluginInstallError::UnsafeArchive(format!("invalid zip archive: {e}")))?;

    if archive.len() > limits.max_entries {
        return Err(PluginInstallError::ArchiveLimitExceeded(format!(
            "zip contains {} entries (limit {})",
            archive.len(),
            limits.max_entries
        )));
    }

    let mut seen_files: HashSet<PathBuf> = HashSet::new();
    let mut seen_dirs: HashSet<PathBuf> = HashSet::new();
    let mut total_bytes: u64 = 0;

    for idx in 0..archive.len() {
        let mut entry = archive
            .by_index(idx)
            .map_err(|e| PluginInstallError::UnsafeArchive(format!("read zip entry {idx}: {e}")))?;

        let entry_name = entry
            .name()
            .map_err(|e| {
                PluginInstallError::UnsafeArchive(format!("zip entry {idx} has invalid name: {e}"))
            })?
            .into_owned();

        if entry.is_symlink() {
            return Err(PluginInstallError::UnsafeArchive(format!(
                "zip entry '{entry_name}' is a symlink"
            )));
        }
        if let Some(mode) = entry.unix_mode() {
            let file_type = mode & 0o170000;
            if file_type != 0 && file_type != 0o100000 && file_type != 0o040000 {
                return Err(PluginInstallError::UnsafeArchive(format!(
                    "zip entry '{entry_name}' has disallowed unix file type {:o}",
                    file_type
                )));
            }
        }

        let is_dir = entry.is_dir();
        let rel_path =
            match validate_archive_entry_path(&entry_name, is_dir, limits.max_path_depth)? {
                Some(p) => p,
                None => continue,
            };

        if is_dir {
            if seen_files.contains(&rel_path) {
                return Err(PluginInstallError::UnsafeArchive(format!(
                    "archive directory collides with existing file: {}",
                    rel_path.display()
                )));
            }
            create_dir_chain_safely(dest_dir, &rel_path)?;
            seen_dirs.insert(rel_path);
            continue;
        }

        if seen_dirs.contains(&rel_path) || !seen_files.insert(rel_path.clone()) {
            return Err(PluginInstallError::UnsafeArchive(format!(
                "duplicate or colliding archive entry: {}",
                rel_path.display()
            )));
        }

        let declared_size = entry.size();
        if declared_size > limits.max_entry_bytes {
            return Err(PluginInstallError::ArchiveLimitExceeded(format!(
                "entry '{entry_name}' declared size {declared_size} exceeds single-entry limit {}",
                limits.max_entry_bytes
            )));
        }
        let remaining_total = limits.max_total_bytes.saturating_sub(total_bytes);
        if declared_size > remaining_total {
            return Err(PluginInstallError::ArchiveLimitExceeded(format!(
                "entry '{entry_name}' declared size {declared_size} exceeds cumulative limit {}",
                limits.max_total_bytes
            )));
        }

        if let Some(parent) = rel_path.parent()
            && !parent.as_os_str().is_empty()
        {
            create_dir_chain_safely(dest_dir, parent)?;
        }

        let target = dest_dir.join(&rel_path);
        if !is_inside(&target, dest_dir) {
            return Err(PluginInstallError::UnsafeArchive(format!(
                "entry escapes staging root: {}",
                rel_path.display()
            )));
        }

        let allowed = limits.max_entry_bytes.min(remaining_total);
        let unix_mode = entry.unix_mode();
        let written = copy_bounded_to_new_file(&mut entry, &target, allowed, &mut total_bytes)?;
        let _ = written;
        apply_sanitized_unix_mode(&target, unix_mode)?;
    }

    Ok(ExtractionSummary {
        files_extracted: seen_files.len(),
        directories_created: seen_dirs.len(),
        total_bytes_extracted: total_bytes,
    })
}

/// Wrapper that bounds total decompressed bytes read from a gzip stream so malicious `.tar.gz`
/// archives packed with huge header padding or zero-blocks fail fast before consuming CPU/disk.
struct BoundedStreamReader<R> {
    inner: R,
    remaining: u64,
    exceeded: bool,
}

impl<R> BoundedStreamReader<R> {
    fn new(inner: R, limit: u64) -> Self {
        Self {
            inner,
            remaining: limit,
            exceeded: false,
        }
    }
}

impl<R: Read> Read for BoundedStreamReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if self.remaining == 0 {
            let mut probe = [0u8; 1];
            let n = self.inner.read(&mut probe)?;
            if n > 0 {
                self.exceeded = true;
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "decompressed tar.gz stream exceeded safety limit",
                ));
            }
            return Ok(0);
        }
        let max_read = (buf.len() as u64).min(self.remaining) as usize;
        let n = self.inner.read(&mut buf[..max_read])?;
        self.remaining = self.remaining.saturating_sub(n as u64);
        Ok(n)
    }
}

fn extract_tar_gz_safely(
    archive_path: &Path,
    dest_dir: &Path,
    limits: PluginArchiveLimits,
) -> Result<ExtractionSummary, PluginInstallError> {
    let file = File::open(archive_path)
        .map_err(|e| PluginInstallError::Io(format!("open tar.gz archive: {e}")))?;
    let gz = GzDecoder::new(BufReader::new(file));
    // Allow generous header/padding overhead per entry (8 KiB) plus total file byte budget.
    let tar_stream_cap = limits.max_total_bytes.saturating_add(
        (limits.max_entries as u64)
            .saturating_add(4)
            .saturating_mul(8192),
    );
    let bounded_gz = BoundedStreamReader::new(gz, tar_stream_cap);
    let mut archive = tar::Archive::new(bounded_gz);
    archive.set_preserve_permissions(false);
    archive.set_preserve_mtime(false);
    archive.set_unpack_xattrs(false);

    let entries = archive
        .entries()
        .map_err(|e| PluginInstallError::UnsafeArchive(format!("read tar entries: {e}")))?;

    let mut seen_files: HashSet<PathBuf> = HashSet::new();
    let mut seen_dirs: HashSet<PathBuf> = HashSet::new();
    let mut entry_count: usize = 0;
    let mut total_bytes: u64 = 0;

    for raw_entry in entries {
        entry_count += 1;
        if entry_count > limits.max_entries {
            return Err(PluginInstallError::ArchiveLimitExceeded(format!(
                "tar.gz exceeds entry count limit ({})",
                limits.max_entries
            )));
        }

        let mut entry = raw_entry.map_err(|e| {
            if e.kind() == io::ErrorKind::InvalidData
                && e.to_string().contains("exceeded safety limit")
            {
                PluginInstallError::ArchiveLimitExceeded(e.to_string())
            } else {
                PluginInstallError::UnsafeArchive(format!("corrupt tar entry: {e}"))
            }
        })?;

        let entry_type = entry.header().entry_type();
        let is_dir = match entry_type {
            tar::EntryType::Regular => false,
            tar::EntryType::Directory => true,
            other => {
                return Err(PluginInstallError::UnsafeArchive(format!(
                    "tar entry has disallowed type: {other:?}"
                )));
            }
        };

        let raw_path_bytes = entry.path_bytes();
        let raw_name = std::str::from_utf8(raw_path_bytes.as_ref()).map_err(|_| {
            PluginInstallError::UnsafeArchive("tar entry path is not valid UTF-8".to_owned())
        })?;
        let rel_path = match validate_archive_entry_path(raw_name, is_dir, limits.max_path_depth)? {
            Some(p) => p,
            None => continue,
        };

        if is_dir {
            if seen_files.contains(&rel_path) {
                return Err(PluginInstallError::UnsafeArchive(format!(
                    "archive directory collides with existing file: {}",
                    rel_path.display()
                )));
            }
            create_dir_chain_safely(dest_dir, &rel_path)?;
            seen_dirs.insert(rel_path);
            continue;
        }

        if seen_dirs.contains(&rel_path) || !seen_files.insert(rel_path.clone()) {
            return Err(PluginInstallError::UnsafeArchive(format!(
                "duplicate or colliding archive entry: {}",
                rel_path.display()
            )));
        }

        let declared_size = entry.size();
        if declared_size > limits.max_entry_bytes {
            return Err(PluginInstallError::ArchiveLimitExceeded(format!(
                "tar entry '{raw_name}' size {declared_size} exceeds single-entry limit {}",
                limits.max_entry_bytes
            )));
        }
        let remaining_total = limits.max_total_bytes.saturating_sub(total_bytes);
        if declared_size > remaining_total {
            return Err(PluginInstallError::ArchiveLimitExceeded(format!(
                "tar entry '{raw_name}' size {declared_size} exceeds cumulative limit {}",
                limits.max_total_bytes
            )));
        }

        if let Some(parent) = rel_path.parent()
            && !parent.as_os_str().is_empty()
        {
            create_dir_chain_safely(dest_dir, parent)?;
        }

        let target = dest_dir.join(&rel_path);
        if !is_inside(&target, dest_dir) {
            return Err(PluginInstallError::UnsafeArchive(format!(
                "entry escapes staging root: {}",
                rel_path.display()
            )));
        }

        let unix_mode = entry.header().mode().ok();
        let allowed = limits.max_entry_bytes.min(remaining_total);
        copy_bounded_to_new_file(&mut entry, &target, allowed, &mut total_bytes)?;
        apply_sanitized_unix_mode(&target, unix_mode)?;
    }

    Ok(ExtractionSummary {
        files_extracted: seen_files.len(),
        directories_created: seen_dirs.len(),
        total_bytes_extracted: total_bytes,
    })
}

fn copy_bounded_to_new_file<R: Read>(
    reader: &mut R,
    target: &Path,
    allowed_bytes: u64,
    cumulative_bytes: &mut u64,
) -> Result<u64, PluginInstallError> {
    let out = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(target)
        .map_err(|e| {
            PluginInstallError::Io(format!("create extracted file '{}': {e}", target.display()))
        })?;
    let mut writer = BufWriter::new(out);

    let take_cap = allowed_bytes.saturating_add(1);
    let mut limited = reader.take(take_cap);
    let mut written: u64 = 0;
    let mut buf = [0u8; 64 * 1024];

    let copy_result: Result<(), PluginInstallError> = loop {
        match limited.read(&mut buf) {
            Ok(0) => break Ok(()),
            Ok(n) => {
                let n_u64 = n as u64;
                let next_written = written.saturating_add(n_u64);
                if next_written > allowed_bytes {
                    *cumulative_bytes = cumulative_bytes.saturating_add(n_u64);
                    break Err(PluginInstallError::ArchiveLimitExceeded(format!(
                        "extracted file '{}' exceeded allowed byte limit ({allowed_bytes})",
                        target.display()
                    )));
                }
                if let Err(e) = writer.write_all(&buf[..n]) {
                    break Err(PluginInstallError::Io(format!(
                        "write extracted file '{}': {e}",
                        target.display()
                    )));
                }
                written = next_written;
                *cumulative_bytes = cumulative_bytes.saturating_add(n_u64);
            }
            Err(e) => {
                if e.kind() == io::ErrorKind::InvalidData
                    && e.to_string().contains("exceeded safety limit")
                {
                    break Err(PluginInstallError::ArchiveLimitExceeded(e.to_string()));
                }
                break Err(PluginInstallError::UnsafeArchive(format!(
                    "failed to decompress '{}': {e}",
                    target.display()
                )));
            }
        }
    };

    if let Err(err) = copy_result {
        drop(writer);
        let _ = fs::remove_file(target);
        return Err(err);
    }
    if let Err(e) = writer.flush() {
        drop(writer);
        let _ = fs::remove_file(target);
        return Err(PluginInstallError::Io(format!(
            "flush extracted file '{}': {e}",
            target.display()
        )));
    }
    Ok(written)
}

#[cfg(unix)]
fn apply_sanitized_unix_mode(
    target: &Path,
    archive_mode: Option<u32>,
) -> Result<(), PluginInstallError> {
    use std::os::unix::fs::PermissionsExt;
    let is_exec = archive_mode.is_some_and(|m| (m & 0o111) != 0);
    let safe_mode = if is_exec { 0o755 } else { 0o644 };
    fs::set_permissions(target, fs::Permissions::from_mode(safe_mode)).map_err(|e| {
        PluginInstallError::Io(format!("set permissions on '{}': {e}", target.display()))
    })
}

#[cfg(not(unix))]
fn apply_sanitized_unix_mode(
    _target: &Path,
    _archive_mode: Option<u32>,
) -> Result<(), PluginInstallError> {
    Ok(())
}

/// Validates and normalizes an archive entry path, rejecting absolute paths, traversal (`..`),
/// backslashes, drive prefixes, control chars, reserved Windows device names, and excessive depth.
/// Returns `Ok(None)` for harmless root directory markers (`.`, `./`).
pub fn validate_archive_entry_path(
    raw: &str,
    is_dir: bool,
    max_depth: usize,
) -> Result<Option<PathBuf>, PluginInstallError> {
    if raw.is_empty() || raw.contains('\0') {
        return Err(PluginInstallError::UnsafeArchive(
            "empty or NUL-containing archive path".to_owned(),
        ));
    }
    if raw.contains('\\') {
        return Err(PluginInstallError::UnsafeArchive(format!(
            "archive path contains backslash: '{raw}'"
        )));
    }
    if raw.starts_with('/') {
        return Err(PluginInstallError::UnsafeArchive(format!(
            "archive path is absolute: '{raw}'"
        )));
    }
    if raw.chars().any(char::is_control) {
        return Err(PluginInstallError::UnsafeArchive(format!(
            "archive path contains control character: '{raw}'"
        )));
    }

    let trimmed = if is_dir {
        raw.trim_end_matches('/')
    } else {
        if raw.ends_with('/') {
            return Err(PluginInstallError::UnsafeArchive(format!(
                "regular file entry ends with '/': '{raw}'"
            )));
        }
        raw
    };
    if trimmed.is_empty() || trimmed == "." {
        return if is_dir {
            Ok(None)
        } else {
            Err(PluginInstallError::UnsafeArchive(format!(
                "invalid file path '{raw}'"
            )))
        };
    }

    let mut normalized = PathBuf::new();
    let mut depth = 0usize;
    for segment in trimmed.split('/') {
        if segment.is_empty() {
            return Err(PluginInstallError::UnsafeArchive(format!(
                "archive path contains empty segment: '{raw}'"
            )));
        }
        if segment == "." {
            continue;
        }
        if segment == ".." {
            return Err(PluginInstallError::UnsafeArchive(format!(
                "archive path attempts traversal: '{raw}'"
            )));
        }
        if segment.contains(':') {
            return Err(PluginInstallError::UnsafeArchive(format!(
                "archive path contains disallowed ':' character: '{raw}'"
            )));
        }
        if segment.ends_with('.') || segment.ends_with(' ') {
            return Err(PluginInstallError::UnsafeArchive(format!(
                "archive path segment has trailing dot/space: '{raw}'"
            )));
        }
        let stem = segment.split('.').next().unwrap_or(segment);
        if WINDOWS_RESERVED_NAMES
            .iter()
            .any(|reserved| reserved.eq_ignore_ascii_case(stem))
        {
            return Err(PluginInstallError::UnsafeArchive(format!(
                "archive path uses reserved Windows device name: '{raw}'"
            )));
        }
        depth += 1;
        if depth > max_depth {
            return Err(PluginInstallError::ArchiveLimitExceeded(format!(
                "archive path depth exceeds limit ({max_depth}): '{raw}'"
            )));
        }
        normalized.push(segment);
    }

    if normalized.as_os_str().is_empty() {
        return if is_dir {
            Ok(None)
        } else {
            Err(PluginInstallError::UnsafeArchive(format!(
                "archive file path normalized to empty: '{raw}'"
            )))
        };
    }

    // Double-check with `Path::components` to ensure every component is strictly `Normal`.
    if normalized
        .components()
        .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(PluginInstallError::UnsafeArchive(format!(
            "archive path contains non-normal component: '{raw}'"
        )));
    }

    Ok(Some(normalized))
}

fn create_dir_chain_safely(root: &Path, rel: &Path) -> Result<(), PluginInstallError> {
    let mut cur = root.to_path_buf();
    for component in rel.components() {
        let Component::Normal(seg) = component else {
            return Err(PluginInstallError::UnsafeArchive(format!(
                "non-normal path component in '{}'",
                rel.display()
            )));
        };
        cur.push(seg);
        match fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(PluginInstallError::UnsafeArchive(format!(
                        "symlink encountered while creating directory '{}'",
                        cur.display()
                    )));
                }
                if !meta.is_dir() {
                    return Err(PluginInstallError::UnsafeArchive(format!(
                        "file collides with directory '{}'",
                        cur.display()
                    )));
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                fs::create_dir(&cur).map_err(|err| {
                    PluginInstallError::Io(format!("create directory '{}': {err}", cur.display()))
                })?;
            }
            Err(e) => {
                return Err(PluginInstallError::Io(format!(
                    "stat directory '{}': {e}",
                    cur.display()
                )));
            }
        }
    }
    Ok(())
}

/// Validates an extracted plugin staging directory against the release manifest, matched artifact,
/// and current [`PluginEnvironment`] before touching the live plugins directory.
pub fn validate_extracted_plugin(
    stage_dir: &Path,
    release_manifest: &ReleaseManifest,
    matched_artifact: &ReleaseArtifact,
    env: &PluginEnvironment,
) -> Result<PluginManifest, PluginInstallError> {
    let manifest_path = stage_dir.join(MANIFEST_FILE_NAME);
    let meta = fs::symlink_metadata(&manifest_path).map_err(|e| {
        PluginInstallError::ManifestInvalid(format!("missing {MANIFEST_FILE_NAME} in archive: {e}"))
    })?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(PluginInstallError::UnsafeArchive(
            "manifest.json inside archive is not a regular file".to_owned(),
        ));
    }
    if meta.len() > MAX_PLUGIN_MANIFEST_BYTES as u64 {
        return Err(PluginInstallError::ManifestInvalid(
            "extracted manifest.json exceeds size limit".to_owned(),
        ));
    }

    let raw = fs::read_to_string(&manifest_path).map_err(|e| {
        PluginInstallError::ManifestInvalid(format!("failed to read extracted manifest.json: {e}"))
    })?;
    let manifest: PluginManifest = serde_json::from_str(&raw).map_err(|e| {
        PluginInstallError::ManifestInvalid(format!("failed to parse extracted manifest.json: {e}"))
    })?;

    if manifest.id != release_manifest.plugin_id {
        return Err(PluginInstallError::ManifestInvalid(format!(
            "extracted manifest id '{}' does not match release-manifest pluginId '{}'",
            manifest.id, release_manifest.plugin_id
        )));
    }
    if manifest.version != release_manifest.version {
        return Err(PluginInstallError::ManifestInvalid(format!(
            "extracted manifest version '{}' does not match release-manifest version '{}'",
            manifest.version, release_manifest.version
        )));
    }
    if manifest.runtime != release_manifest.runtime {
        return Err(PluginInstallError::ManifestInvalid(format!(
            "extracted manifest runtime '{}' does not match release-manifest runtime '{}'",
            manifest.runtime, release_manifest.runtime
        )));
    }

    if let Some(problem) = check_plugin_compatibility(&manifest, env) {
        return Err(PluginInstallError::Incompatible(problem));
    }

    let platform_key =
        crate::compatibility::plugin_platform_key(&env.platform).ok_or_else(|| {
            PluginInstallError::Incompatible(PluginProblem::UnsupportedPlatform(
                env.platform.display_name().to_owned(),
            ))
        })?;
    let platform = manifest.platforms.get(platform_key).ok_or_else(|| {
        PluginInstallError::Incompatible(PluginProblem::UnsupportedPlatform(
            env.platform.display_name().to_owned(),
        ))
    })?;

    if !matched_artifact.command.is_empty() && platform.command != matched_artifact.command {
        return Err(PluginInstallError::ManifestInvalid(format!(
            "extracted manifest command {:?} does not match release artifact command {:?}",
            platform.command, matched_artifact.command
        )));
    }

    if let Some(arg0) = platform.command.first()
        && (arg0.contains('/') || arg0.contains('\\'))
    {
        let rel = arg0.strip_prefix("./").unwrap_or(arg0);
        let validated = validate_archive_entry_path(rel, false, DEFAULT_MAX_ARCHIVE_PATH_DEPTH)?
            .ok_or_else(|| {
                PluginInstallError::ManifestInvalid(format!("invalid command path '{arg0}'"))
            })?;
        let exe_path = stage_dir.join(&validated);
        if !is_inside(&exe_path, stage_dir) {
            return Err(PluginInstallError::UnsafeArchive(format!(
                "command executable escapes plugin directory: '{arg0}'"
            )));
        }
        let exe_meta = fs::symlink_metadata(&exe_path).map_err(|e| {
            PluginInstallError::ManifestInvalid(format!(
                "declared command executable '{arg0}' missing from archive: {e}"
            ))
        })?;
        if exe_meta.file_type().is_symlink() || !exe_meta.is_file() {
            return Err(PluginInstallError::UnsafeArchive(format!(
                "declared command executable '{arg0}' is not a regular file"
            )));
        }
    }

    Ok(manifest)
}

/// Allocates a private staging directory on the same mount as `plugins_dir` (dot-prefixed so
/// [`PluginRepository`] skips it during scans).
pub fn create_staging_dir(plugins_dir: &Path) -> Result<PathBuf, PluginInstallError> {
    fs::create_dir_all(plugins_dir).map_err(|e| {
        PluginInstallError::Io(format!(
            "create plugins directory '{}': {e}",
            plugins_dir.display()
        ))
    })?;
    let dir = plugins_dir.join(format!("{STAGING_DIR_PREFIX}{}", Uuid::new_v4()));
    fs::create_dir(&dir).map_err(|e| {
        PluginInstallError::Io(format!("create staging dir '{}': {e}", dir.display()))
    })?;
    Ok(dir)
}

/// Best-effort cleanup of stale dot-prefixed staging or trash directories left behind by an
/// earlier crashed process.
pub fn cleanup_stale_installer_dirs(plugins_dir: &Path) {
    let Ok(entries) = fs::read_dir(plugins_dir) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !name_str.starts_with(STAGING_DIR_PREFIX) && !name_str.starts_with(TRASH_DIR_PREFIX) {
            continue;
        }
        let path = entry.path();
        if let Ok(meta) = fs::symlink_metadata(&path)
            && !meta.file_type().is_symlink()
            && meta.is_dir()
        {
            let _ = fs::remove_dir_all(&path);
        }
    }
}

/// Scans the user-writable `plugins_dir` directly on disk for all non-hidden subdirectories whose
/// `manifest.json` declares `id == plugin_id`, including copies currently shadowed by a higher
/// priority `AppBundled` plugin.
fn find_user_directories_for_plugin_id(
    plugins_dir: &Path,
    plugin_id: &str,
) -> Result<Vec<PathBuf>, PluginInstallError> {
    let entries = match fs::read_dir(plugins_dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => {
            return Err(PluginInstallError::Io(format!(
                "list plugins dir '{}': {e}",
                plugins_dir.display()
            )));
        }
    };
    let mut matches = Vec::new();
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        let is_hidden = path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with('.'));
        if is_hidden {
            continue;
        }
        if !fs::metadata(&path).is_ok_and(|meta| meta.is_dir()) {
            continue;
        }
        if directory_belongs_to_plugin_id(&path, plugin_id) {
            matches.push(path);
        }
    }
    matches.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
    Ok(matches)
}

/// Finds the writable install target directory inside `plugins_dir` for `plugin_id` together with
/// any currently active plugin (which may be either `UserInstalled` or `AppBundled`).
///
/// - Scans `plugins_dir` directly on disk by manifest `id` so a shadowed user copy with a custom
///   directory name is reused in place instead of creating a duplicate directory alongside it.
/// - Refuses to proceed if multiple user directories already declare `plugin_id` (ambiguous
///   duplicate state).
/// - When no user copy exists yet (fresh install or first direct upgrade over `AppBundled`),
///   targets `<plugins_dir>/<plugin_id>` without mutating the read-only app bundle.
pub fn resolve_install_target_dir(
    plugins_dir: &Path,
    scanned_plugins: &[LocalPlugin],
    plugin_id: &str,
) -> Result<(PathBuf, Option<LocalPlugin>), PluginInstallError> {
    if !crate::compatibility::is_valid_plugin_id(plugin_id) {
        return Err(PluginInstallError::ManifestInvalid(format!(
            "invalid plugin id: {plugin_id}"
        )));
    }
    let active_plugin = scanned_plugins
        .iter()
        .find(|p| {
            p.manifest.as_ref().is_some_and(|m| m.id == plugin_id)
                && !matches!(p.problem, Some(PluginProblem::DuplicateId(_)))
        })
        .cloned();

    let mut matching_user_dirs = find_user_directories_for_plugin_id(plugins_dir, plugin_id)?;
    if matching_user_dirs.len() > 1 {
        let names: Vec<String> = matching_user_dirs
            .iter()
            .map(|p| {
                p.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| p.display().to_string())
            })
            .collect();
        return Err(PluginInstallError::Io(format!(
            "multiple user plugin directories already declare id '{plugin_id}' ({}); remove duplicates before updating",
            names.join(", ")
        )));
    }

    if let Some(existing_user_dir) = matching_user_dirs.pop() {
        if !is_inside(&existing_user_dir, plugins_dir) {
            return Err(PluginInstallError::UnsafeArchive(
                "existing plugin directory escapes plugins root".to_owned(),
            ));
        }
        return Ok((existing_user_dir, active_plugin));
    }

    if let Some(ref existing) = active_plugin
        && existing.source == PluginSource::UserInstalled
    {
        if !is_inside(&existing.directory, plugins_dir) {
            return Err(PluginInstallError::UnsafeArchive(
                "existing plugin directory escapes plugins root".to_owned(),
            ));
        }
        return Ok((existing.directory.clone(), active_plugin));
    }

    let target = plugins_dir.join(plugin_id);
    if !is_inside(&target, plugins_dir) {
        return Err(PluginInstallError::UnsafeArchive(
            "target plugin directory escapes plugins root".to_owned(),
        ));
    }
    Ok((target, active_plugin))
}

fn directory_belongs_to_plugin_id(dir: &Path, plugin_id: &str) -> bool {
    let manifest_path = dir.join(MANIFEST_FILE_NAME);
    let Ok(raw) = fs::read_to_string(manifest_path) else {
        return false;
    };
    serde_json::from_str::<PluginManifest>(&raw).is_ok_and(|m| m.id == plugin_id)
}

/// Atomically installs or upgrades `staged_extract_dir` into `plugins_dir`, coordinating with
/// [`ServicePluginSupervisor`] and [`PluginRepository`]:
///
/// - Rejects remote/staged installs in Microsoft Store (MSIX) builds.
/// - Pauses & stops any running service worker for both `target_dir` and any active `AppBundled`
///   directory before swapping files.
/// - Moves any existing live directory to a sibling backup path first and atomically rolls back if
///   moving the new directory into place fails.
/// - Preserves approval & auto-enables on in-place upgrades when `was_enabled` and permissions did
///   not expand; otherwise leaves the plugin disabled and sets `requires_enable_consent = true`
///   for fresh installs or permission-expanding upgrades so the UI prompts `EnablePluginDialog`.
pub async fn install_staged_plugin_atomically(
    repository: &PluginRepository,
    supervisor: &ServicePluginSupervisor,
    staged_extract_dir: &Path,
    new_manifest: PluginManifest,
) -> Result<InstalledPluginOutcome, PluginInstallError> {
    if !repository
        .packaging_channel()
        .allows_remote_plugin_downloads()
    {
        return Err(PluginInstallError::StoreManaged);
    }
    let plugins_dir = repository.plugins_directory();
    fs::create_dir_all(&plugins_dir)
        .map_err(|e| PluginInstallError::Io(format!("create plugins dir: {e}")))?;

    // Refresh scanned state first so we locate any existing folder cleanly.
    let scanned = repository.reload().await;
    let (target_dir, existing_plugin) =
        resolve_install_target_dir(&plugins_dir, &scanned, &new_manifest.id)?;

    // Reject if a foreign non-plugin symlink or file already sits at target_dir.
    let target_exists = match fs::symlink_metadata(&target_dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(PluginInstallError::UnsafeArchive(format!(
                    "target plugin path '{}' is a symlink or non-directory",
                    target_dir.display()
                )));
            }
            true
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => false,
        Err(e) => {
            return Err(PluginInstallError::Io(format!(
                "stat target dir '{}': {e}",
                target_dir.display()
            )));
        }
    };

    let was_upgrade = existing_plugin.is_some();
    let upgrading_from_bundled = existing_plugin
        .as_ref()
        .is_some_and(|p| p.source == PluginSource::AppBundled);
    if target_exists
        && (!was_upgrade
            || (upgrading_from_bundled
                && !directory_belongs_to_plugin_id(&target_dir, &new_manifest.id)))
    {
        return Err(PluginInstallError::Io(format!(
            "refusing to overwrite existing directory '{}' because it is not recognized as plugin '{}'",
            target_dir.display(),
            new_manifest.id
        )));
    }
    let was_enabled = existing_plugin.as_ref().is_some_and(|p| p.enabled);
    let previous_manifest = existing_plugin.as_ref().and_then(|p| p.manifest.clone());
    let extra_pause_dir = existing_plugin
        .as_ref()
        .map(|p| p.directory.clone())
        .filter(|dir| dir != &target_dir);

    // Pause and stop any running service worker holding executable handles inside `target_dir`
    // (and any active app-bundled copy so both copies never run simultaneously).
    if let Some(ref bundled_dir) = extra_pause_dir {
        supervisor
            .pause_directory(bundled_dir, ShutdownReason::Reload)
            .await;
    }
    supervisor
        .pause_directory(&target_dir, ShutdownReason::Reload)
        .await;

    let swap_result =
        swap_directory_with_rollback(&plugins_dir, staged_extract_dir, &target_dir, target_exists);

    let backup_to_delete = match swap_result {
        Ok(backup) => backup,
        Err(err) => {
            // Rollback already restored `target_dir` if needed; resume supervisor cleanly.
            let _ = repository.reload().await;
            supervisor.resume_directory(&target_dir).await;
            if let Some(ref bundled_dir) = extra_pause_dir {
                supervisor.resume_directory(bundled_dir).await;
            }
            return Err(err);
        }
    };

    // Determine enablement / approval policy:
    // - Fresh install: stays disabled until user approves standard EnablePluginDialog.
    // - In-place upgrade of an enabled plugin: auto-reapprove & restart if permissions did not
    //   expand; downgrade to disabled + request consent if runtime/capabilities/hosts expanded.
    // - In-place upgrade of a disabled plugin: keep disabled (no unsolicited auto-enable).
    let (auto_enabled, requires_enable_consent) = if !was_upgrade {
        (false, true)
    } else if was_enabled {
        let expanded = previous_manifest
            .as_ref()
            .is_none_or(|prev| permissions_expanded(prev, &new_manifest));
        if expanded {
            (false, true)
        } else {
            (true, false)
        }
    } else {
        (false, false)
    };

    let approval = if auto_enabled {
        Some(PluginEnableApproval::from_manifest(&new_manifest))
    } else {
        None
    };

    if let Err(err) = repository
        .persist_official_state(
            &new_manifest.id,
            &new_manifest.version,
            auto_enabled,
            approval.as_ref(),
            Some(&new_manifest.output),
        )
        .await
    {
        tracing::warn!(%err, plugin_id = %new_manifest.id, "Failed to persist official plugin state after swap; rolling back disk files");
        if let Some(backup) = backup_to_delete {
            let aborted_dir = plugins_dir.join(format!("{TRASH_DIR_PREFIX}{}", Uuid::new_v4()));
            match rename_with_retry(&target_dir, &aborted_dir) {
                Ok(()) => {
                    if let Err(restore_err) = rename_with_retry(&backup, &target_dir) {
                        tracing::error!(
                            %restore_err,
                            backup = %backup.display(),
                            "Failed to restore backup directory after SQLite persistence failure"
                        );
                    } else {
                        let _ = fs::remove_dir_all(&aborted_dir);
                    }
                }
                Err(move_err) => {
                    tracing::error!(
                        %move_err,
                        backup = %backup.display(),
                        "Failed to move new plugin directory aside during SQLite rollback"
                    );
                }
            }
        } else {
            let _ = fs::remove_dir_all(&target_dir);
        }
        let _ = repository.reload().await;
        supervisor.resume_directory(&target_dir).await;
        if let Some(ref bundled_dir) = extra_pause_dir {
            supervisor.resume_directory(bundled_dir).await;
        }
        return Err(PluginInstallError::Io(err));
    }

    let _ = repository.reload().await;
    supervisor.resume_directory(&target_dir).await;
    if let Some(ref bundled_dir) = extra_pause_dir {
        supervisor.resume_directory(bundled_dir).await;
    }

    if let Some(backup) = backup_to_delete {
        let _ = fs::remove_dir_all(&backup);
    }

    Ok(InstalledPluginOutcome {
        plugin_id: new_manifest.id.clone(),
        version: new_manifest.version.clone(),
        directory: target_dir,
        was_upgrade,
        auto_enabled,
        requires_enable_consent,
        manifest: new_manifest,
    })
}

fn swap_directory_with_rollback(
    plugins_dir: &Path,
    staged_extract_dir: &Path,
    target_dir: &Path,
    target_exists: bool,
) -> Result<Option<PathBuf>, PluginInstallError> {
    if !target_exists {
        rename_with_retry(staged_extract_dir, target_dir)?;
        return Ok(None);
    }

    let backup_dir = plugins_dir.join(format!("{BACKUP_DIR_PREFIX}{}", Uuid::new_v4()));
    rename_with_retry(target_dir, &backup_dir)?;

    if let Err(install_err) = rename_with_retry(staged_extract_dir, target_dir) {
        // Attempt immediate rollback so the previous working version stays intact.
        if let Err(rollback_err) = rename_with_retry(&backup_dir, target_dir) {
            tracing::error!(
                install_error = %install_err,
                rollback_error = %rollback_err,
                backup = %backup_dir.display(),
                "Failed to roll back plugin directory after swap failure"
            );
            return Err(PluginInstallError::Io(format!(
                "swap failed ({install_err}) and rollback failed ({rollback_err})"
            )));
        }
        return Err(install_err);
    }

    Ok(Some(backup_dir))
}

/// Stops, unregisters, and atomically removes an installed plugin directory by `plugin_id`.
///
/// When `expected_directory` is provided, verifies after rescanning that the active plugin still
/// lives at that exact directory so a stale or duplicate-ID selection can never delete a different
/// copy. Preserves the moved trash directory until the SQLite state deletion commits, restoring
/// the directory on database failure.
pub async fn uninstall_plugin_by_id(
    repository: &PluginRepository,
    supervisor: &ServicePluginSupervisor,
    plugin_id: &str,
    expected_directory: Option<&Path>,
) -> Result<Vec<LocalPlugin>, PluginInstallError> {
    let plugins_dir = repository.plugins_directory();
    let scanned = repository.reload().await;
    let Some(existing) = scanned.iter().find(|p| {
        p.manifest.as_ref().is_some_and(|m| m.id == plugin_id)
            && !matches!(p.problem, Some(PluginProblem::DuplicateId(_)))
    }) else {
        return Err(PluginInstallError::NotInstalled(plugin_id.to_owned()));
    };

    if existing.source == PluginSource::AppBundled {
        return Err(PluginInstallError::AppBundledCannotUninstall(
            plugin_id.to_owned(),
        ));
    }

    let target_dir = existing.directory.clone();
    if let Some(expected) = expected_directory
        && target_dir != expected
    {
        return Err(PluginInstallError::NotInstalled(format!(
            "{plugin_id} at '{}'",
            expected.display()
        )));
    }
    if !is_inside(&target_dir, &plugins_dir) {
        return Err(PluginInstallError::UnsafeArchive(
            "refusing to uninstall directory outside plugins root".to_owned(),
        ));
    }
    let meta = fs::symlink_metadata(&target_dir)
        .map_err(|e| PluginInstallError::Io(format!("stat plugin dir: {e}")))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(PluginInstallError::UnsafeArchive(
            "refusing to uninstall symlink or non-directory".to_owned(),
        ));
    }

    supervisor
        .pause_directory(&target_dir, ShutdownReason::Disabled)
        .await;

    // Move out of live visibility first (atomic on same mount), using the backup prefix so
    // stale-staging cleanup never touches an in-flight rollback copy before SQLite commits.
    let rollback_dir = plugins_dir.join(format!("{BACKUP_DIR_PREFIX}{}", Uuid::new_v4()));
    if let Err(err) = rename_with_retry(&target_dir, &rollback_dir) {
        supervisor.resume_directory(&target_dir).await;
        return Err(err);
    }

    if let Err(err) = repository.delete_plugin_state(plugin_id).await {
        tracing::warn!(%err, plugin_id, "Failed to remove SQLite state for uninstalled plugin; restoring directory");
        if let Err(restore_err) = rename_with_retry(&rollback_dir, &target_dir) {
            tracing::error!(
                %restore_err,
                backup = %rollback_dir.display(),
                "Failed to restore plugin directory after SQLite uninstall failure"
            );
        }
        let _ = repository.reload().await;
        supervisor.resume_directory(&target_dir).await;
        return Err(PluginInstallError::Io(err));
    }

    let _ = fs::remove_dir_all(&rollback_dir);
    let updated = repository.reload().await;
    supervisor.resume_directory(&target_dir).await;
    Ok(updated)
}

fn rename_with_retry(from: &Path, to: &Path) -> Result<(), PluginInstallError> {
    // On Windows, AV scanners or recently terminated processes can briefly hold handles (~100-300ms).
    let delays_ms = [0u64, 50, 100, 200, 300, 500];
    let mut last_err = None;
    for delay in delays_ms {
        if delay > 0 {
            std::thread::sleep(Duration::from_millis(delay));
        }
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(err) => {
                let retryable = matches!(
                    err.kind(),
                    io::ErrorKind::PermissionDenied | io::ErrorKind::ResourceBusy
                );
                last_err = Some(err);
                if !retryable {
                    break;
                }
            }
        }
    }
    let err = last_err.expect("loop ran at least once");
    Err(PluginInstallError::Io(format!(
        "rename '{}' -> '{}': {err}",
        from.display(),
        to.display()
    )))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crosspaste_core::platform::Platform;
    use crosspaste_storage::Database;
    use crosspaste_storage::path::UserDataPathProvider;
    use crosspaste_storage::plugin::PluginStateDao;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    use super::*;
    use crate::catalog::{ReleaseArtifact, ReleaseManifest, sha256_hex};
    use crate::session::PluginSessionRegistry;

    fn test_env(os: &str, arch: &str, app_ver: &str) -> PluginEnvironment {
        PluginEnvironment::desktop_default(
            Platform {
                name: os.to_owned(),
                arch: arch.to_owned(),
                bit_mode: 64,
                version: "15".to_owned(),
            },
            app_ver,
        )
    }

    fn build_zip(path: &Path, entries: &[(&str, &[u8], Option<u32>)]) {
        let file = File::create(path).unwrap();
        let mut writer = ZipWriter::new(file);
        for (name, data, mode) in entries {
            let mut opts =
                SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            if let Some(m) = mode {
                opts = opts.unix_permissions(*m);
            }
            writer.start_file(*name, opts).unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap();
    }

    fn build_tar_gz(path: &Path, entries: &[(&str, &[u8], u32)]) {
        let file = File::create(path).unwrap();
        let enc = GzEncoder::new(file, Compression::default());
        let mut builder = tar::Builder::new(enc);
        for (name, data, mode) in entries {
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(*mode);
            header.set_cksum();
            builder.append_data(&mut header, *name, *data).unwrap();
        }
        let enc = builder.into_inner().unwrap();
        enc.finish().unwrap();
    }

    #[test]
    fn verifies_exact_size_and_sha256() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("pkg.zip");
        let payload = b"crossmouse-archive-bytes";
        fs::write(&file, payload).unwrap();
        let sha = sha256_hex(payload);

        assert!(verify_archive_integrity(&file, payload.len() as u64, &sha).is_ok());
        assert!(matches!(
            verify_archive_integrity(&file, payload.len() as u64 + 1, &sha),
            Err(PluginInstallError::SizeMismatch { .. })
        ));
        assert!(matches!(
            verify_archive_integrity(&file, payload.len() as u64, &"0".repeat(64)),
            Err(PluginInstallError::ChecksumMismatch { .. })
        ));
    }

    #[test]
    fn zip_extraction_rejects_traversal_symlinks_duplicates_and_bombs() {
        let dir = tempfile::tempdir().unwrap();

        // 1. Path traversal `../evil`
        let zip_trav = dir.path().join("trav.zip");
        build_zip(&zip_trav, &[("../escape.txt", b"boom", Some(0o644))]);
        let err = extract_archive_safely(
            &zip_trav,
            ArchiveFormat::Zip,
            &dir.path().join("out_trav"),
            PluginArchiveLimits::default(),
        )
        .unwrap_err();
        assert!(matches!(err, PluginInstallError::UnsafeArchive(_)));

        // 2. ZIP symlink (unix mode S_IFLNK = 0o120777)
        let zip_sym = dir.path().join("sym.zip");
        {
            let file = File::create(&zip_sym).unwrap();
            let mut writer = ZipWriter::new(file);
            writer
                .add_symlink("link.txt", "/etc/passwd", SimpleFileOptions::default())
                .unwrap();
            writer.finish().unwrap();
        }
        let err = extract_archive_safely(
            &zip_sym,
            ArchiveFormat::Zip,
            &dir.path().join("out_sym"),
            PluginArchiveLimits::default(),
        )
        .unwrap_err();
        assert!(matches!(err, PluginInstallError::UnsafeArchive(_)));

        // 3. ZIP bomb (highly compressible zeros exceeding cumulative limit)
        let zip_bomb = dir.path().join("bomb.zip");
        let zeros = vec![0u8; 64 * 1024];
        build_zip(&zip_bomb, &[("huge.bin", &zeros, Some(0o644))]);
        let tight = PluginArchiveLimits {
            max_compressed_bytes: 1024 * 1024,
            max_entry_bytes: 16 * 1024,
            max_total_bytes: 16 * 1024,
            max_entries: 16,
            max_path_depth: 8,
        };
        let err = extract_archive_safely(
            &zip_bomb,
            ArchiveFormat::Zip,
            &dir.path().join("out_bomb"),
            tight,
        )
        .unwrap_err();
        assert!(matches!(err, PluginInstallError::ArchiveLimitExceeded(_)));
        assert!(!dir.path().join("out_bomb/huge.bin").exists());
    }

    #[test]
    fn tar_gz_extraction_rejects_symlinks_hardlinks_traversal_and_bombs() {
        let dir = tempfile::tempdir().unwrap();

        // 1. Symlink inside tar.gz
        let tar_sym = dir.path().join("sym.tar.gz");
        {
            let file = File::create(&tar_sym).unwrap();
            let enc = GzEncoder::new(file, Compression::default());
            let mut builder = tar::Builder::new(enc);
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Symlink);
            header.set_size(0);
            header.set_mode(0o777);
            builder
                .append_link(&mut header, "evil-link", "/etc/passwd")
                .unwrap();
            builder.into_inner().unwrap().finish().unwrap();
        }
        let err = extract_archive_safely(
            &tar_sym,
            ArchiveFormat::TarGz,
            &dir.path().join("out_sym"),
            PluginArchiveLimits::default(),
        )
        .unwrap_err();
        assert!(matches!(err, PluginInstallError::UnsafeArchive(_)));

        // 2. Hardlink inside tar.gz
        let tar_hard = dir.path().join("hard.tar.gz");
        {
            let file = File::create(&tar_hard).unwrap();
            let enc = GzEncoder::new(file, Compression::default());
            let mut builder = tar::Builder::new(enc);
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Link);
            header.set_size(0);
            header.set_mode(0o644);
            builder
                .append_link(&mut header, "hard-link", "manifest.json")
                .unwrap();
            builder.into_inner().unwrap().finish().unwrap();
        }
        let err = extract_archive_safely(
            &tar_hard,
            ArchiveFormat::TarGz,
            &dir.path().join("out_hard"),
            PluginArchiveLimits::default(),
        )
        .unwrap_err();
        assert!(matches!(err, PluginInstallError::UnsafeArchive(_)));

        // 3. Valid tar.gz preserves executable bit and strips setuid/world-write on Unix
        let tar_ok = dir.path().join("ok.tar.gz");
        build_tar_gz(
            &tar_ok,
            &[
                ("crossmouse", b"#!/bin/sh\necho ok\n", 0o4777),
                ("manifest.json", b"{}", 0o666),
            ],
        );
        let out_ok = dir.path().join("out_ok");
        let summary = extract_archive_safely(
            &tar_ok,
            ArchiveFormat::TarGz,
            &out_ok,
            PluginArchiveLimits::default(),
        )
        .unwrap();
        assert_eq!(summary.files_extracted, 2);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let bin_mode = fs::metadata(out_ok.join("crossmouse"))
                .unwrap()
                .permissions()
                .mode()
                & 0o7777;
            let cfg_mode = fs::metadata(out_ok.join("manifest.json"))
                .unwrap()
                .permissions()
                .mode()
                & 0o7777;
            assert_eq!(bin_mode, 0o755);
            assert_eq!(cfg_mode, 0o644);
        }
    }

    #[tokio::test]
    async fn atomic_install_upgrade_permission_check_and_uninstall_work_end_to_end() {
        let dir = tempfile::tempdir().unwrap();
        let dao = Arc::new(PluginStateDao::new(Arc::new(
            Database::open_in_memory().unwrap(),
        )));
        let provider = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let env = test_env(Platform::MACOS, "aarch64", "3.0.1");
        let repo = Arc::new(PluginRepository::with_requirement_checker(
            env.clone(),
            dao.clone(),
            provider.clone(),
            Arc::new(|_| Vec::new()),
        ));
        let registry = Arc::new(PluginSessionRegistry::new());
        let supervisor = Arc::new(ServicePluginSupervisor::new(
            repo.clone(),
            registry,
            provider,
        ));

        let make_staged = |version: &str, caps_json: &str| {
            let staging = create_staging_dir(&repo.plugins_directory()).unwrap();
            let extract = staging.join("extract");
            fs::create_dir_all(extract.join("CrossMouse.app/Contents/MacOS")).unwrap();
            fs::write(
                extract.join("CrossMouse.app/Contents/MacOS/crossmouse"),
                b"fake-binary",
            )
            .unwrap();
            let manifest_json = format!(
                r#"{{
                  "id": "com.crosspaste.mouse",
                  "version": "{version}",
                  "minAppVersion": "3.0.1",
                  "name": {{ "en": "CrossMouse" }},
                  "runtime": "service",
                  "capabilities": {caps_json},
                  "platforms": {{
                    "macos": {{
                      "arch": ["arm64", "x64"],
                      "command": ["./CrossMouse.app/Contents/MacOS/crossmouse"]
                    }}
                  }}
                }}"#
            );
            fs::write(extract.join("manifest.json"), &manifest_json).unwrap();
            let release = ReleaseManifest {
                schema_version: 1,
                plugin_id: "com.crosspaste.mouse".to_owned(),
                version: version.to_owned(),
                min_app_version: Some("3.0.1".to_owned()),
                runtime: "service".to_owned(),
                checksums_file: None,
                name: Default::default(),
                description: Default::default(),
                artifacts: vec![ReleaseArtifact {
                    os: "macos".to_owned(),
                    arch: vec!["arm64".to_owned(), "x64".to_owned()],
                    filename: format!("crossmouse-{version}-macos-universal.zip"),
                    archive_format: "zip".to_owned(),
                    size_bytes: 123,
                    sha256: "a".repeat(64),
                    url: None,
                    command: vec!["./CrossMouse.app/Contents/MacOS/crossmouse".to_owned()],
                    signed: true,
                    notarized: true,
                }],
            };
            let parsed =
                validate_extracted_plugin(&extract, &release, &release.artifacts[0], &env).unwrap();
            (staging, extract, parsed)
        };

        // 1. Fresh install -> disabled + requires_enable_consent = true
        let (stage1, extract1, m1) = make_staged("0.1.0", r#"["devices.read","peer.psk"]"#);
        let outcome1 = install_staged_plugin_atomically(&repo, &supervisor, &extract1, m1.clone())
            .await
            .unwrap();
        let _ = fs::remove_dir_all(&stage1);
        assert!(!outcome1.was_upgrade);
        assert!(!outcome1.auto_enabled);
        assert!(outcome1.requires_enable_consent);
        assert_eq!(repo.current_plugins().len(), 1);
        assert!(!repo.current_plugins()[0].enabled);

        // User approves & enables v0.1.0
        let approval1 = PluginEnableApproval::from_manifest(&m1);
        repo.set_enabled(&outcome1.directory, true, Some(&approval1))
            .await;
        assert!(repo.current_plugins()[0].enabled);

        // 2. Upgrade to v0.1.1 with SAME capabilities -> auto_enabled = true, no consent modal
        let (stage2, extract2, m2) = make_staged("0.1.1", r#"["devices.read","peer.psk"]"#);
        let outcome2 = install_staged_plugin_atomically(&repo, &supervisor, &extract2, m2)
            .await
            .unwrap();
        let _ = fs::remove_dir_all(&stage2);
        assert!(outcome2.was_upgrade);
        assert!(outcome2.auto_enabled);
        assert!(!outcome2.requires_enable_consent);
        assert_eq!(
            repo.current_plugins()[0].manifest.as_ref().unwrap().version,
            "0.1.1"
        );
        assert!(repo.current_plugins()[0].enabled);

        // 3. Upgrade to v0.2.0 with EXPANDED capabilities -> disabled + requires_enable_consent = true
        let (stage3, extract3, m3) =
            make_staged("0.2.0", r#"["devices.read","peer.psk","account.read"]"#);
        let outcome3 = install_staged_plugin_atomically(&repo, &supervisor, &extract3, m3)
            .await
            .unwrap();
        let _ = fs::remove_dir_all(&stage3);
        assert!(outcome3.was_upgrade);
        assert!(!outcome3.auto_enabled);
        assert!(outcome3.requires_enable_consent);
        assert!(!repo.current_plugins()[0].enabled);

        // 4. Uninstall -> directory and SQLite state cleanly removed
        let after_uninstall = uninstall_plugin_by_id(
            &repo,
            &supervisor,
            "com.crosspaste.mouse",
            Some(&outcome3.directory),
        )
        .await
        .unwrap();
        assert!(after_uninstall.is_empty());
        assert!(!outcome3.directory.exists());
        assert!(dao.get_all().unwrap().is_empty());
        assert!(dao.get_all_approvals().unwrap().is_empty());
    }

    #[tokio::test]
    async fn fresh_install_refuses_to_overwrite_unrelated_directory() {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(Database::open_in_memory().unwrap());
        let dao = Arc::new(PluginStateDao::new(db));
        let provider = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let env = test_env(Platform::MACOS, "aarch64", "3.0.1");
        let repo = Arc::new(PluginRepository::with_requirement_checker(
            env.clone(),
            dao,
            provider.clone(),
            Arc::new(|_| Vec::new()),
        ));
        let supervisor = Arc::new(ServicePluginSupervisor::new(
            repo.clone(),
            Arc::new(PluginSessionRegistry::new()),
            provider,
        ));

        let plugins_dir = repo.plugins_directory();
        let foreign_dir = plugins_dir.join("com.crosspaste.mouse");
        fs::create_dir_all(&foreign_dir).unwrap();
        let marker = foreign_dir.join("user-notes.txt");
        fs::write(&marker, b"keep-me").unwrap();

        let staging = create_staging_dir(&plugins_dir).unwrap();
        let extract = staging.join("extract");
        fs::create_dir_all(extract.join("CrossMouse.app/Contents/MacOS")).unwrap();
        fs::write(
            extract.join("CrossMouse.app/Contents/MacOS/crossmouse"),
            b"bin",
        )
        .unwrap();
        let manifest_json = r#"{
            "id": "com.crosspaste.mouse",
            "version": "0.1.0",
            "minAppVersion": "3.0.1",
            "name": { "en": "CrossMouse" },
            "runtime": "service",
            "capabilities": ["devices.read"],
            "platforms": { "macos": { "command": ["./CrossMouse.app/Contents/MacOS/crossmouse"] } }
        }"#;
        fs::write(extract.join(MANIFEST_FILE_NAME), manifest_json).unwrap();
        let release = ReleaseManifest {
            schema_version: 1,
            plugin_id: "com.crosspaste.mouse".to_owned(),
            version: "0.1.0".to_owned(),
            min_app_version: Some("3.0.1".to_owned()),
            runtime: "service".to_owned(),
            checksums_file: None,
            name: Default::default(),
            description: Default::default(),
            artifacts: vec![ReleaseArtifact {
                os: "macos".to_owned(),
                arch: vec!["arm64".to_owned(), "x64".to_owned()],
                filename: "crossmouse-0.1.0-macos-universal.zip".to_owned(),
                archive_format: "zip".to_owned(),
                size_bytes: 123,
                sha256: "a".repeat(64),
                url: None,
                command: vec!["./CrossMouse.app/Contents/MacOS/crossmouse".to_owned()],
                signed: true,
                notarized: true,
            }],
        };
        let parsed =
            validate_extracted_plugin(&extract, &release, &release.artifacts[0], &env).unwrap();

        let err = install_staged_plugin_atomically(&repo, &supervisor, &extract, parsed)
            .await
            .unwrap_err();
        assert!(matches!(err, PluginInstallError::Io(_)));
        assert_eq!(fs::read(&marker).unwrap(), b"keep-me");
        let _ = fs::remove_dir_all(&staging);
    }

    #[tokio::test]
    async fn sqlite_failures_roll_back_install_upgrade_and_uninstall_and_reject_mismatched_dir() {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(Database::open_in_memory().unwrap());
        let dao = Arc::new(PluginStateDao::new(db.clone()));
        let provider = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let env = test_env(Platform::MACOS, "aarch64", "3.0.1");
        let repo = Arc::new(PluginRepository::with_requirement_checker(
            env.clone(),
            dao.clone(),
            provider.clone(),
            Arc::new(|_| Vec::new()),
        ));
        let supervisor = Arc::new(ServicePluginSupervisor::new(
            repo.clone(),
            Arc::new(PluginSessionRegistry::new()),
            provider,
        ));
        let plugins_dir = repo.plugins_directory();

        let make_staged = |version: &str| {
            let staging = create_staging_dir(&plugins_dir).unwrap();
            let extract = staging.join("extract");
            fs::create_dir_all(extract.join("CrossMouse.app/Contents/MacOS")).unwrap();
            fs::write(
                extract.join("CrossMouse.app/Contents/MacOS/crossmouse"),
                version.as_bytes(),
            )
            .unwrap();
            let manifest_json = format!(
                r#"{{
                    "id": "com.crosspaste.mouse",
                    "version": "{version}",
                    "minAppVersion": "3.0.1",
                    "name": {{ "en": "CrossMouse" }},
                    "runtime": "service",
                    "capabilities": ["devices.read"],
                    "platforms": {{ "macos": {{ "command": ["./CrossMouse.app/Contents/MacOS/crossmouse"] }} }}
                }}"#
            );
            fs::write(extract.join(MANIFEST_FILE_NAME), manifest_json).unwrap();
            let release = ReleaseManifest {
                schema_version: 1,
                plugin_id: "com.crosspaste.mouse".to_owned(),
                version: version.to_owned(),
                min_app_version: Some("3.0.1".to_owned()),
                runtime: "service".to_owned(),
                checksums_file: None,
                name: Default::default(),
                description: Default::default(),
                artifacts: vec![ReleaseArtifact {
                    os: "macos".to_owned(),
                    arch: vec!["arm64".to_owned(), "x64".to_owned()],
                    filename: format!("crossmouse-{version}-macos-universal.zip"),
                    archive_format: "zip".to_owned(),
                    size_bytes: 123,
                    sha256: "a".repeat(64),
                    url: None,
                    command: vec!["./CrossMouse.app/Contents/MacOS/crossmouse".to_owned()],
                    signed: true,
                    notarized: true,
                }],
            };
            let parsed =
                validate_extracted_plugin(&extract, &release, &release.artifacts[0], &env).unwrap();
            (staging, extract, parsed)
        };

        // Install and enable v0.1.0 cleanly.
        let (s1, e1, m1) = make_staged("0.1.0");
        let out1 = install_staged_plugin_atomically(&repo, &supervisor, &e1, m1.clone())
            .await
            .unwrap();
        let _ = fs::remove_dir_all(&s1);
        let approval1 = PluginEnableApproval::from_manifest(&m1);
        repo.set_enabled(&out1.directory, true, Some(&approval1))
            .await;

        // Inject SQLite failure on PluginStateEntity write -> upgrade to v0.2.0 must restore v0.1.0!
        db.connection()
            .execute_batch(
                "CREATE TRIGGER fail_state_insert BEFORE INSERT ON PluginStateEntity \
                 BEGIN SELECT RAISE(ABORT, 'injected persist failure'); END; \
                 CREATE TRIGGER fail_state_update BEFORE UPDATE ON PluginStateEntity \
                 BEGIN SELECT RAISE(ABORT, 'injected persist failure'); END;",
            )
            .unwrap();

        let (s2, e2, m2) = make_staged("0.2.0");
        let err = install_staged_plugin_atomically(&repo, &supervisor, &e2, m2)
            .await
            .unwrap_err();
        let _ = fs::remove_dir_all(&s2);
        assert!(matches!(err, PluginInstallError::Io(_)));
        let restored = repo.reload().await;
        assert_eq!(restored.len(), 1);
        assert_eq!(restored[0].manifest.as_ref().unwrap().version, "0.1.0");
        assert!(restored[0].enabled);

        db.connection()
            .execute_batch("DROP TRIGGER fail_state_insert; DROP TRIGGER fail_state_update;")
            .unwrap();

        // Duplicate-ID copy in another folder: requesting uninstall with the duplicate's path
        // must NOT remove the primary installation.
        let dup_dir = plugins_dir.join("zzz-crossmouse-dup");
        fs::create_dir_all(dup_dir.join("CrossMouse.app/Contents/MacOS")).unwrap();
        fs::write(
            dup_dir.join("CrossMouse.app/Contents/MacOS/crossmouse"),
            b"dup",
        )
        .unwrap();
        fs::copy(
            out1.directory.join(MANIFEST_FILE_NAME),
            dup_dir.join(MANIFEST_FILE_NAME),
        )
        .unwrap();
        let dup_err =
            uninstall_plugin_by_id(&repo, &supervisor, "com.crosspaste.mouse", Some(&dup_dir))
                .await
                .unwrap_err();
        assert!(matches!(dup_err, PluginInstallError::NotInstalled(_)));
        assert!(out1.directory.is_dir());
        let _ = fs::remove_dir_all(&dup_dir);

        // Inject SQLite failure on PluginStateEntity delete -> uninstall must restore the directory
        // and return Err instead of succeeding with stale DB rows.
        db.connection()
            .execute_batch(
                "CREATE TRIGGER fail_state_delete BEFORE DELETE ON PluginStateEntity \
                 BEGIN SELECT RAISE(ABORT, 'injected delete failure'); END;",
            )
            .unwrap();

        let del_err = uninstall_plugin_by_id(
            &repo,
            &supervisor,
            "com.crosspaste.mouse",
            Some(&out1.directory),
        )
        .await
        .unwrap_err();
        assert!(matches!(del_err, PluginInstallError::Io(_)));
        assert!(out1.directory.is_dir());
        assert_eq!(repo.reload().await.len(), 1);
        assert!(!dao.get_all().unwrap().is_empty());

        db.connection()
            .execute_batch("DROP TRIGGER fail_state_delete;")
            .unwrap();
    }

    #[tokio::test]
    async fn direct_upgrade_from_app_bundled_installs_into_user_dir_and_store_blocks_all_remote_installs()
     {
        let tmp = tempfile::tempdir().unwrap();
        let bundled_dir = tmp.path().join("CrossPaste.app/Contents/Resources/plugins");
        let bundled_mouse = bundled_dir.join("com.crosspaste.mouse");
        fs::create_dir_all(&bundled_mouse).unwrap();
        fs::write(
            bundled_mouse.join(MANIFEST_FILE_NAME),
            r#"{
              "id": "com.crosspaste.mouse",
              "version": "0.1.0",
              "minAppVersion": "3.0.1",
              "name": { "en": "CrossMouse" },
              "runtime": "service",
              "capabilities": ["devices.read"],
              "platforms": { "macos": { "command": ["/bin/sh", "-c", "sleep 60"] } }
            }"#,
        )
        .unwrap();

        let db = Arc::new(Database::open_in_memory().unwrap());
        let dao = Arc::new(PluginStateDao::new(db));
        let paths = Arc::new(UserDataPathProvider::new(tmp.path().to_path_buf()));
        let env = test_env(Platform::MACOS, "arm64", "3.0.1");

        // Store channel refuses staged installs and bundled uninstalls.
        let store_repo = Arc::new(
            PluginRepository::with_requirement_checker(
                env.clone(),
                dao.clone(),
                paths.clone(),
                Arc::new(|_| Vec::new()),
            )
            .with_app_bundled_plugins_dir(Some(bundled_dir.clone()))
            .with_packaging_channel(crate::repository::PackagingChannel::MicrosoftStore),
        );
        let store_sup = Arc::new(ServicePluginSupervisor::new(
            store_repo.clone(),
            Arc::new(PluginSessionRegistry::new()),
            paths.clone(),
        ));
        let stage_store = tmp.path().join("stage-store");
        fs::create_dir_all(&stage_store).unwrap();
        let manifest_v2: PluginManifest = serde_json::from_str(
            r#"{
              "id": "com.crosspaste.mouse",
              "version": "0.2.0",
              "minAppVersion": "3.0.1",
              "name": { "en": "CrossMouse" },
              "runtime": "service",
              "capabilities": ["devices.read"],
              "platforms": { "macos": { "command": ["/bin/sh", "-c", "sleep 60"] } }
            }"#,
        )
        .unwrap();
        assert_eq!(
            install_staged_plugin_atomically(
                &store_repo,
                &store_sup,
                &stage_store,
                manifest_v2.clone()
            )
            .await,
            Err(PluginInstallError::StoreManaged)
        );
        assert_eq!(
            uninstall_plugin_by_id(&store_repo, &store_sup, "com.crosspaste.mouse", None).await,
            Err(PluginInstallError::AppBundledCannotUninstall(
                "com.crosspaste.mouse".to_owned()
            ))
        );

        // Direct channel: enable bundled 0.1.0, then upgrade to 0.2.0 -> lands in user plugins dir,
        // keeps bundled dir untouched, and preserves enabled state because permissions did not expand.
        let direct_repo = Arc::new(
            PluginRepository::with_requirement_checker(
                env,
                dao,
                paths.clone(),
                Arc::new(|_| Vec::new()),
            )
            .with_app_bundled_plugins_dir(Some(bundled_dir.clone())),
        );
        let direct_sup = Arc::new(ServicePluginSupervisor::new(
            direct_repo.clone(),
            Arc::new(PluginSessionRegistry::new()),
            paths,
        ));
        let initial = direct_repo.reload().await;
        assert_eq!(initial.len(), 1);
        assert!(initial[0].is_app_bundled());
        let approval = PluginEnableApproval::from_manifest(initial[0].manifest.as_ref().unwrap());
        direct_repo
            .set_enabled(&bundled_mouse, true, Some(&approval))
            .await;

        let stage_direct = tmp.path().join("stage-direct");
        fs::create_dir_all(&stage_direct).unwrap();
        fs::write(
            stage_direct.join(MANIFEST_FILE_NAME),
            serde_json::to_string(&manifest_v2).unwrap(),
        )
        .unwrap();

        let outcome =
            install_staged_plugin_atomically(&direct_repo, &direct_sup, &stage_direct, manifest_v2)
                .await
                .unwrap();
        assert!(outcome.was_upgrade);
        assert!(outcome.auto_enabled);
        assert!(!outcome.requires_enable_consent);
        assert_eq!(
            outcome.directory,
            direct_repo.plugins_directory().join("com.crosspaste.mouse")
        );
        assert!(
            bundled_mouse.join(MANIFEST_FILE_NAME).is_file(),
            "read-only app-bundled copy must never be mutated"
        );

        let after = direct_repo.current_plugins();
        assert_eq!(after.len(), 1);
        assert!(after[0].is_user_installed());
        assert!(after[0].enabled);
        assert_eq!(
            after[0].manifest.as_ref().map(|m| m.version.as_str()),
            Some("0.2.0")
        );
    }

    #[tokio::test]
    async fn direct_upgrade_reuses_shadowed_custom_user_dir_and_rejects_ambiguous_duplicates() {
        let tmp = tempfile::tempdir().unwrap();
        let bundled_dir = tmp.path().join("bundled");
        let bundled_mouse = bundled_dir.join("com.crosspaste.mouse");
        let user_plugins_dir = tmp.path().join("plugins");
        // Sorts alphabetically before `com.crosspaste.mouse`, which previously caused a newly
        // created `plugins/com.crosspaste.mouse` upgrade directory to become `DuplicateId`.
        let legacy_user_mouse = user_plugins_dir.join("a-mouse");
        fs::create_dir_all(&bundled_mouse).unwrap();
        fs::create_dir_all(&legacy_user_mouse).unwrap();

        let make_manifest = |version: &str| {
            format!(
                r#"{{
                  "id": "com.crosspaste.mouse",
                  "version": "{version}",
                  "minAppVersion": "3.0.1",
                  "name": {{ "en": "CrossMouse" }},
                  "runtime": "service",
                  "capabilities": ["devices.read"],
                  "platforms": {{ "macos": {{ "command": ["/bin/sh", "-c", "sleep 60"] }} }}
                }}"#
            )
        };
        fs::write(
            legacy_user_mouse.join(MANIFEST_FILE_NAME),
            make_manifest("0.1.0"),
        )
        .unwrap();
        fs::write(
            bundled_mouse.join(MANIFEST_FILE_NAME),
            make_manifest("0.2.0"),
        )
        .unwrap();

        let db = Arc::new(Database::open_in_memory().unwrap());
        let dao = Arc::new(PluginStateDao::new(db));
        let paths = Arc::new(UserDataPathProvider::new(tmp.path().to_path_buf()));
        let env = test_env(Platform::MACOS, "arm64", "3.0.1");
        let repo = Arc::new(
            PluginRepository::with_requirement_checker(
                env,
                dao,
                paths.clone(),
                Arc::new(|_| Vec::new()),
            )
            .with_app_bundled_plugins_dir(Some(bundled_dir)),
        );
        let sup = Arc::new(ServicePluginSupervisor::new(
            repo.clone(),
            Arc::new(PluginSessionRegistry::new()),
            paths,
        ));

        // Bundled 0.2.0 shadows `plugins/a-mouse` (0.1.0) and is enabled.
        let initial = repo.reload().await;
        assert_eq!(initial.len(), 1);
        assert!(initial[0].is_app_bundled());
        let approval = PluginEnableApproval::from_manifest(initial[0].manifest.as_ref().unwrap());
        repo.set_enabled(&bundled_mouse, true, Some(&approval))
            .await;

        // Upgrade to 0.3.0 must replace `plugins/a-mouse` in place rather than creating a second
        // `plugins/com.crosspaste.mouse` directory.
        let stage_v3 = tmp.path().join("stage-v3");
        fs::create_dir_all(&stage_v3).unwrap();
        let manifest_v3_json = make_manifest("0.3.0");
        let manifest_v3: PluginManifest = serde_json::from_str(&manifest_v3_json).unwrap();
        fs::write(stage_v3.join(MANIFEST_FILE_NAME), &manifest_v3_json).unwrap();

        let outcome = install_staged_plugin_atomically(&repo, &sup, &stage_v3, manifest_v3)
            .await
            .unwrap();
        assert!(outcome.was_upgrade);
        assert!(outcome.auto_enabled);
        assert_eq!(outcome.directory, legacy_user_mouse);
        assert!(
            !user_plugins_dir.join("com.crosspaste.mouse").exists(),
            "must not create a second user directory alongside the reused custom directory"
        );

        let after = repo.current_plugins();
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].directory, legacy_user_mouse);
        assert!(after[0].is_user_installed());
        assert!(after[0].problem.is_none());
        assert!(after[0].enabled);
        assert!(after[0].is_runnable());
        assert_eq!(
            after[0].manifest.as_ref().map(|m| m.version.as_str()),
            Some("0.3.0")
        );

        // If two user directories already declare the same id, upgrading must abort cleanly before
        // swapping files or modifying persisted state.
        let second_user_mouse = user_plugins_dir.join("b-mouse");
        fs::create_dir_all(&second_user_mouse).unwrap();
        fs::write(
            second_user_mouse.join(MANIFEST_FILE_NAME),
            make_manifest("0.1.5"),
        )
        .unwrap();
        let stage_v4 = tmp.path().join("stage-v4");
        fs::create_dir_all(&stage_v4).unwrap();
        let manifest_v4_json = make_manifest("0.4.0");
        let manifest_v4: PluginManifest = serde_json::from_str(&manifest_v4_json).unwrap();
        fs::write(stage_v4.join(MANIFEST_FILE_NAME), &manifest_v4_json).unwrap();

        let err = install_staged_plugin_atomically(&repo, &sup, &stage_v4, manifest_v4)
            .await
            .expect_err("ambiguous duplicate user directories must abort upgrade");
        assert!(matches!(err, PluginInstallError::Io(_)));
        assert_eq!(
            fs::read_to_string(legacy_user_mouse.join(MANIFEST_FILE_NAME)).unwrap(),
            manifest_v3_json
        );
    }
}
