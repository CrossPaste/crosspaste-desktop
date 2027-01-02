//! Shared Chrome Native Messaging Host wire DTOs, file/path constants, extension ID validation,
//! and 4-byte little-endian length-prefixed JSON stdio framing.
//!
//! Kept free of heavy runtime, crypto, or database dependencies so `crosspaste-cli` builds thin
//! (`--no-default-features`) without depending on `crosspaste-app`.

use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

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

/// Status value advertised while the desktop process is running.
pub const HOST_STATUS_RUNNING: &str = "running";
/// Inbound extension message type reporting local extension cloud-sync state.
pub const EXTENSION_STATUS_TYPE: &str = "extension_status";

/// Defensive cap for inbound extension->host frames read from stdin (64 KiB).
pub const MAX_INBOUND_FRAME_BYTES: usize = 64 * 1024;
/// Chrome Native Messaging specification ceiling for host->extension frames (1 MiB).
pub const MAX_OUTBOUND_FRAME_BYTES: usize = 1024 * 1024;

/// Builds the per-bridge report file path (`<dir>/<bridge_pid>.json`).
pub fn extension_status_report_path(report_dir: &Path, bridge_pid: u32) -> PathBuf {
    report_dir.join(format!("{bridge_pid}.json"))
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
