//! Wire models, restricted state/report files, account fingerprinting, allowed-origin resolution,
//! and standard Chrome Native Messaging 4-byte LE length-prefixed JSON stdio framing.
//!
//! Shared DTOs and framing helpers live in `crosspaste_cli_protocol::native_messaging` so the
//! thin `crosspaste-cli --no-default-features` binary stays free of `crosspaste-app`.

use std::collections::HashSet;
use std::fmt::Write as _;
#[cfg(not(windows))]
use std::fs;
use std::io;
#[cfg(not(windows))]
use std::io::Write as _;
use std::path::Path;

pub use crosspaste_cli_protocol::native_messaging::{
    DEV_EXTENSION_STATUS_DIR_NAME, DEV_STATE_FILE_NAME, EXTENSION_STATUS_DIR_NAME,
    EXTENSION_STATUS_TYPE, ExtensionStatusFrame, ExtensionStatusReport, HOST_STATUS_RUNNING,
    MAX_INBOUND_FRAME_BYTES, MAX_OUTBOUND_FRAME_BYTES, NativeHostState, NativeHostStatusMessage,
    STATE_FILE_NAME, encode_native_message, extension_status_report_path, normalize_extension_id,
    parse_chrome_origin_extension_id, read_extension_status_report, read_native_host_state,
    read_native_message, write_native_message,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::account::{CloudSessionSnapshot, CloudSessionState};

/// Native Messaging Host identifier registered with Chromium-family browsers.
pub const HOST_NAME: &str = "com.crosspaste.desktop";
/// Manifest filename expected by Chrome / Chromium / Edge / Brave / Arc.
pub const MANIFEST_FILE_NAME: &str = "com.crosspaste.desktop.json";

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

/// Same-machine desktop + browser extension cloud-sync conflict observed by the desktop host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionConflictEvent {
    pub extension_id: Option<String>,
    pub account_fingerprint: Option<String>,
    pub reported_at_ms: i64,
}

/// Builds a [`NativeHostState`] snapshot from the current process ID, reactive
/// [`CloudSessionSnapshot`], and `config.sync.enable_cloud_sync`.
pub fn native_host_state_from_runtime(
    pid: u32,
    session: &CloudSessionSnapshot,
    config_cloud_sync_enabled: bool,
) -> NativeHostState {
    let (cloud_signed_in, account_fingerprint) = match &session.state {
        CloudSessionState::SignedIn { account_id, .. } => {
            (true, compute_account_fingerprint(account_id))
        }
        CloudSessionState::SignedOut => (false, None),
    };
    let cloud_sync_enabled =
        cloud_signed_in && session.entitlement.has_cloud() && config_cloud_sync_enabled;
    NativeHostState {
        pid,
        status: HOST_STATUS_RUNNING.to_owned(),
        cloud_signed_in,
        cloud_sync_enabled,
        account_fingerprint,
    }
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
