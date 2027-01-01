//! Wire models, restricted state/report files, account fingerprinting, allowed-origin resolution,
//! and standard Chrome Native Messaging 4-byte LE length-prefixed JSON stdio framing.

use std::collections::HashSet;
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::account::{CloudSessionSnapshot, CloudSessionState};

/// Native Messaging Host identifier registered with Chromium-family browsers.
pub const HOST_NAME: &str = "com.crosspaste.desktop";
/// Manifest filename expected by Chrome / Chromium / Edge / Brave / Arc.
pub const MANIFEST_FILE_NAME: &str = "com.crosspaste.desktop.json";

/// Restricted-permission non-sensitive state file written by the running desktop app.
pub const STATE_FILE_NAME: &str = "native-host-state.json";
/// Secondary dev-build mirror written into the installed default user-data dir (mirrors
/// `cli-endpoint.dev.json`) so a Chrome-launched bridge discovers a debug `.dev-data` app.
pub const DEV_STATE_FILE_NAME: &str = "native-host-state.dev.json";

/// Per-bridge-process status directory where each connected bridge writes `<bridge_pid>.json`
/// when the extension sends `{ "type": "extension_status", ... }` frames, avoiding collisions
/// across multiple browsers or profiles.
pub const EXTENSION_STATUS_DIR_NAME: &str = "native-host-extension-status";
/// Dev-build counterpart alongside [`DEV_STATE_FILE_NAME`].
pub const DEV_EXTENSION_STATUS_DIR_NAME: &str = "native-host-extension-status.dev";

/// Builds the per-bridge report file path (`<dir>/<bridge_pid>.json`).
pub fn extension_status_report_path(report_dir: &Path, bridge_pid: u32) -> PathBuf {
    report_dir.join(format!("{bridge_pid}.json"))
}

/// Official Chrome Web Store extension IDs allowed to connect to `com.crosspaste.desktop`
/// (ported from legacy Kotlin `native-messaging.properties`).
pub const DEFAULT_CHROME_EXTENSION_IDS: &[&str] = &[
    "aajpcfbdbnaidaaljamjpmmjcfebhmlh",
    "nhgceglolckclkadihbcjgnbdlfbkkal",
];

/// Comma-separated development extension IDs appended to `allowed_origins` for local unpacked
/// extension integration testing.
pub const DEV_CHROME_EXTENSION_IDS_ENV: &str = "CROSSPASTE_DEV_CHROME_EXTENSION_IDS";

/// Environment variable that disables browser manifest / HKCU registry writes when set to
/// `1`, `true`, or `yes` (intended for automated Release FFI / packaging smoke tests).
pub const DISABLE_NATIVE_MESSAGING_REGISTRATION_ENV: &str =
    "CROSSPASTE_DISABLE_NATIVE_MESSAGING_HOST_REGISTRATION";

/// Domain-separation prefix for deriving the non-sensitive `accountFingerprint` from `accountId`.
pub const ACCOUNT_FINGERPRINT_PREFIX: &str = "crosspaste-host-match:";
const ACCOUNT_FINGERPRINT_BYTES: usize = 8; // 16 lowercase hex chars

/// Status value advertised while the desktop process is running.
pub const HOST_STATUS_RUNNING: &str = "running";
/// Inbound extension message type reporting local extension cloud-sync state.
pub const EXTENSION_STATUS_TYPE: &str = "extension_status";

/// Defensive cap for inbound extension->host frames read from stdin (64 KiB).
pub const MAX_INBOUND_FRAME_BYTES: usize = 64 * 1024;
/// Chrome Native Messaging specification ceiling for host->extension frames (1 MiB).
pub const MAX_OUTBOUND_FRAME_BYTES: usize = 1024 * 1024;

/// Chrome Native Messaging Host manifest JSON (`com.crosspaste.desktop.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NativeMessagingManifest {
    pub name: String,
    pub description: String,
    pub path: String,
    #[serde(rename = "type")]
    pub host_type: String,
    pub allowed_origins: Vec<String>,
}

/// Non-sensitive runtime state written to `<user_dir>/native-host-state.json`.
///
/// Strictly omits JWTs, emails, raw `accountId`, and cryptographic keys.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeHostState {
    pub pid: u32,
    pub status: String,
    pub cloud_signed_in: bool,
    pub cloud_sync_enabled: bool,
    #[serde(default)]
    pub account_fingerprint: Option<String>,
}

impl NativeHostState {
    /// Builds a [`NativeHostState`] snapshot from the current process ID, reactive
    /// [`CloudSessionSnapshot`], and `config.sync.enable_cloud_sync`.
    pub fn from_runtime(
        pid: u32,
        session: &CloudSessionSnapshot,
        config_cloud_sync_enabled: bool,
    ) -> Self {
        let (cloud_signed_in, account_fingerprint) = match &session.state {
            CloudSessionState::SignedIn { account_id, .. } => {
                (true, compute_account_fingerprint(account_id))
            }
            CloudSessionState::SignedOut => (false, None),
        };
        let cloud_sync_enabled =
            cloud_signed_in && session.entitlement.has_cloud() && config_cloud_sync_enabled;
        Self {
            pid,
            status: HOST_STATUS_RUNNING.to_owned(),
            cloud_signed_in,
            cloud_sync_enabled,
            account_fingerprint,
        }
    }

    pub fn is_running_status(&self) -> bool {
        self.status == HOST_STATUS_RUNNING
    }

    pub fn to_status_message(&self) -> NativeHostStatusMessage {
        NativeHostStatusMessage {
            status: self.status.clone(),
            cloud_signed_in: self.cloud_signed_in,
            cloud_sync_enabled: self.cloud_sync_enabled,
            account_fingerprint: self.account_fingerprint.clone(),
        }
    }
}

/// JSON payload pushed over stdout from the native bridge to the Chrome extension.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeHostStatusMessage {
    pub status: String,
    pub cloud_signed_in: bool,
    pub cloud_sync_enabled: bool,
    #[serde(default)]
    pub account_fingerprint: Option<String>,
}

/// Inbound JSON frame sent by the Chrome extension over stdin to the native bridge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionStatusFrame {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub cloud_sync_enabled: bool,
    #[serde(default)]
    pub cloud_signed_in: Option<bool>,
    #[serde(default)]
    pub account_fingerprint: Option<String>,
    #[serde(default)]
    pub extension_id: Option<String>,
}

impl ExtensionStatusFrame {
    pub fn is_extension_status(&self) -> bool {
        self.kind == EXTENSION_STATUS_TYPE
    }
}

/// Restricted-permission report persisted by the bridge when the extension reports its status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionStatusReport {
    pub bridge_pid: u32,
    #[serde(default)]
    pub extension_id: Option<String>,
    pub cloud_sync_enabled: bool,
    #[serde(default)]
    pub cloud_signed_in: Option<bool>,
    #[serde(default)]
    pub account_fingerprint: Option<String>,
    pub reported_at_ms: i64,
}

/// Same-machine desktop + browser extension cloud-sync conflict observed by the desktop host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionConflictEvent {
    pub extension_id: Option<String>,
    pub account_fingerprint: Option<String>,
    pub reported_at_ms: i64,
}

/// Computes `SHA-256("crosspaste-host-match:" || accountId)` truncated to the first 16 lowercase
/// hex characters. Returns `None` for blank account IDs.
pub fn compute_account_fingerprint(account_id: &str) -> Option<String> {
    let trimmed = account_id.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut hasher = Sha256::new();
    hasher.update(ACCOUNT_FINGERPRINT_PREFIX.as_bytes());
    hasher.update(trimmed.as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(ACCOUNT_FINGERPRINT_BYTES * 2);
    for byte in &digest[..ACCOUNT_FINGERPRINT_BYTES] {
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Some(hex)
}

/// Validates and normalizes a Chrome extension ID (32 lowercase ASCII chars in `'a'..='p'`).
///
/// Accepts either a bare ID or a `chrome-extension://<id>/` origin string.
pub fn normalize_extension_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix("chrome-extension://")
        .unwrap_or(trimmed)
        .trim_end_matches('/');
    if stripped.len() != 32 {
        return None;
    }
    let lower = stripped.to_ascii_lowercase();
    if lower.bytes().all(|b| (b'a'..=b'p').contains(&b)) {
        Some(lower)
    } else {
        None
    }
}

/// Parses a `chrome-extension://<id>/` browser argv origin into its validated 32-char extension ID.
pub fn parse_chrome_origin_extension_id(arg: &str) -> Option<String> {
    let trimmed = arg.trim();
    let rest = trimmed.strip_prefix("chrome-extension://")?;
    let id = rest.strip_suffix('/')?;
    normalize_extension_id(id)
}

/// Resolves the ordered, deduplicated list of allowed Chrome extension IDs:
/// always includes [`DEFAULT_CHROME_EXTENSION_IDS`], followed by any valid comma-separated IDs
/// supplied via `dev_env` (`CROSSPASTE_DEV_CHROME_EXTENSION_IDS`).
pub fn resolve_allowed_extension_ids(dev_env: Option<&str>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut result = Vec::new();

    for &id in DEFAULT_CHROME_EXTENSION_IDS {
        if let Some(normalized) = normalize_extension_id(id)
            && seen.insert(normalized.clone())
        {
            result.push(normalized);
        }
    }

    if let Some(raw) = dev_env {
        for part in raw.split(',') {
            if let Some(normalized) = normalize_extension_id(part) {
                if seen.insert(normalized.clone()) {
                    result.push(normalized);
                }
            } else if !part.trim().is_empty() {
                tracing::warn!(
                    env = DEV_CHROME_EXTENSION_IDS_ENV,
                    entry = part.trim(),
                    "Ignoring invalid Chrome extension ID in environment variable"
                );
            }
        }
    }

    result
}

/// Builds a typed [`NativeMessagingManifest`].
pub fn build_manifest(extension_ids: &[String], host_path: &str) -> NativeMessagingManifest {
    NativeMessagingManifest {
        name: HOST_NAME.to_owned(),
        description: "CrossPaste Desktop Native Messaging Host".to_owned(),
        path: host_path.to_owned(),
        host_type: "stdio".to_owned(),
        allowed_origins: extension_ids
            .iter()
            .map(|id| format!("chrome-extension://{id}/"))
            .collect(),
    }
}

/// Serializes the Native Messaging Host manifest JSON with proper backslash escaping on Windows
/// (`serde_json` guarantees `\\` escaping for `\` and valid UTF-8 for non-ASCII paths).
pub fn build_manifest_json(
    extension_ids: &[String],
    host_path: &str,
) -> Result<String, serde_json::Error> {
    let manifest = build_manifest(extension_ids, host_path);
    serde_json::to_string_pretty(&manifest)
}

/// Encodes `value` into a Chrome Native Messaging 4-byte little-endian length-prefixed JSON frame.
pub fn encode_native_message<T: Serialize>(value: &T) -> io::Result<Vec<u8>> {
    let payload =
        serde_json::to_vec(value).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    if payload.len() > MAX_OUTBOUND_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "native messaging frame exceeds {MAX_OUTBOUND_FRAME_BYTES} bytes ({})",
                payload.len()
            ),
        ));
    }
    let len = u32::try_from(payload.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "frame length overflow"))?;
    let mut frame = Vec::with_capacity(4 + payload.len());
    frame.extend_from_slice(&len.to_le_bytes());
    frame.extend_from_slice(&payload);
    Ok(frame)
}

/// Writes and flushes one 4-byte LE length-prefixed JSON frame to `writer`.
pub fn write_native_message<W: Write, T: Serialize>(writer: &mut W, value: &T) -> io::Result<()> {
    let frame = encode_native_message(value)?;
    writer.write_all(&frame)?;
    writer.flush()
}

/// Reads one 4-byte LE length-prefixed message frame from `reader`.
///
/// Returns `Ok(None)` on clean EOF before the 4-byte header begins, and `Err(InvalidData)` on
/// truncated headers/bodies, zero-length frames, or frames exceeding [`MAX_INBOUND_FRAME_BYTES`].
pub fn read_native_message<R: Read>(reader: &mut R) -> io::Result<Option<Vec<u8>>> {
    let mut header = [0u8; 4];
    let mut read_so_far = 0usize;
    while read_so_far < header.len() {
        match reader.read(&mut header[read_so_far..]) {
            Ok(0) => {
                if read_so_far == 0 {
                    return Ok(None);
                }
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "truncated native messaging length header",
                ));
            }
            Ok(n) => read_so_far += n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }

    let len = u32::from_le_bytes(header) as usize;
    if len == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "empty native messaging frame",
        ));
    }
    if len > MAX_INBOUND_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "inbound native messaging frame exceeds {MAX_INBOUND_FRAME_BYTES} bytes ({len})"
            ),
        ));
    }

    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload)?;
    Ok(Some(payload))
}

/// Evaluates whether a live desktop state and a live extension status report indicate a
/// same-machine dual cloud-sync conflict.
pub fn evaluate_extension_conflict(
    desktop: &NativeHostState,
    report: &ExtensionStatusReport,
) -> Option<ExtensionConflictEvent> {
    if !desktop.cloud_sync_enabled || !report.cloud_sync_enabled {
        return None;
    }
    if let (Some(desk_fp), Some(ext_fp)) = (
        desktop.account_fingerprint.as_deref(),
        report.account_fingerprint.as_deref(),
    ) && !desk_fp.eq_ignore_ascii_case(ext_fp)
    {
        return None;
    }
    Some(ExtensionConflictEvent {
        extension_id: report.extension_id.clone(),
        account_fingerprint: report
            .account_fingerprint
            .clone()
            .or_else(|| desktop.account_fingerprint.clone()),
        reported_at_ms: report.reported_at_ms,
    })
}

/// Reads and parses a [`NativeHostState`] file if present and valid.
///
/// Retries briefly on transient non-`NotFound` I/O errors (such as brief Windows rename sharing
/// contention) so an atomic update never looks like a clean shutdown.
pub fn read_native_host_state(path: &Path) -> Option<NativeHostState> {
    read_json_with_transient_retry(path)
}

/// Reads and parses an [`ExtensionStatusReport`] file if present and valid.
pub fn read_extension_status_report(path: &Path) -> Option<ExtensionStatusReport> {
    read_json_with_transient_retry(path)
}

fn read_json_with_transient_retry<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    for attempt in 0..3 {
        match fs::read_to_string(path) {
            Ok(raw) => return serde_json::from_str::<T>(&raw).ok(),
            Err(err) if err.kind() == io::ErrorKind::NotFound => return None,
            Err(_) if attempt < 2 => {
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
            Err(_) => return None,
        }
    }
    None
}

/// Atomically writes `value` as JSON with owner-restricted permissions (`0o600` on Unix;
/// protected user-SID DACL on Windows NTFS with safe non-ACL fallback).
pub fn write_restricted_json_atomic<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let encoded = serde_json::to_string_pretty(value)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    write_restricted_bytes_atomic(path, encoded.as_bytes())
}

#[cfg(not(windows))]
fn write_restricted_bytes_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "state path has no parent"))?;
    fs::create_dir_all(parent)?;

    let prefix = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("native-host");
    let mut temp = tempfile::Builder::new()
        .prefix(prefix)
        .suffix(".tmp")
        .tempfile_in(parent)?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        temp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
    }

    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(windows)]
fn write_restricted_bytes_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "state path has no parent"))?;
    let prefix = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("native-host");
    let tmp_path = parent.join(format!(
        "{prefix}.{}.{}.tmp",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    match crosspaste_platform::os_fs::write_owner_only_atomic(path, &tmp_path, bytes) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
            // Non-ACL volumes (e.g. FAT32/exFAT) still allow writing this strictly non-sensitive
            // state file atomically via OneFilePersist.
            tracing::debug!(
                path = %path.display(),
                %err,
                "Falling back to standard atomic write for non-sensitive native host file"
            );
            crate::persist::OneFilePersist::new(path.to_path_buf()).save_bytes(bytes)
        }
        Err(err) => Err(err),
    }
}
