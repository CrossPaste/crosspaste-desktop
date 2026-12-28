//! Official plugin catalog and `release-manifest.json` schema, validation, platform/arch
//! matching, `SHA256SUMS.txt` cross-verification, and safe download URL resolution.

use std::collections::HashMap;
use std::fmt;

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use url::Url;

use crate::compatibility::{
    PluginEnvironment, PluginProblem, RUNTIME_PROCESS, RUNTIME_SERVICE, check_min_app_version,
    is_valid_plugin_id, normalize_plugin_arch, parse_lenient_semver, plugin_platform_key,
};

/// Current supported `release-manifest.json` schema version.
pub const RELEASE_MANIFEST_SCHEMA_VERSION: u32 = 1;
/// Current supported official `catalog.json` schema version.
pub const CATALOG_SCHEMA_VERSION: u32 = 1;

/// Official CrossMouse plugin identifier.
pub const OFFICIAL_CROSSMOUSE_PLUGIN_ID: &str = "com.crosspaste.mouse";
/// Default production `release-manifest.json` URL for CrossMouse.
pub const OFFICIAL_CROSSMOUSE_MANIFEST_URL: &str =
    "https://oss.crosspaste.com/plugins/com.crosspaste.mouse/latest/release-manifest.json";

/// Environment variable overriding the official plugin catalog or release-manifest URL
/// (accepts either a `catalog.json` index or a direct `release-manifest.json` document).
pub const PLUGIN_CATALOG_URL_ENV: &str = "CROSSPASTE_PLUGIN_CATALOG_URL";
/// Environment variable overriding the CrossMouse `release-manifest.json` URL directly.
pub const CROSSMOUSE_MANIFEST_URL_ENV: &str = "CROSSPASTE_CROSSMOUSE_MANIFEST_URL";

/// Maximum accepted byte length of a remote `release-manifest.json` or `catalog.json` document (1 MiB).
pub const MAX_PLUGIN_MANIFEST_BYTES: usize = 1024 * 1024;
/// Maximum accepted byte length of a remote `SHA256SUMS.txt` document (1 MiB).
pub const MAX_PLUGIN_CHECKSUMS_BYTES: usize = 1024 * 1024;
/// Maximum accepted compressed archive byte length declared in a release manifest (256 MiB).
pub const MAX_PLUGIN_ARCHIVE_BYTES: u64 = 256 * 1024 * 1024;

/// Supported release archive container formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ArchiveFormat {
    Zip,
    TarGz,
}

impl ArchiveFormat {
    pub fn from_wire_name(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "zip" => Some(Self::Zip),
            "tar.gz" | "tgz" => Some(Self::TarGz),
            _ => None,
        }
    }

    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::Zip => "zip",
            Self::TarGz => "tar.gz",
        }
    }
}

/// Errors produced while parsing, validating, or resolving an official plugin catalog/manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CatalogError {
    InvalidJson(String),
    UnsupportedSchemaVersion(u32),
    InvalidManifest(String),
    InvalidUrl(String),
    ChecksumsMismatch(String),
}

impl fmt::Display for CatalogError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidJson(msg) => write!(f, "invalid catalog JSON: {msg}"),
            Self::UnsupportedSchemaVersion(v) => {
                write!(f, "unsupported plugin catalog schemaVersion: {v}")
            }
            Self::InvalidManifest(msg) => write!(f, "invalid release manifest: {msg}"),
            Self::InvalidUrl(msg) => write!(f, "invalid plugin download URL: {msg}"),
            Self::ChecksumsMismatch(msg) => write!(f, "checksums verification failed: {msg}"),
        }
    }
}

impl std::error::Error for CatalogError {}

/// One downloadable platform/arch archive inside `release-manifest.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseArtifact {
    pub os: String,
    #[serde(default)]
    pub arch: Vec<String>,
    pub filename: String,
    pub archive_format: String,
    pub size_bytes: u64,
    pub sha256: String,
    /// Optional explicit download URL override (absolute HTTPS or relative to manifest URL).
    /// When omitted, the download URL is resolved from `filename` relative to the manifest URL.
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub command: Vec<String>,
    #[serde(default)]
    pub signed: bool,
    #[serde(default)]
    pub notarized: bool,
}

impl ReleaseArtifact {
    pub fn parsed_format(&self) -> Option<ArchiveFormat> {
        ArchiveFormat::from_wire_name(&self.archive_format)
    }

    pub fn normalized_sha256(&self) -> String {
        self.sha256.trim().to_ascii_lowercase()
    }
}

/// Standard `release-manifest.json` (`schemaVersion: 1`) published alongside official plugin releases.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseManifest {
    pub schema_version: u32,
    pub plugin_id: String,
    pub version: String,
    #[serde(default)]
    pub min_app_version: Option<String>,
    pub runtime: String,
    #[serde(default)]
    pub checksums_file: Option<String>,
    #[serde(default)]
    pub name: IndexMap<String, String>,
    #[serde(default)]
    pub description: IndexMap<String, String>,
    pub artifacts: Vec<ReleaseArtifact>,
}

/// Forward-compatible multi-plugin official catalog index (`catalog.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginCatalogIndex {
    pub schema_version: u32,
    pub plugins: Vec<PluginCatalogEntry>,
}

/// One entry in [`PluginCatalogIndex`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginCatalogEntry {
    pub plugin_id: String,
    #[serde(default)]
    pub manifest_url: Option<String>,
    #[serde(default)]
    pub latest_manifest: Option<ReleaseManifest>,
    #[serde(default)]
    pub name: IndexMap<String, String>,
    #[serde(default)]
    pub description: IndexMap<String, String>,
}

/// Result of parsing a remote catalog endpoint that may serve either a single plugin
/// `release-manifest.json` or a multi-plugin `catalog.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedCatalogDocument {
    SingleManifest(Box<ReleaseManifest>),
    CatalogIndex(PluginCatalogIndex),
}

/// A validated artifact matched to the current host [`PluginEnvironment`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchedReleaseArtifact {
    pub artifact: ReleaseArtifact,
    pub format: ArchiveFormat,
    pub download_url: String,
    pub checksums_url: Option<String>,
}

/// Resolves the effective official plugin catalog / CrossMouse manifest URL, honoring
/// `CROSSPASTE_PLUGIN_CATALOG_URL` and `CROSSPASTE_CROSSMOUSE_MANIFEST_URL`.
pub fn resolve_official_catalog_url() -> String {
    for key in [PLUGIN_CATALOG_URL_ENV, CROSSMOUSE_MANIFEST_URL_ENV] {
        if let Ok(raw) = std::env::var(key) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                return trimmed.to_owned();
            }
        }
    }
    OFFICIAL_CROSSMOUSE_MANIFEST_URL.to_owned()
}

/// Parses either a single `release-manifest.json` or a multi-plugin `catalog.json` document
/// and validates its schema.
pub fn parse_catalog_document(body: &str) -> Result<ParsedCatalogDocument, CatalogError> {
    if body.len() > MAX_PLUGIN_MANIFEST_BYTES {
        return Err(CatalogError::InvalidManifest(format!(
            "manifest exceeds maximum size of {MAX_PLUGIN_MANIFEST_BYTES} bytes"
        )));
    }
    let value: serde_json::Value =
        serde_json::from_str(body).map_err(|e| CatalogError::InvalidJson(e.to_string()))?;
    let Some(obj) = value.as_object() else {
        return Err(CatalogError::InvalidManifest(
            "root document must be a JSON object".to_owned(),
        ));
    };

    if obj.contains_key("plugins") {
        let index: PluginCatalogIndex =
            serde_json::from_value(value).map_err(|e| CatalogError::InvalidJson(e.to_string()))?;
        validate_catalog_index(&index)?;
        Ok(ParsedCatalogDocument::CatalogIndex(index))
    } else {
        let manifest: ReleaseManifest =
            serde_json::from_value(value).map_err(|e| CatalogError::InvalidJson(e.to_string()))?;
        validate_release_manifest(&manifest)?;
        Ok(ParsedCatalogDocument::SingleManifest(Box::new(manifest)))
    }
}

/// Validates a multi-plugin [`PluginCatalogIndex`].
pub fn validate_catalog_index(index: &PluginCatalogIndex) -> Result<(), CatalogError> {
    if index.schema_version != CATALOG_SCHEMA_VERSION {
        return Err(CatalogError::UnsupportedSchemaVersion(index.schema_version));
    }
    if index.plugins.is_empty() {
        return Err(CatalogError::InvalidManifest(
            "catalog plugins array must not be empty".to_owned(),
        ));
    }
    for entry in &index.plugins {
        if !is_valid_plugin_id(&entry.plugin_id) {
            return Err(CatalogError::InvalidManifest(format!(
                "invalid pluginId in catalog: {}",
                entry.plugin_id
            )));
        }
        if entry.manifest_url.is_none() && entry.latest_manifest.is_none() {
            return Err(CatalogError::InvalidManifest(format!(
                "catalog entry '{}' must specify manifestUrl or latestManifest",
                entry.plugin_id
            )));
        }
        if let Some(inline) = &entry.latest_manifest {
            validate_release_manifest(inline)?;
            if inline.plugin_id != entry.plugin_id {
                return Err(CatalogError::InvalidManifest(format!(
                    "catalog entry pluginId '{}' disagrees with inline manifest '{}'",
                    entry.plugin_id, inline.plugin_id
                )));
            }
        }
    }
    Ok(())
}

/// Validates a [`ReleaseManifest`] against schema v1 and security invariants.
pub fn validate_release_manifest(manifest: &ReleaseManifest) -> Result<(), CatalogError> {
    if manifest.schema_version != RELEASE_MANIFEST_SCHEMA_VERSION {
        return Err(CatalogError::UnsupportedSchemaVersion(
            manifest.schema_version,
        ));
    }
    if !is_valid_plugin_id(&manifest.plugin_id) {
        return Err(CatalogError::InvalidManifest(format!(
            "invalid pluginId: {}",
            manifest.plugin_id
        )));
    }
    if parse_lenient_semver(&manifest.version).is_none() {
        return Err(CatalogError::InvalidManifest(format!(
            "invalid version: {}",
            manifest.version
        )));
    }
    if let Some(min_app) = &manifest.min_app_version
        && parse_lenient_semver(min_app).is_none()
    {
        return Err(CatalogError::InvalidManifest(format!(
            "invalid minAppVersion: {min_app}"
        )));
    }
    if manifest.runtime != RUNTIME_PROCESS && manifest.runtime != RUNTIME_SERVICE {
        return Err(CatalogError::InvalidManifest(format!(
            "unsupported runtime: {}",
            manifest.runtime
        )));
    }
    if let Some(checksums_file) = &manifest.checksums_file
        && !is_safe_single_filename(checksums_file)
    {
        return Err(CatalogError::InvalidManifest(format!(
            "invalid checksumsFile: {checksums_file}"
        )));
    }
    if manifest.artifacts.is_empty() {
        return Err(CatalogError::InvalidManifest(
            "artifacts list must not be empty".to_owned(),
        ));
    }
    for artifact in &manifest.artifacts {
        validate_release_artifact(artifact)?;
    }
    Ok(())
}

fn validate_release_artifact(artifact: &ReleaseArtifact) -> Result<(), CatalogError> {
    let os = artifact.os.trim().to_ascii_lowercase();
    if !matches!(os.as_str(), "macos" | "windows" | "linux") {
        return Err(CatalogError::InvalidManifest(format!(
            "unsupported artifact os: {}",
            artifact.os
        )));
    }
    if !is_safe_single_filename(&artifact.filename) {
        return Err(CatalogError::InvalidManifest(format!(
            "unsafe artifact filename: {}",
            artifact.filename
        )));
    }
    if artifact.parsed_format().is_none() {
        return Err(CatalogError::InvalidManifest(format!(
            "unsupported archiveFormat '{}' for {}",
            artifact.archive_format, artifact.filename
        )));
    }
    if artifact.size_bytes == 0 || artifact.size_bytes > MAX_PLUGIN_ARCHIVE_BYTES {
        return Err(CatalogError::InvalidManifest(format!(
            "artifact '{}' sizeBytes {} out of bounds (1..={MAX_PLUGIN_ARCHIVE_BYTES})",
            artifact.filename, artifact.size_bytes
        )));
    }
    if !is_valid_sha256_hex(&artifact.sha256) {
        return Err(CatalogError::InvalidManifest(format!(
            "artifact '{}' has invalid sha256 digest",
            artifact.filename
        )));
    }
    Ok(())
}

/// Validates that `name` is a safe single relative filename (no path separators, `..`, or control chars).
pub fn is_safe_single_filename(name: &str) -> bool {
    if name.is_empty() || name == "." || name == ".." || name.len() > 255 {
        return false;
    }
    if name.contains('/') || name.contains('\\') || name.contains('\0') || name.contains("..") {
        return false;
    }
    !name.chars().any(|c| c.is_control() || c.is_whitespace())
}

/// Validates a 64-character hexadecimal SHA-256 string.
pub fn is_valid_sha256_hex(raw: &str) -> bool {
    let trimmed = raw.trim();
    trimmed.len() == 64 && trimmed.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Matches the best compatible artifact in `manifest` for the host `env` and resolves its
/// download URL and optional `SHA256SUMS.txt` URL against `manifest_url`.
pub fn match_release_artifact(
    manifest: &ReleaseManifest,
    manifest_url: &str,
    env: &PluginEnvironment,
) -> Result<MatchedReleaseArtifact, PluginProblem> {
    if !env.runtimes.contains(&manifest.runtime) {
        return Err(PluginProblem::UnsupportedRuntime(manifest.runtime.clone()));
    }
    if let Some(min_app_version) = &manifest.min_app_version
        && let Some(problem) = check_min_app_version(min_app_version, &env.app_version)
    {
        return Err(problem);
    }

    let Some(os_key) = plugin_platform_key(&env.platform) else {
        return Err(PluginProblem::UnsupportedPlatform(
            env.platform.display_name().to_owned(),
        ));
    };
    let os_candidates: Vec<&ReleaseArtifact> = manifest
        .artifacts
        .iter()
        .filter(|a| a.os.eq_ignore_ascii_case(os_key))
        .collect();
    if os_candidates.is_empty() {
        return Err(PluginProblem::UnsupportedPlatform(
            env.platform.display_name().to_owned(),
        ));
    }

    let host_arch = normalize_plugin_arch(&env.platform.arch);
    let mut arch_matches: Vec<&ReleaseArtifact> = os_candidates
        .into_iter()
        .filter(|a| {
            a.arch.is_empty()
                || a.arch
                    .iter()
                    .any(|candidate| normalize_plugin_arch(candidate) == host_arch)
        })
        .collect();
    if arch_matches.is_empty() {
        return Err(PluginProblem::UnsupportedArch(host_arch));
    }

    // Prefer an exact single-arch artifact over a universal/arch-independent artifact when both exist.
    arch_matches.sort_by_key(|a| {
        if a.arch.len() == 1 {
            0usize
        } else if !a.arch.is_empty() {
            1usize
        } else {
            2usize
        }
    });

    let chosen = arch_matches[0].clone();
    let Some(format) = chosen.parsed_format() else {
        return Err(PluginProblem::InvalidManifest(format!(
            "unsupported archiveFormat: {}",
            chosen.archive_format
        )));
    };

    let target_ref = chosen.url.as_deref().unwrap_or(&chosen.filename);
    let download_url = resolve_safe_asset_url(manifest_url, target_ref)
        .map_err(|e| PluginProblem::InvalidManifest(e.to_string()))?;

    let checksums_url = match &manifest.checksums_file {
        Some(file) => Some(
            resolve_safe_asset_url(manifest_url, file)
                .map_err(|e| PluginProblem::InvalidManifest(e.to_string()))?,
        ),
        None => None,
    };

    Ok(MatchedReleaseArtifact {
        artifact: chosen,
        format,
        download_url,
        checksums_url,
    })
}

/// Validates a manifest/catalog endpoint URL: requires `https://`, or `http://` strictly on
/// loopback hosts (`localhost`, `127.0.0.1`, `[::1]`) for local development and automated tests.
pub fn validate_endpoint_url(raw: &str) -> Result<Url, CatalogError> {
    let url = Url::parse(raw.trim())
        .map_err(|e| CatalogError::InvalidUrl(format!("malformed URL '{raw}': {e}")))?;
    match url.scheme() {
        "https" => Ok(url),
        "http" if is_loopback_host(&url) => Ok(url),
        scheme => Err(CatalogError::InvalidUrl(format!(
            "unsupported URL scheme '{scheme}' (HTTPS required outside loopback)"
        ))),
    }
}

/// Resolves a relative filename or explicit URL against `base_manifest_url`, preventing TLS
/// downgrade from an `https://` manifest to a plaintext `http://` artifact.
pub fn resolve_safe_asset_url(
    base_manifest_url: &str,
    asset_ref: &str,
) -> Result<String, CatalogError> {
    let base = validate_endpoint_url(base_manifest_url)?;
    let resolved = base
        .join(asset_ref.trim())
        .map_err(|e| CatalogError::InvalidUrl(format!("failed to resolve '{asset_ref}': {e}")))?;
    match (base.scheme(), resolved.scheme()) {
        ("https", "https") => Ok(resolved.into()),
        ("http", "https") => Ok(resolved.into()),
        ("http", "http") if is_loopback_host(&resolved) => Ok(resolved.into()),
        (base_scheme, target_scheme) => Err(CatalogError::InvalidUrl(format!(
            "refusing to resolve asset URL with scheme '{target_scheme}' from '{base_scheme}' manifest"
        ))),
    }
}

fn is_loopback_host(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(host)) => host.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

/// Parses a `SHA256SUMS.txt` file (`<64-hex>  <filename>` or `<64-hex> *<filename>`).
pub fn parse_sha256sums(body: &str) -> Result<HashMap<String, String>, CatalogError> {
    if body.len() > MAX_PLUGIN_CHECKSUMS_BYTES {
        return Err(CatalogError::ChecksumsMismatch(format!(
            "SHA256SUMS exceeds maximum size of {MAX_PLUGIN_CHECKSUMS_BYTES} bytes"
        )));
    }
    let mut map = HashMap::new();
    for (idx, raw_line) in body.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        // Standard GNU coreutils / shasum format: `<64-hex>  <filename>` or `<64-hex> *<filename>`
        let Some((digest_raw, rest)) = line.split_once(char::is_whitespace) else {
            return Err(CatalogError::ChecksumsMismatch(format!(
                "malformed checksum line {}",
                idx + 1
            )));
        };
        if !is_valid_sha256_hex(digest_raw) {
            return Err(CatalogError::ChecksumsMismatch(format!(
                "invalid SHA-256 digest on line {}",
                idx + 1
            )));
        }
        let filename = rest.trim_start().trim_start_matches('*');
        if !is_safe_single_filename(filename) {
            return Err(CatalogError::ChecksumsMismatch(format!(
                "unsafe filename '{filename}' on checksum line {}",
                idx + 1
            )));
        }
        let digest = digest_raw.to_ascii_lowercase();
        if let Some(prev) = map.insert(filename.to_owned(), digest.clone())
            && prev != digest
        {
            return Err(CatalogError::ChecksumsMismatch(format!(
                "conflicting digests for '{filename}'"
            )));
        }
    }
    if map.is_empty() {
        return Err(CatalogError::ChecksumsMismatch(
            "checksums file contains no entries".to_owned(),
        ));
    }
    Ok(map)
}

/// Cross-verifies `release-manifest.json` raw bytes and the matched artifact's expected SHA-256
/// against a parsed `SHA256SUMS.txt` table.
pub fn verify_manifest_against_sha256sums(
    sums: &HashMap<String, String>,
    raw_manifest_bytes: &[u8],
    manifest_filename: Option<&str>,
    artifact: &ReleaseArtifact,
) -> Result<(), CatalogError> {
    if let Some(manifest_name) = manifest_filename
        && let Some(expected_manifest_sha) = sums.get(manifest_name)
    {
        let actual_manifest_sha = sha256_hex(raw_manifest_bytes);
        if &actual_manifest_sha != expected_manifest_sha {
            return Err(CatalogError::ChecksumsMismatch(format!(
                "{manifest_name} digest mismatch (expected {expected_manifest_sha}, got {actual_manifest_sha})"
            )));
        }
    }

    let Some(sums_artifact_sha) = sums.get(&artifact.filename) else {
        return Err(CatalogError::ChecksumsMismatch(format!(
            "checksums file missing entry for '{}'",
            artifact.filename
        )));
    };
    let manifest_artifact_sha = artifact.normalized_sha256();
    if sums_artifact_sha != &manifest_artifact_sha {
        return Err(CatalogError::ChecksumsMismatch(format!(
            "SHA256SUMS disagrees with release-manifest.json for '{}' (sums={sums_artifact_sha}, manifest={manifest_artifact_sha})",
            artifact.filename
        )));
    }
    Ok(())
}

/// Computes lowercase hex SHA-256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    bytes_to_lower_hex(&digest)
}

pub(crate) fn bytes_to_lower_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use crosspaste_core::platform::Platform;

    use super::*;

    const CROSSMOUSE_V010_MANIFEST: &str = r#"{
      "schemaVersion": 1,
      "pluginId": "com.crosspaste.mouse",
      "version": "0.1.0",
      "minAppVersion": "3.0.1",
      "runtime": "service",
      "checksumsFile": "SHA256SUMS.txt",
      "artifacts": [
        {
          "os": "linux",
          "arch": ["arm64"],
          "filename": "crossmouse-0.1.0-linux-arm64.tar.gz",
          "archiveFormat": "tar.gz",
          "sizeBytes": 6477250,
          "sha256": "16f5e84a4c9c72a459367e5308a5e0be188f720b5e6cadd1e4a95e997a2c279e",
          "command": ["./crossmouse"],
          "signed": false,
          "notarized": false
        },
        {
          "os": "linux",
          "arch": ["x64"],
          "filename": "crossmouse-0.1.0-linux-x64.tar.gz",
          "archiveFormat": "tar.gz",
          "sizeBytes": 6624037,
          "sha256": "e20d00c844fcddcd09d95a2325a3c3c268b1c8a0dd6662cba0c5d90587ae2b00",
          "command": ["./crossmouse"],
          "signed": false,
          "notarized": false
        },
        {
          "os": "macos",
          "arch": ["arm64", "x64"],
          "filename": "crossmouse-0.1.0-macos-universal.zip",
          "archiveFormat": "zip",
          "sizeBytes": 8899042,
          "sha256": "74083f7845d1ef138edd7fa05561639627eadc333ef17f4fcd268be69d6f6efb",
          "command": ["./CrossMouse.app/Contents/MacOS/crossmouse"],
          "signed": true,
          "notarized": true
        },
        {
          "os": "windows",
          "arch": ["arm64"],
          "filename": "crossmouse-0.1.0-windows-arm64.zip",
          "archiveFormat": "zip",
          "sizeBytes": 45968331,
          "sha256": "bde1d6f25922a691df3fe88c618e3606c37bd9a45e8fa1cfd4309f738b355436",
          "command": ["./crossmouse.exe"],
          "signed": true,
          "notarized": false
        },
        {
          "os": "windows",
          "arch": ["x64"],
          "filename": "crossmouse-0.1.0-windows-x64.zip",
          "archiveFormat": "zip",
          "sizeBytes": 48354630,
          "sha256": "15d402152b4a0a3a8f10e2b2f9247721e081404b6ccbc8482f30f2717fadc434",
          "command": ["./crossmouse.exe"],
          "signed": true,
          "notarized": false
        }
      ]
    }"#;

    fn env(os_name: &str, arch: &str, app_version: &str) -> PluginEnvironment {
        PluginEnvironment::desktop_default(
            Platform {
                name: os_name.to_owned(),
                arch: arch.to_owned(),
                bit_mode: 64,
                version: "15".to_owned(),
            },
            app_version,
        )
    }

    #[test]
    fn parses_real_crossmouse_v010_manifest_and_matches_all_five_targets() {
        let ParsedCatalogDocument::SingleManifest(manifest) =
            parse_catalog_document(CROSSMOUSE_V010_MANIFEST).unwrap()
        else {
            panic!("expected single manifest");
        };
        let base_url = OFFICIAL_CROSSMOUSE_MANIFEST_URL;

        let mac_arm = match_release_artifact(
            &manifest,
            base_url,
            &env(Platform::MACOS, "aarch64", "3.0.1"),
        )
        .unwrap();
        assert_eq!(
            mac_arm.artifact.filename,
            "crossmouse-0.1.0-macos-universal.zip"
        );
        assert_eq!(mac_arm.format, ArchiveFormat::Zip);
        assert_eq!(
            mac_arm.download_url,
            "https://oss.crosspaste.com/plugins/com.crosspaste.mouse/latest/crossmouse-0.1.0-macos-universal.zip"
        );
        assert_eq!(
            mac_arm.checksums_url.as_deref(),
            Some("https://oss.crosspaste.com/plugins/com.crosspaste.mouse/latest/SHA256SUMS.txt")
        );

        let mac_x64 = match_release_artifact(
            &manifest,
            base_url,
            &env(Platform::MACOS, "x86_64", "3.0.1"),
        )
        .unwrap();
        assert_eq!(
            mac_x64.artifact.filename,
            "crossmouse-0.1.0-macos-universal.zip"
        );

        let win_x64 = match_release_artifact(
            &manifest,
            base_url,
            &env(Platform::WINDOWS, "amd64", "3.0.1"),
        )
        .unwrap();
        assert_eq!(
            win_x64.artifact.filename,
            "crossmouse-0.1.0-windows-x64.zip"
        );

        let win_arm = match_release_artifact(
            &manifest,
            base_url,
            &env(Platform::WINDOWS, "aarch64", "3.0.1"),
        )
        .unwrap();
        assert_eq!(
            win_arm.artifact.filename,
            "crossmouse-0.1.0-windows-arm64.zip"
        );

        let lin_x64 = match_release_artifact(
            &manifest,
            base_url,
            &env(Platform::LINUX, "x86_64", "3.0.1"),
        )
        .unwrap();
        assert_eq!(
            lin_x64.artifact.filename,
            "crossmouse-0.1.0-linux-x64.tar.gz"
        );
        assert_eq!(lin_x64.format, ArchiveFormat::TarGz);

        let lin_arm = match_release_artifact(
            &manifest,
            base_url,
            &env(Platform::LINUX, "aarch64", "3.0.1"),
        )
        .unwrap();
        assert_eq!(
            lin_arm.artifact.filename,
            "crossmouse-0.1.0-linux-arm64.tar.gz"
        );
    }

    #[test]
    fn enforces_min_app_version_on_manifest_matching() {
        let ParsedCatalogDocument::SingleManifest(manifest) =
            parse_catalog_document(CROSSMOUSE_V010_MANIFEST).unwrap()
        else {
            panic!("expected single manifest");
        };
        let err = match_release_artifact(
            &manifest,
            OFFICIAL_CROSSMOUSE_MANIFEST_URL,
            &env(Platform::MACOS, "aarch64", "3.0.0"),
        )
        .unwrap_err();
        assert_eq!(err, PluginProblem::AppTooOld("3.0.1".to_owned()));

        // Dev suffix on 3.0.1 is compatible (matches check_plugin_compatibility).
        assert!(
            match_release_artifact(
                &manifest,
                OFFICIAL_CROSSMOUSE_MANIFEST_URL,
                &env(Platform::MACOS, "aarch64", "3.0.1-dev"),
            )
            .is_ok()
        );
    }

    #[test]
    fn parses_catalog_index_envelope() {
        let raw = r#"{
          "schemaVersion": 1,
          "plugins": [
            {
              "pluginId": "com.crosspaste.mouse",
              "manifestUrl": "com.crosspaste.mouse/latest/release-manifest.json"
            }
          ]
        }"#;
        let ParsedCatalogDocument::CatalogIndex(index) = parse_catalog_document(raw).unwrap()
        else {
            panic!("expected catalog index");
        };
        assert_eq!(index.plugins.len(), 1);
        assert_eq!(index.plugins[0].plugin_id, "com.crosspaste.mouse");
        let resolved = resolve_safe_asset_url(
            "https://oss.crosspaste.com/plugins/catalog.json",
            index.plugins[0].manifest_url.as_deref().unwrap(),
        )
        .unwrap();
        assert_eq!(
            resolved,
            "https://oss.crosspaste.com/plugins/com.crosspaste.mouse/latest/release-manifest.json"
        );
    }

    #[test]
    fn rejects_https_to_http_downgrade_and_non_loopback_http() {
        assert!(validate_endpoint_url("http://evil.example.com/release-manifest.json").is_err());
        assert!(validate_endpoint_url("http://127.0.0.1:8080/release-manifest.json").is_ok());
        assert!(
            resolve_safe_asset_url(
                "https://oss.crosspaste.com/plugins/com.crosspaste.mouse/latest/release-manifest.json",
                "http://oss.crosspaste.com/plugins/evil.zip"
            )
            .is_err()
        );
    }

    #[test]
    fn parses_and_cross_verifies_sha256sums() {
        let ParsedCatalogDocument::SingleManifest(manifest) =
            parse_catalog_document(CROSSMOUSE_V010_MANIFEST).unwrap()
        else {
            panic!("expected single manifest");
        };
        let manifest_sha = sha256_hex(CROSSMOUSE_V010_MANIFEST.as_bytes());
        let sums_text = format!(
            "74083f7845d1ef138edd7fa05561639627eadc333ef17f4fcd268be69d6f6efb  crossmouse-0.1.0-macos-universal.zip\n\
             {manifest_sha}  release-manifest.json\n"
        );
        let sums = parse_sha256sums(&sums_text).unwrap();
        let mac_artifact = manifest.artifacts.iter().find(|a| a.os == "macos").unwrap();
        assert!(
            verify_manifest_against_sha256sums(
                &sums,
                CROSSMOUSE_V010_MANIFEST.as_bytes(),
                Some("release-manifest.json"),
                mac_artifact,
            )
            .is_ok()
        );

        // Tampered manifest bytes fail verification against SHA256SUMS.txt.
        assert!(
            verify_manifest_against_sha256sums(
                &sums,
                b"tampered",
                Some("release-manifest.json"),
                mac_artifact,
            )
            .is_err()
        );
    }

    #[test]
    fn rejects_unsafe_manifest_schema_and_traversal_filenames() {
        let bad_schema =
            CROSSMOUSE_V010_MANIFEST.replace("\"schemaVersion\": 1", "\"schemaVersion\": 2");
        assert!(matches!(
            parse_catalog_document(&bad_schema),
            Err(CatalogError::UnsupportedSchemaVersion(2))
        ));

        let bad_filename = CROSSMOUSE_V010_MANIFEST
            .replace("crossmouse-0.1.0-macos-universal.zip", "../escape.zip");
        assert!(matches!(
            parse_catalog_document(&bad_filename),
            Err(CatalogError::InvalidManifest(_))
        ));
    }
}
