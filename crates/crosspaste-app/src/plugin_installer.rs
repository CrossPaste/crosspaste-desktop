//! Official plugin catalog HTTP client, streaming downloader with progress & cancellation,
//! SHA-256 / `SHA256SUMS.txt` verification, and atomic install/update/uninstall orchestrator.
//!
//! Honors manual HTTP/SOCKS proxy settings from [`ConfigManager`] and enforces HTTPS-only
//! (except loopback HTTP for local development/tests) with no HTTPS-to-HTTP redirect downgrades.

use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::future::Future;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crosspaste_core::time::now_epoch_millis;
use crosspaste_plugin::{
    InstalledPluginOutcome, LocalPlugin, MAX_PLUGIN_CHECKSUMS_BYTES, MAX_PLUGIN_MANIFEST_BYTES,
    MatchedReleaseArtifact, OFFICIAL_CROSSMOUSE_MANIFEST_URL, OFFICIAL_CROSSMOUSE_PLUGIN_ID,
    PackagingChannel, ParsedCatalogDocument, PluginArchiveLimits, PluginInstallError,
    PluginProblem, PluginRepository, ReleaseManifest, ServicePluginSupervisor,
    cleanup_stale_installer_dirs, create_staging_dir, extract_archive_safely,
    install_staged_plugin_atomically, match_release_artifact, parse_catalog_document,
    parse_sha256sums, resolve_official_catalog_url, resolve_safe_asset_url, uninstall_plugin_by_id,
    validate_endpoint_url, validate_extracted_plugin, validate_release_manifest,
    verify_manifest_against_sha256sums,
};
use futures_util::StreamExt;
use reqwest::header::{HeaderMap, HeaderValue, USER_AGENT};
use sha2::{Digest, Sha256};
use tokio::sync::watch;
use tracing::warn;

use crate::config::{ConfigManager, ProxyType};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const METADATA_REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
const DOWNLOAD_CHUNK_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_REDIRECTS: usize = 5;
const MAX_CACHED_PROXY_CLIENTS: usize = 8;
const CATALOG_CACHE_TTL_MS: i64 = 15 * 60 * 1_000;
const PROGRESS_EMIT_INTERVAL: Duration = Duration::from_millis(80);

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
pub type ProgressCallback<'a> = &'a (dyn Fn(u64, u64) + Send + Sync);

/// Observable phase of an official plugin install/update operation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum OfficialPluginInstallPhase {
    #[default]
    Idle,
    Checking,
    Downloading,
    Verifying,
    Installing,
    Failed,
}

/// Live per-plugin install/update progress and terminal failure state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OfficialPluginOperationState {
    pub phase: OfficialPluginInstallPhase,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub error: Option<PluginInstallError>,
}

/// Cached official release metadata for one plugin id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfficialPluginCatalogRecord {
    pub plugin_id: String,
    pub manifest_url: String,
    pub manifest: ReleaseManifest,
    /// Exact raw bytes fetched from a standalone `release-manifest.json` endpoint (`None` for
    /// inline-only catalog entries that did not carry a standalone `manifestUrl`).
    pub raw_manifest_bytes: Option<Vec<u8>>,
    pub matched_artifact: Result<MatchedReleaseArtifact, PluginProblem>,
}

/// Snapshot published by [`OfficialPluginManager`] whenever catalog metadata or install
/// progress changes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OfficialPluginManagerSnapshot {
    pub store_managed: bool,
    pub checking_updates: bool,
    pub last_checked_ms: Option<i64>,
    pub last_check_error: Option<String>,
    pub catalog: HashMap<String, OfficialPluginCatalogRecord>,
    pub operations: HashMap<String, OfficialPluginOperationState>,
}

/// Abstract network transport for fetching plugin manifests/checksums and streaming archives.
pub trait OfficialPluginTransport: Send + Sync {
    fn fetch_bytes<'a>(
        &'a self,
        url: &'a str,
        max_bytes: usize,
        cancel_rx: &'a mut watch::Receiver<bool>,
    ) -> BoxFuture<'a, Result<Vec<u8>, PluginInstallError>>;

    fn download_to_file<'a>(
        &'a self,
        url: &'a str,
        dest_path: &'a Path,
        expected_size: u64,
        max_bytes: u64,
        cancel_rx: &'a mut watch::Receiver<bool>,
        on_progress: ProgressCallback<'a>,
    ) -> BoxFuture<'a, Result<(String, u64), PluginInstallError>>;
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ProxyKey {
    is_socks: bool,
    host: String,
    port: u16,
}

/// Production [`OfficialPluginTransport`] backed by `reqwest` + `rustls` honoring desktop proxy
/// settings and strict HTTPS redirect safety.
pub struct HttpOfficialPluginTransport {
    config_manager: Arc<ConfigManager>,
    direct_client: Result<reqwest::Client, String>,
    proxy_clients: Mutex<HashMap<ProxyKey, reqwest::Client>>,
}

impl HttpOfficialPluginTransport {
    pub fn new(config_manager: Arc<ConfigManager>) -> Self {
        let direct_client = build_http_client(None).map_err(|e| e.to_string());
        Self {
            config_manager,
            direct_client,
            proxy_clients: Mutex::new(HashMap::new()),
        }
    }

    fn current_proxy_key(&self) -> Option<ProxyKey> {
        let cfg = self.config_manager.current();
        if !cfg.proxy.use_manual {
            return None;
        }
        let host = cfg.proxy.host.trim();
        if host.is_empty() {
            return None;
        }
        let port: u16 = cfg.proxy.port.trim().parse().ok()?;
        if port == 0 {
            return None;
        }
        Some(ProxyKey {
            is_socks: cfg.proxy.proxy_type == ProxyType::Socks,
            host: host.to_owned(),
            port,
        })
    }

    fn client(&self) -> Result<reqwest::Client, PluginInstallError> {
        if let Some(key) = self.current_proxy_key() {
            let mut cache = self
                .proxy_clients
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(existing) = cache.get(&key) {
                return Ok(existing.clone());
            }
            match build_http_client(Some(&key)) {
                Ok(built) => {
                    if cache.len() >= MAX_CACHED_PROXY_CLIENTS {
                        cache.clear();
                    }
                    cache.insert(key, built.clone());
                    return Ok(built);
                }
                Err(error) => {
                    warn!(%error, "Failed to build proxied plugin download client; falling back to direct");
                }
            }
        }
        self.direct_client
            .clone()
            .map_err(PluginInstallError::Network)
    }
}

impl OfficialPluginTransport for HttpOfficialPluginTransport {
    fn fetch_bytes<'a>(
        &'a self,
        url: &'a str,
        max_bytes: usize,
        cancel_rx: &'a mut watch::Receiver<bool>,
    ) -> BoxFuture<'a, Result<Vec<u8>, PluginInstallError>> {
        Box::pin(async move {
            validate_endpoint_url(url)
                .map_err(|e| PluginInstallError::ManifestInvalid(e.to_string()))?;
            if *cancel_rx.borrow() {
                return Err(PluginInstallError::Cancelled);
            }
            let client = self.client()?;
            let resp = tokio::select! {
                biased;
                _ = wait_cancelled(cancel_rx) => return Err(PluginInstallError::Cancelled),
                res = tokio::time::timeout(METADATA_REQUEST_TIMEOUT, client.get(url).send()) => {
                    match res {
                        Ok(Ok(r)) => r,
                        Ok(Err(e)) => return Err(PluginInstallError::Network(e.to_string())),
                        Err(_) => return Err(PluginInstallError::Network("request timed out".to_owned())),
                    }
                }
            };
            let status = resp.status();
            if !status.is_success() {
                return Err(PluginInstallError::Network(format!(
                    "HTTP {} fetching {url}",
                    status.as_u16()
                )));
            }
            if let Some(len) = resp.content_length()
                && len > max_bytes as u64
            {
                return Err(PluginInstallError::ManifestInvalid(format!(
                    "response exceeds maximum size of {max_bytes} bytes"
                )));
            }

            let mut out = Vec::new();
            let mut stream = resp.bytes_stream();
            loop {
                let next = tokio::select! {
                    biased;
                    _ = wait_cancelled(cancel_rx) => return Err(PluginInstallError::Cancelled),
                    chunk = tokio::time::timeout(METADATA_REQUEST_TIMEOUT, stream.next()) => {
                        match chunk {
                            Ok(Some(Ok(bytes))) => Some(bytes),
                            Ok(Some(Err(e))) => return Err(PluginInstallError::Network(e.to_string())),
                            Ok(None) => None,
                            Err(_) => return Err(PluginInstallError::Network("read timed out".to_owned())),
                        }
                    }
                };
                let Some(chunk) = next else {
                    break;
                };
                if out.len().saturating_add(chunk.len()) > max_bytes {
                    return Err(PluginInstallError::ManifestInvalid(format!(
                        "response exceeds maximum size of {max_bytes} bytes"
                    )));
                }
                out.extend_from_slice(&chunk);
            }
            Ok(out)
        })
    }

    fn download_to_file<'a>(
        &'a self,
        url: &'a str,
        dest_path: &'a Path,
        expected_size: u64,
        max_bytes: u64,
        cancel_rx: &'a mut watch::Receiver<bool>,
        on_progress: ProgressCallback<'a>,
    ) -> BoxFuture<'a, Result<(String, u64), PluginInstallError>> {
        Box::pin(async move {
            validate_endpoint_url(url)
                .map_err(|e| PluginInstallError::ManifestInvalid(e.to_string()))?;
            if *cancel_rx.borrow() {
                return Err(PluginInstallError::Cancelled);
            }
            let effective_cap = if expected_size > 0 {
                expected_size.min(max_bytes)
            } else {
                max_bytes
            };
            let client = self.client()?;
            let resp = tokio::select! {
                biased;
                _ = wait_cancelled(cancel_rx) => return Err(PluginInstallError::Cancelled),
                res = tokio::time::timeout(DOWNLOAD_CHUNK_TIMEOUT, client.get(url).send()) => {
                    match res {
                        Ok(Ok(r)) => r,
                        Ok(Err(e)) => return Err(PluginInstallError::Network(e.to_string())),
                        Err(_) => return Err(PluginInstallError::Network("download connection timed out".to_owned())),
                    }
                }
            };
            let status = resp.status();
            if !status.is_success() {
                return Err(PluginInstallError::Network(format!(
                    "HTTP {} downloading archive",
                    status.as_u16()
                )));
            }
            let reported_total = if expected_size > 0 {
                expected_size
            } else {
                resp.content_length().unwrap_or(0)
            };
            if let Some(len) = resp.content_length()
                && len > effective_cap
            {
                return Err(if expected_size > 0 && len > expected_size {
                    PluginInstallError::SizeMismatch {
                        expected: expected_size,
                        actual: len,
                    }
                } else {
                    PluginInstallError::ArchiveLimitExceeded(format!(
                        "remote archive size {len} exceeds limit {max_bytes}"
                    ))
                });
            }

            let file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(dest_path)
                .map_err(|e| {
                    PluginInstallError::Io(format!(
                        "create download file '{}': {e}",
                        dest_path.display()
                    ))
                })?;
            let mut writer = BufWriter::new(file);
            let mut hasher = Sha256::new();
            let mut downloaded: u64 = 0;
            let mut last_emit = Instant::now() - PROGRESS_EMIT_INTERVAL;
            let mut last_pct: u64 = 0;

            on_progress(0, reported_total);

            let mut stream = resp.bytes_stream();
            let stream_res: Result<(), PluginInstallError> = loop {
                let next = tokio::select! {
                    biased;
                    _ = wait_cancelled(cancel_rx) => break Err(PluginInstallError::Cancelled),
                    chunk = tokio::time::timeout(DOWNLOAD_CHUNK_TIMEOUT, stream.next()) => {
                        match chunk {
                            Ok(Some(Ok(bytes))) => Some(bytes),
                            Ok(Some(Err(e))) => break Err(PluginInstallError::Network(e.to_string())),
                            Ok(None) => None,
                            Err(_) => break Err(PluginInstallError::Network("download stream timed out".to_owned())),
                        }
                    }
                };
                let Some(chunk) = next else {
                    break Ok(());
                };
                let next_total = downloaded.saturating_add(chunk.len() as u64);
                if next_total > effective_cap {
                    break Err(if expected_size > 0 && next_total > expected_size {
                        PluginInstallError::SizeMismatch {
                            expected: expected_size,
                            actual: next_total,
                        }
                    } else {
                        PluginInstallError::ArchiveLimitExceeded(format!(
                            "downloaded archive exceeded safety limit ({max_bytes} bytes)"
                        ))
                    });
                }
                if let Err(e) = writer.write_all(&chunk) {
                    break Err(PluginInstallError::Io(format!("write download file: {e}")));
                }
                hasher.update(&chunk);
                downloaded = next_total;

                let pct = downloaded
                    .saturating_mul(100)
                    .checked_div(reported_total)
                    .unwrap_or(0);
                if pct > last_pct || last_emit.elapsed() >= PROGRESS_EMIT_INTERVAL {
                    last_pct = pct;
                    last_emit = Instant::now();
                    on_progress(downloaded, reported_total);
                }
            };

            if let Err(err) = stream_res {
                drop(writer);
                let _ = fs::remove_file(dest_path);
                return Err(err);
            }

            if let Err(e) = writer.flush() {
                drop(writer);
                let _ = fs::remove_file(dest_path);
                return Err(PluginInstallError::Io(format!("flush download file: {e}")));
            }
            drop(writer);

            on_progress(downloaded, reported_total.max(downloaded));
            let digest = hasher.finalize();
            let sha_hex = to_lower_hex(&digest);
            Ok((sha_hex, downloaded))
        })
    }
}

fn build_http_client(proxy: Option<&ProxyKey>) -> Result<reqwest::Client, reqwest::Error> {
    let mut headers = HeaderMap::new();
    let user_agent = format!("CrossPaste-Desktop/{}", env!("CARGO_PKG_VERSION"));
    if let Ok(value) = HeaderValue::from_str(&user_agent) {
        headers.insert(USER_AGENT, value);
    }

    // Allow up to MAX_REDIRECTS while preventing HTTPS -> HTTP downgrade or non-loopback HTTP.
    let redirect_policy = reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= MAX_REDIRECTS {
            return attempt.error("too many redirects");
        }
        let next = attempt.url();
        let prev_is_https = attempt
            .previous()
            .last()
            .is_some_and(|u| u.scheme() == "https");
        let next_valid = match next.scheme() {
            "https" => true,
            "http" if !prev_is_https && is_loopback_reqwest_url(next) => true,
            _ => false,
        };
        if !next_valid {
            return attempt.error("disallowed redirect scheme");
        }
        attempt.follow()
    });

    let mut builder = reqwest::Client::builder()
        .default_headers(headers)
        .connect_timeout(CONNECT_TIMEOUT)
        .redirect(redirect_policy);

    if let Some(proxy) = proxy {
        let scheme = if proxy.is_socks { "socks5h" } else { "http" };
        let host = if proxy.host.contains(':') && !proxy.host.starts_with('[') {
            format!("[{}]", proxy.host)
        } else {
            proxy.host.clone()
        };
        let proxy_url = format!("{scheme}://{host}:{}", proxy.port);
        builder = builder.proxy(reqwest::Proxy::all(&proxy_url)?);
    }

    builder.build()
}

fn is_loopback_reqwest_url(url: &reqwest::Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(host)) => host.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

async fn wait_cancelled(rx: &mut watch::Receiver<bool>) {
    if *rx.borrow() {
        return;
    }
    while rx.changed().await.is_ok() {
        if *rx.borrow() {
            return;
        }
    }
}

fn to_lower_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

struct ActiveOperationGuard {
    active_cancels: Arc<Mutex<HashMap<String, watch::Sender<bool>>>>,
    plugin_id: String,
}

impl Drop for ActiveOperationGuard {
    fn drop(&mut self) {
        self.active_cancels
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&self.plugin_id);
    }
}

struct StagingCleanupGuard {
    path: PathBuf,
}

impl Drop for StagingCleanupGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Coordinates official plugin catalog refreshes, one-click installs/in-place updates,
/// progress updates, cancellation, and clean uninstalls.
pub struct OfficialPluginManager {
    catalog_url: String,
    packaging_channel: PackagingChannel,
    transport: Arc<dyn OfficialPluginTransport>,
    repository: Arc<PluginRepository>,
    supervisor: Arc<ServicePluginSupervisor>,
    archive_limits: PluginArchiveLimits,
    state: Mutex<OfficialPluginManagerSnapshot>,
    state_tx: watch::Sender<OfficialPluginManagerSnapshot>,
    deferred_catalog_plugins: Mutex<HashSet<String>>,
    active_cancels: Arc<Mutex<HashMap<String, watch::Sender<bool>>>>,
    stale_cleanup: tokio::sync::OnceCell<()>,
    shutdown_tx: watch::Sender<bool>,
}

impl OfficialPluginManager {
    pub fn new(
        config_manager: Arc<ConfigManager>,
        repository: Arc<PluginRepository>,
        supervisor: Arc<ServicePluginSupervisor>,
    ) -> Arc<Self> {
        let transport = Arc::new(HttpOfficialPluginTransport::new(config_manager));
        Self::with_transport(
            resolve_official_catalog_url(),
            transport,
            repository,
            supervisor,
            PluginArchiveLimits::default(),
        )
    }

    pub fn with_transport(
        catalog_url: impl Into<String>,
        transport: Arc<dyn OfficialPluginTransport>,
        repository: Arc<PluginRepository>,
        supervisor: Arc<ServicePluginSupervisor>,
        archive_limits: PluginArchiveLimits,
    ) -> Arc<Self> {
        let packaging_channel = repository.packaging_channel();
        let initial = OfficialPluginManagerSnapshot {
            store_managed: packaging_channel.is_store_managed(),
            ..OfficialPluginManagerSnapshot::default()
        };
        let (state_tx, _) = watch::channel(initial.clone());
        let (shutdown_tx, _) = watch::channel(false);
        Arc::new(Self {
            catalog_url: catalog_url.into(),
            packaging_channel,
            transport,
            repository,
            supervisor,
            archive_limits,
            state: Mutex::new(initial),
            state_tx,
            deferred_catalog_plugins: Mutex::new(HashSet::new()),
            active_cancels: Arc::new(Mutex::new(HashMap::new())),
            stale_cleanup: tokio::sync::OnceCell::new(),
            shutdown_tx,
        })
    }

    pub fn packaging_channel(&self) -> PackagingChannel {
        self.packaging_channel
    }

    pub fn is_store_managed(&self) -> bool {
        self.packaging_channel.is_store_managed()
    }

    pub fn catalog_url(&self) -> &str {
        &self.catalog_url
    }

    pub fn current_snapshot(&self) -> OfficialPluginManagerSnapshot {
        self.state_tx.borrow().clone()
    }

    pub fn subscribe(&self) -> watch::Receiver<OfficialPluginManagerSnapshot> {
        self.state_tx.subscribe()
    }

    /// Cancels all in-flight installs/checks during app shutdown.
    pub fn shutdown(&self) {
        let _ = self.shutdown_tx.send_replace(true);
        let senders: Vec<watch::Sender<bool>> = self
            .active_cancels
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .values()
            .cloned()
            .collect();
        for tx in senders {
            let _ = tx.send_replace(true);
        }
    }

    /// Cancels an active download/check for `plugin_id`. Returns `true` if an active task existed.
    pub fn cancel_install(&self, plugin_id: &str) -> bool {
        let sender = self
            .active_cancels
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(plugin_id)
            .cloned();
        if let Some(tx) = sender {
            let _ = tx.send_replace(true);
            true
        } else {
            false
        }
    }

    /// Clears a stale `Failed` install/update operation for `plugin_id` (for example after the
    /// user toggles an app-bundled plugin locally) without disturbing active in-progress work.
    pub fn clear_failed_operation(&self, plugin_id: &str) {
        let has_failed = self
            .state_tx
            .borrow()
            .operations
            .get(plugin_id)
            .is_some_and(|op| op.phase == OfficialPluginInstallPhase::Failed);
        if !has_failed {
            return;
        }
        self.mutate_state(|s| {
            if s.operations
                .get(plugin_id)
                .is_some_and(|op| op.phase == OfficialPluginInstallPhase::Failed)
            {
                s.operations.remove(plugin_id);
            }
        });
    }

    fn is_single_crossmouse_manifest_url(catalog_url: &str) -> bool {
        if catalog_url == OFFICIAL_CROSSMOUSE_MANIFEST_URL {
            return true;
        }
        reqwest::Url::parse(catalog_url).is_ok_and(|parsed| {
            let path = parsed.path().trim_end_matches('/');
            path.ends_with("/release-manifest.json") || path == "release-manifest.json"
        })
    }

    async fn disabled_compatible_app_bundled_ids(&self) -> HashSet<String> {
        let mut plugins = self.repository.current_plugins();
        if plugins.is_empty() && self.repository.app_bundled_plugins_directory().is_some() {
            plugins = self.repository.reload().await;
        }
        plugins
            .into_iter()
            .filter(|plugin| plugin.is_app_bundled() && !plugin.enabled && plugin.problem.is_none())
            .filter_map(|plugin| plugin.manifest.map(|m| m.id))
            .collect()
    }

    /// Fetches and validates the official plugin catalog / `release-manifest.json`.
    /// When `force` is `false`, returns the cached snapshot if refreshed within the last 15 min
    /// and no previously deferred app-bundled plugin has since been enabled.
    pub async fn refresh_catalog(
        &self,
        force: bool,
    ) -> Result<OfficialPluginManagerSnapshot, PluginInstallError> {
        if !self.packaging_channel.allows_remote_plugin_downloads() {
            return Ok(self.current_snapshot());
        }
        let deferred_ids = self.disabled_compatible_app_bundled_ids().await;
        if Self::is_single_crossmouse_manifest_url(&self.catalog_url)
            && deferred_ids.contains(OFFICIAL_CROSSMOUSE_PLUGIN_ID)
        {
            return Ok(self.current_snapshot());
        }
        let now = now_epoch_millis();
        if !force {
            let previously_deferred_now_active = self
                .deferred_catalog_plugins
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .iter()
                .any(|id| !deferred_ids.contains(id));
            let snap = self.current_snapshot();
            if !previously_deferred_now_active
                && !snap.catalog.is_empty()
                && snap
                    .last_checked_ms
                    .is_some_and(|ts| now.saturating_sub(ts) < CATALOG_CACHE_TTL_MS)
            {
                return Ok(snap);
            }
        }

        self.mutate_state(|s| {
            s.checking_updates = true;
        });

        let mut cancel_rx = self.shutdown_tx.subscribe();
        let fetched = self
            .fetch_catalog_records(&mut cancel_rx, &deferred_ids, None)
            .await;

        match fetched {
            Ok((records, skipped_ids)) => {
                *self
                    .deferred_catalog_plugins
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = skipped_ids;
                let updated = self.mutate_state(|s| {
                    s.checking_updates = false;
                    s.last_checked_ms = Some(now_epoch_millis());
                    s.last_check_error = None;
                    for record in records {
                        s.catalog.insert(record.plugin_id.clone(), record);
                    }
                });
                Ok(updated)
            }
            Err(err) => {
                self.mutate_state(|s| {
                    s.checking_updates = false;
                    s.last_check_error = Some(err.to_string());
                });
                Err(err)
            }
        }
    }

    /// Downloads, verifies (SHA-256 + optional `SHA256SUMS.txt`), safely extracts, validates,
    /// and atomically installs or updates `plugin_id` in place.
    pub async fn install_or_update(
        &self,
        plugin_id: &str,
    ) -> Result<InstalledPluginOutcome, PluginInstallError> {
        if !self.packaging_channel.allows_remote_plugin_downloads() {
            return Err(PluginInstallError::StoreManaged);
        }
        let (cancel_tx, mut cancel_rx) = {
            let mut active = self
                .active_cancels
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if active.contains_key(plugin_id) {
                return Err(PluginInstallError::AlreadyInProgress);
            }
            let (tx, rx) = watch::channel(*self.shutdown_tx.borrow());
            active.insert(plugin_id.to_owned(), tx.clone());
            (tx, rx)
        };
        let _active_guard = ActiveOperationGuard {
            active_cancels: self.active_cancels.clone(),
            plugin_id: plugin_id.to_owned(),
        };

        // Propagate host shutdown into this per-install cancel channel as well.
        let mut host_shutdown_rx = self.shutdown_tx.subscribe();
        let cancel_forwarder = tokio::spawn(async move {
            wait_cancelled(&mut host_shutdown_rx).await;
            let _ = cancel_tx.send_replace(true);
        });

        let result = self.run_install_or_update(plugin_id, &mut cancel_rx).await;
        cancel_forwarder.abort();

        match &result {
            Ok(_) => {
                self.mutate_state(|s| {
                    s.operations.remove(plugin_id);
                });
            }
            Err(PluginInstallError::Cancelled) => {
                self.mutate_state(|s| {
                    s.operations.remove(plugin_id);
                });
            }
            Err(err) => {
                self.set_operation(
                    plugin_id,
                    OfficialPluginOperationState {
                        phase: OfficialPluginInstallPhase::Failed,
                        downloaded_bytes: 0,
                        total_bytes: 0,
                        error: Some(err.clone()),
                    },
                );
            }
        }

        result
    }

    /// Runs one-time cleanup of stale dot-prefixed staging/trash directories left behind by a
    /// prior crashed process before any install or uninstall creates live working directories.
    async fn ensure_stale_cleanup(&self) {
        let plugins_dir = self.repository.plugins_directory();
        self.stale_cleanup
            .get_or_init(|| async move {
                cleanup_stale_installer_dirs(&plugins_dir);
            })
            .await;
    }

    /// Stops any running service instance for `plugin_id`, removes its directory and SQLite
    /// state, and reloads [`PluginRepository`].
    pub async fn uninstall(
        &self,
        plugin_id: &str,
        expected_directory: Option<&Path>,
    ) -> Result<Vec<LocalPlugin>, PluginInstallError> {
        let _op_guard = {
            let mut active = self
                .active_cancels
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if active.contains_key(plugin_id) {
                return Err(PluginInstallError::AlreadyInProgress);
            }
            let (tx, _rx) = watch::channel(false);
            active.insert(plugin_id.to_owned(), tx);
            ActiveOperationGuard {
                active_cancels: self.active_cancels.clone(),
                plugin_id: plugin_id.to_owned(),
            }
        };

        self.ensure_stale_cleanup().await;

        let updated = uninstall_plugin_by_id(
            &self.repository,
            &self.supervisor,
            plugin_id,
            expected_directory,
        )
        .await?;
        self.mutate_state(|s| {
            s.operations.remove(plugin_id);
        });
        Ok(updated)
    }

    async fn run_install_or_update(
        &self,
        plugin_id: &str,
        cancel_rx: &mut watch::Receiver<bool>,
    ) -> Result<InstalledPluginOutcome, PluginInstallError> {
        self.set_operation(
            plugin_id,
            OfficialPluginOperationState {
                phase: OfficialPluginInstallPhase::Checking,
                downloaded_bytes: 0,
                total_bytes: 0,
                error: None,
            },
        );

        self.ensure_stale_cleanup().await;
        let plugins_dir = self.repository.plugins_directory();

        // Fetch fresh manifest metadata strictly for `plugin_id` so installing one plugin never
        // fetches unrelated (or disabled app-bundled) sub-manifests and cannot be aborted by
        // unrelated catalog entries.
        let (records, _) = self
            .fetch_catalog_records(cancel_rx, &HashSet::new(), Some(plugin_id))
            .await?;
        let mut target_record = None;
        self.mutate_state(|s| {
            s.last_check_error = None;
            for record in records {
                if record.plugin_id == plugin_id {
                    target_record = Some(record.clone());
                }
                s.catalog.insert(record.plugin_id.clone(), record);
            }
        });

        let record = target_record.ok_or_else(|| {
            PluginInstallError::ManifestInvalid(format!(
                "official catalog does not contain plugin '{plugin_id}'"
            ))
        })?;

        let matched = record
            .matched_artifact
            .clone()
            .map_err(PluginInstallError::Incompatible)?;

        // Cross-verify `SHA256SUMS.txt` when declared in `release-manifest.json`.
        if let Some(checksums_url) = &matched.checksums_url {
            let sums_bytes = self
                .transport
                .fetch_bytes(checksums_url, MAX_PLUGIN_CHECKSUMS_BYTES, cancel_rx)
                .await?;
            let sums_text = std::str::from_utf8(&sums_bytes).map_err(|_| {
                PluginInstallError::ManifestInvalid("SHA256SUMS is not valid UTF-8".to_owned())
            })?;
            let sums = parse_sha256sums(sums_text)
                .map_err(|e| PluginInstallError::ManifestInvalid(e.to_string()))?;
            let (raw_manifest_bytes, manifest_filename) = match &record.raw_manifest_bytes {
                Some(bytes) => {
                    let filename = url::Url::parse(&record.manifest_url)
                        .ok()
                        .and_then(|u| u.path_segments()?.next_back().map(str::to_owned));
                    (bytes.as_slice(), filename)
                }
                None => (&[][..], None),
            };
            verify_manifest_against_sha256sums(
                &sums,
                raw_manifest_bytes,
                manifest_filename.as_deref(),
                &matched.artifact,
            )
            .map_err(|e| PluginInstallError::ManifestInvalid(e.to_string()))?;
        }

        if *cancel_rx.borrow() {
            return Err(PluginInstallError::Cancelled);
        }

        let staging_dir = create_staging_dir(&plugins_dir)?;
        let _staging_guard = StagingCleanupGuard {
            path: staging_dir.clone(),
        };
        let archive_path = staging_dir.join("archive.part");
        let extract_dir = staging_dir.join("extract");

        self.set_operation(
            plugin_id,
            OfficialPluginOperationState {
                phase: OfficialPluginInstallPhase::Downloading,
                downloaded_bytes: 0,
                total_bytes: matched.artifact.size_bytes,
                error: None,
            },
        );

        let expected_size = matched.artifact.size_bytes;
        let expected_sha256 = matched.artifact.normalized_sha256();
        let (actual_sha256, actual_size) = self
            .transport
            .download_to_file(
                &matched.download_url,
                &archive_path,
                expected_size,
                self.archive_limits.max_compressed_bytes,
                cancel_rx,
                &|downloaded, total| {
                    self.set_operation(
                        plugin_id,
                        OfficialPluginOperationState {
                            phase: OfficialPluginInstallPhase::Downloading,
                            downloaded_bytes: downloaded,
                            total_bytes: total,
                            error: None,
                        },
                    );
                },
            )
            .await?;

        self.set_operation(
            plugin_id,
            OfficialPluginOperationState {
                phase: OfficialPluginInstallPhase::Verifying,
                downloaded_bytes: actual_size,
                total_bytes: expected_size,
                error: None,
            },
        );

        if *cancel_rx.borrow() {
            return Err(PluginInstallError::Cancelled);
        }

        if actual_size != expected_size {
            return Err(PluginInstallError::SizeMismatch {
                expected: expected_size,
                actual: actual_size,
            });
        }
        if actual_sha256 != expected_sha256 {
            return Err(PluginInstallError::ChecksumMismatch {
                expected: expected_sha256,
                actual: actual_sha256,
            });
        }

        self.set_operation(
            plugin_id,
            OfficialPluginOperationState {
                phase: OfficialPluginInstallPhase::Installing,
                downloaded_bytes: actual_size,
                total_bytes: expected_size,
                error: None,
            },
        );

        let archive_path_bg = archive_path.clone();
        let extract_dir_bg = extract_dir.clone();
        let format = matched.format;
        let limits = self.archive_limits;
        let release_manifest = record.manifest.clone();
        let matched_artifact = matched.artifact.clone();
        let env = self.repository.environment().clone();

        let validated_manifest = tokio::task::spawn_blocking(move || {
            extract_archive_safely(&archive_path_bg, format, &extract_dir_bg, limits)?;
            validate_extracted_plugin(&extract_dir_bg, &release_manifest, &matched_artifact, &env)
        })
        .await
        .map_err(|e| PluginInstallError::Io(format!("plugin extraction worker failed: {e}")))??;

        if *cancel_rx.borrow() {
            return Err(PluginInstallError::Cancelled);
        }

        install_staged_plugin_atomically(
            &self.repository,
            &self.supervisor,
            &extract_dir,
            validated_manifest,
        )
        .await
    }

    async fn fetch_catalog_records(
        &self,
        cancel_rx: &mut watch::Receiver<bool>,
        skip_plugin_ids: &HashSet<String>,
        target_plugin_id: Option<&str>,
    ) -> Result<(Vec<OfficialPluginCatalogRecord>, HashSet<String>), PluginInstallError> {
        let raw_bytes = self
            .transport
            .fetch_bytes(&self.catalog_url, MAX_PLUGIN_MANIFEST_BYTES, cancel_rx)
            .await?;
        let raw_text = std::str::from_utf8(&raw_bytes).map_err(|_| {
            PluginInstallError::ManifestInvalid("catalog response is not valid UTF-8".to_owned())
        })?;
        let parsed = parse_catalog_document(raw_text)
            .map_err(|e| PluginInstallError::ManifestInvalid(e.to_string()))?;

        let env = self.repository.environment();
        let mut skipped_ids = HashSet::new();
        match parsed {
            ParsedCatalogDocument::SingleManifest(manifest) => {
                let manifest = *manifest;
                if let Some(target) = target_plugin_id
                    && manifest.plugin_id != target
                {
                    return Ok((Vec::new(), skipped_ids));
                }
                if skip_plugin_ids.contains(&manifest.plugin_id) {
                    skipped_ids.insert(manifest.plugin_id);
                    return Ok((Vec::new(), skipped_ids));
                }
                let matched_artifact = match_release_artifact(&manifest, &self.catalog_url, env);
                Ok((
                    vec![OfficialPluginCatalogRecord {
                        plugin_id: manifest.plugin_id.clone(),
                        manifest_url: self.catalog_url.clone(),
                        manifest,
                        raw_manifest_bytes: Some(raw_bytes),
                        matched_artifact,
                    }],
                    skipped_ids,
                ))
            }
            ParsedCatalogDocument::CatalogIndex(index) => {
                let mut records = Vec::with_capacity(index.plugins.len());
                for entry in index.plugins {
                    if let Some(target) = target_plugin_id
                        && entry.plugin_id != target
                    {
                        continue;
                    }
                    if skip_plugin_ids.contains(&entry.plugin_id) {
                        skipped_ids.insert(entry.plugin_id);
                        continue;
                    }
                    if let Some(rel_url) = entry.manifest_url.as_deref() {
                        // Always fetch the exact published manifest bytes when `manifestUrl` is
                        // provided (even if `latestManifest` is also inlined) so `SHA256SUMS.txt`
                        // digest verification checks the true wire bytes instead of a
                        // re-serialized copy.
                        let resolved_url = resolve_safe_asset_url(&self.catalog_url, rel_url)
                            .map_err(|e| PluginInstallError::ManifestInvalid(e.to_string()))?;
                        let bytes = self
                            .transport
                            .fetch_bytes(&resolved_url, MAX_PLUGIN_MANIFEST_BYTES, cancel_rx)
                            .await?;
                        let text = std::str::from_utf8(&bytes).map_err(|_| {
                            PluginInstallError::ManifestInvalid(
                                "plugin release-manifest is not valid UTF-8".to_owned(),
                            )
                        })?;
                        let manifest: ReleaseManifest = serde_json::from_str(text)
                            .map_err(|e| PluginInstallError::ManifestInvalid(e.to_string()))?;
                        validate_release_manifest(&manifest)
                            .map_err(|e| PluginInstallError::ManifestInvalid(e.to_string()))?;
                        if manifest.plugin_id != entry.plugin_id {
                            return Err(PluginInstallError::ManifestInvalid(format!(
                                "manifest pluginId '{}' does not match catalog entry '{}'",
                                manifest.plugin_id, entry.plugin_id
                            )));
                        }
                        let matched_artifact =
                            match_release_artifact(&manifest, &resolved_url, env);
                        records.push(OfficialPluginCatalogRecord {
                            plugin_id: manifest.plugin_id.clone(),
                            manifest_url: resolved_url,
                            manifest,
                            raw_manifest_bytes: Some(bytes),
                            matched_artifact,
                        });
                    } else if let Some(inline) = entry.latest_manifest {
                        let manifest_url = self.catalog_url.clone();
                        let matched_artifact = match_release_artifact(&inline, &manifest_url, env);
                        records.push(OfficialPluginCatalogRecord {
                            plugin_id: inline.plugin_id.clone(),
                            manifest_url,
                            manifest: inline,
                            raw_manifest_bytes: None,
                            matched_artifact,
                        });
                    }
                }
                Ok((records, skipped_ids))
            }
        }
    }

    fn set_operation(&self, plugin_id: &str, op: OfficialPluginOperationState) {
        self.mutate_state(|s| {
            s.operations.insert(plugin_id.to_owned(), op);
        });
    }

    fn mutate_state<F>(&self, f: F) -> OfficialPluginManagerSnapshot
    where
        F: FnOnce(&mut OfficialPluginManagerSnapshot),
    {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        f(&mut guard);
        let cloned = guard.clone();
        let _ = self.state_tx.send_replace(cloned.clone());
        cloned
    }
}

/// Returns the default list of well-known official plugin IDs surfaced even before the first
/// remote catalog fetch completes.
pub const BUILTIN_OFFICIAL_PLUGIN_IDS: &[&str] = &[OFFICIAL_CROSSMOUSE_PLUGIN_ID];

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::Router;
    use axum::http::StatusCode;
    use axum::routing::get;
    use crosspaste_core::platform::Platform;
    use crosspaste_plugin::{
        PluginEnableApproval, PluginEnvironment, PluginSessionRegistry, sha256_hex,
    };
    use crosspaste_storage::Database;
    use crosspaste_storage::path::UserDataPathProvider;
    use crosspaste_storage::plugin::PluginStateDao;
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    use super::*;
    use crate::config::AppConfig;

    fn make_service_plugin_zip(version: &str, caps_json: &str) -> Vec<u8> {
        let mut cursor = std::io::Cursor::new(Vec::new());
        {
            let mut writer = ZipWriter::new(&mut cursor);
            let bin_opts = SimpleFileOptions::default()
                .compression_method(CompressionMethod::Deflated)
                .unix_permissions(0o755);
            let txt_opts = SimpleFileOptions::default()
                .compression_method(CompressionMethod::Deflated)
                .unix_permissions(0o644);
            let script = b"#!/bin/sh\nexit 0\n";
            writer
                .start_file("CrossMouse.app/Contents/MacOS/crossmouse", bin_opts)
                .unwrap();
            writer.write_all(script).unwrap();

            let manifest = format!(
                r#"{{
                  "id": "com.crosspaste.mouse",
                  "version": "{version}",
                  "minAppVersion": "3.0.1",
                  "name": {{ "en": "CrossMouse", "zh": "CrossMouse 键鼠共享" }},
                  "runtime": "service",
                  "capabilities": {caps_json},
                  "platforms": {{
                    "macos": {{
                      "arch": ["arm64", "x64"],
                      "command": ["./CrossMouse.app/Contents/MacOS/crossmouse"]
                    }},
                    "windows": {{
                      "arch": ["x64", "arm64"],
                      "command": ["./crossmouse.exe"]
                    }},
                    "linux": {{
                      "arch": ["x64", "arm64"],
                      "command": ["./crossmouse"]
                    }}
                  }}
                }}"#
            );
            writer.start_file("manifest.json", txt_opts).unwrap();
            writer.write_all(manifest.as_bytes()).unwrap();
            writer.start_file("crossmouse.exe", bin_opts).unwrap();
            writer.write_all(b"MZ-fake").unwrap();
            writer.start_file("crossmouse", bin_opts).unwrap();
            writer.write_all(script).unwrap();
            writer.finish().unwrap();
        }
        cursor.into_inner()
    }

    fn make_release_manifest_and_sums(version: &str, zip_bytes: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let sha = sha256_hex(zip_bytes);
        let size = zip_bytes.len();
        let fname = format!("crossmouse-{version}-universal.zip");
        let manifest_str = format!(
            r#"{{
              "schemaVersion": 1,
              "pluginId": "com.crosspaste.mouse",
              "version": "{version}",
              "minAppVersion": "3.0.1",
              "runtime": "service",
              "checksumsFile": "SHA256SUMS.txt",
              "artifacts": [
                {{
                  "os": "macos",
                  "arch": ["arm64", "x64"],
                  "filename": "{fname}",
                  "archiveFormat": "zip",
                  "sizeBytes": {size},
                  "sha256": "{sha}",
                  "command": ["./CrossMouse.app/Contents/MacOS/crossmouse"],
                  "signed": true,
                  "notarized": true
                }},
                {{
                  "os": "windows",
                  "arch": ["x64", "arm64"],
                  "filename": "{fname}",
                  "archiveFormat": "zip",
                  "sizeBytes": {size},
                  "sha256": "{sha}",
                  "command": ["./crossmouse.exe"],
                  "signed": true,
                  "notarized": false
                }},
                {{
                  "os": "linux",
                  "arch": ["x64", "arm64"],
                  "filename": "{fname}",
                  "archiveFormat": "zip",
                  "sizeBytes": {size},
                  "sha256": "{sha}",
                  "command": ["./crossmouse"],
                  "signed": false,
                  "notarized": false
                }}
              ]
            }}"#
        );
        let manifest_bytes = manifest_str.into_bytes();
        let manifest_sha = sha256_hex(&manifest_bytes);
        let sums = format!("{sha}  {fname}\n{manifest_sha}  release-manifest.json\n").into_bytes();
        (manifest_bytes, sums)
    }

    #[tokio::test]
    async fn http_download_verify_install_upgrade_and_uninstall_lifecycle() {
        let zip_v1 = Arc::new(make_service_plugin_zip(
            "0.1.0",
            r#"["devices.read","peer.psk"]"#,
        ));
        let (manifest_v1, sums_v1) = make_release_manifest_and_sums("0.1.0", &zip_v1);
        let zip_v2 = Arc::new(make_service_plugin_zip(
            "0.2.0",
            r#"["devices.read","peer.psk"]"#,
        ));
        let (manifest_v2, sums_v2) = make_release_manifest_and_sums("0.2.0", &zip_v2);

        let active_release = Arc::new(AtomicUsize::new(1));
        let rel_m = active_release.clone();
        let rel_s = active_release.clone();
        let m1 = Arc::new(manifest_v1);
        let m2 = Arc::new(manifest_v2);
        let s1 = Arc::new(sums_v1);
        let s2 = Arc::new(sums_v2);
        let z1 = zip_v1.clone();
        let z2 = zip_v2.clone();

        let app = Router::new()
            .route(
                "/plugins/com.crosspaste.mouse/latest/release-manifest.json",
                get(move || {
                    let body = if rel_m.load(Ordering::SeqCst) == 1 {
                        (*m1).clone()
                    } else {
                        (*m2).clone()
                    };
                    async move { (StatusCode::OK, body) }
                }),
            )
            .route(
                "/plugins/com.crosspaste.mouse/latest/SHA256SUMS.txt",
                get(move || {
                    let body = if rel_s.load(Ordering::SeqCst) == 1 {
                        (*s1).clone()
                    } else {
                        (*s2).clone()
                    };
                    async move { (StatusCode::OK, body) }
                }),
            )
            .route(
                "/plugins/com.crosspaste.mouse/latest/crossmouse-0.1.0-universal.zip",
                get(move || {
                    let body = (*z1).clone();
                    async move { (StatusCode::OK, body) }
                }),
            )
            .route(
                "/plugins/com.crosspaste.mouse/latest/crossmouse-0.2.0-universal.zip",
                get(move || {
                    let body = (*z2).clone();
                    async move { (StatusCode::OK, body) }
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let dir = tempfile::tempdir().unwrap();
        let cfg = Arc::new(ConfigManager::for_user_dir(
            dir.path(),
            AppConfig::default(),
        ));
        let dao = Arc::new(PluginStateDao::new(Arc::new(
            Database::open_in_memory().unwrap(),
        )));
        let provider = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let env = PluginEnvironment::desktop_default(
            Platform {
                name: Platform::MACOS.to_owned(),
                arch: "aarch64".to_owned(),
                bit_mode: 64,
                version: "15".to_owned(),
            },
            "3.0.1",
        );
        let repo = Arc::new(PluginRepository::with_requirement_checker(
            env,
            dao,
            provider.clone(),
            Arc::new(|_| Vec::new()),
        ));
        let supervisor = Arc::new(ServicePluginSupervisor::new(
            repo.clone(),
            Arc::new(PluginSessionRegistry::new()),
            provider,
        ));
        let manifest_url =
            format!("http://{addr}/plugins/com.crosspaste.mouse/latest/release-manifest.json");
        let manager = OfficialPluginManager::with_transport(
            manifest_url,
            Arc::new(HttpOfficialPluginTransport::new(cfg)),
            repo.clone(),
            supervisor,
            PluginArchiveLimits::default(),
        );

        // 1. Refresh catalog sees v0.1.0
        let snap = manager.refresh_catalog(true).await.unwrap();
        assert_eq!(
            snap.catalog["com.crosspaste.mouse"].manifest.version,
            "0.1.0"
        );

        // 2. Install v0.1.0 -> disabled + requires consent
        let out1 = manager
            .install_or_update("com.crosspaste.mouse")
            .await
            .unwrap();
        assert_eq!(out1.version, "0.1.0");
        assert!(out1.requires_enable_consent);
        assert!(!out1.auto_enabled);

        // Approve & enable v0.1.0
        let approval = PluginEnableApproval::from_manifest(&out1.manifest);
        repo.set_enabled(&out1.directory, true, Some(&approval))
            .await;

        // 3. Publish v0.2.0, refresh, and in-place upgrade -> auto_enabled
        active_release.store(2, Ordering::SeqCst);
        let snap2 = manager.refresh_catalog(true).await.unwrap();
        assert_eq!(
            snap2.catalog["com.crosspaste.mouse"].manifest.version,
            "0.2.0"
        );
        let out2 = manager
            .install_or_update("com.crosspaste.mouse")
            .await
            .unwrap();
        assert_eq!(out2.version, "0.2.0");
        assert!(out2.was_upgrade);
        assert!(out2.auto_enabled);
        assert!(!out2.requires_enable_consent);

        // 4. Uninstall cleanly removes plugin
        let remaining = manager
            .uninstall("com.crosspaste.mouse", Some(&out2.directory))
            .await
            .unwrap();
        assert!(remaining.is_empty());

        server.abort();
    }

    #[tokio::test]
    async fn catalog_index_with_inline_and_manifest_url_verifies_published_bytes_and_supports_concurrent_installs()
     {
        let zip_a = Arc::new(make_service_plugin_zip("0.1.0", r#"["devices.read"]"#));
        let (manifest_a_bytes, _) = make_release_manifest_and_sums("0.1.0", &zip_a);
        // Pretty-print with extra indentation so re-serialization would produce a different digest.
        let pretty_manifest_a = format!("  {}\n\n", String::from_utf8(manifest_a_bytes).unwrap());
        let sha_a = sha256_hex(&zip_a);
        let sums_a = format!(
            "{}  release-manifest.json\n{sha_a}  crossmouse-0.1.0-universal.zip\n",
            sha256_hex(pretty_manifest_a.as_bytes())
        );

        let zip_b_bytes = {
            let mut cursor = std::io::Cursor::new(Vec::new());
            {
                let mut writer = zip::ZipWriter::new(&mut cursor);
                let opts = zip::write::SimpleFileOptions::default();
                let manifest = r#"{
                    "id": "com.crosspaste.second",
                    "version": "0.1.0",
                    "minAppVersion": "3.0.1",
                    "name": { "en": "Second Plugin" },
                    "runtime": "service",
                    "capabilities": [],
                    "platforms": {
                        "macos": { "command": ["./second"] },
                        "windows": { "command": ["./second.exe"] },
                        "linux": { "command": ["./second"] }
                    }
                }"#;
                writer.start_file("manifest.json", opts).unwrap();
                std::io::Write::write_all(&mut writer, manifest.as_bytes()).unwrap();
                writer.start_file("second", opts).unwrap();
                std::io::Write::write_all(&mut writer, b"#!/bin/sh\n").unwrap();
                writer.start_file("second.exe", opts).unwrap();
                std::io::Write::write_all(&mut writer, b"MZ").unwrap();
                writer.finish().unwrap();
            }
            Arc::new(cursor.into_inner())
        };
        let sha_b = sha256_hex(&zip_b_bytes);
        let manifest_b = serde_json::json!({
            "schemaVersion": 1,
            "pluginId": "com.crosspaste.second",
            "version": "0.1.0",
            "minAppVersion": "3.0.1",
            "runtime": "service",
            "artifacts": [
                {
                    "os": "macos",
                    "arch": ["arm64", "x64"],
                    "filename": "second-0.1.0.zip",
                    "archiveFormat": "zip",
                    "sizeBytes": zip_b_bytes.len(),
                    "sha256": sha_b,
                    "command": ["./second"]
                },
                {
                    "os": "windows",
                    "arch": ["x64", "arm64"],
                    "filename": "second-0.1.0.zip",
                    "archiveFormat": "zip",
                    "sizeBytes": zip_b_bytes.len(),
                    "sha256": sha_b,
                    "command": ["./second.exe"]
                },
                {
                    "os": "linux",
                    "arch": ["x64", "arm64"],
                    "filename": "second-0.1.0.zip",
                    "archiveFormat": "zip",
                    "sizeBytes": zip_b_bytes.len(),
                    "sha256": sha_b,
                    "command": ["./second"]
                }
            ]
        });
        let manifest_a_val: serde_json::Value = serde_json::from_str(&pretty_manifest_a).unwrap();
        let catalog_json = Arc::new(
            serde_json::to_string(&serde_json::json!({
                "schemaVersion": 1,
                "plugins": [
                    {
                        "pluginId": "com.crosspaste.mouse",
                        "manifestUrl": "mouse/release-manifest.json",
                        "latestManifest": manifest_a_val
                    },
                    {
                        "pluginId": "com.crosspaste.second",
                        "latestManifest": manifest_b
                    }
                ]
            }))
            .unwrap(),
        );

        let a_started = Arc::new(tokio::sync::Notify::new());
        let release_a = Arc::new(tokio::sync::Notify::new());
        let a_started_srv = a_started.clone();
        let release_a_srv = release_a.clone();
        let catalog_srv = catalog_json.clone();
        let m_a_srv = Arc::new(pretty_manifest_a);
        let sums_a_srv = Arc::new(sums_a);
        let zip_a_srv = zip_a.clone();
        let zip_b_srv = zip_b_bytes.clone();

        let app = Router::new()
            .route(
                "/catalog.json",
                get(move || {
                    let body = (*catalog_srv).clone();
                    async move { (StatusCode::OK, body) }
                }),
            )
            .route(
                "/mouse/release-manifest.json",
                get(move || {
                    let body = (*m_a_srv).clone();
                    async move { (StatusCode::OK, body) }
                }),
            )
            .route(
                "/mouse/SHA256SUMS.txt",
                get(move || {
                    let body = (*sums_a_srv).clone();
                    async move { (StatusCode::OK, body) }
                }),
            )
            .route(
                "/mouse/crossmouse-0.1.0-universal.zip",
                get(move || {
                    let started = a_started_srv.clone();
                    let rel = release_a_srv.clone();
                    let body = (*zip_a_srv).clone();
                    async move {
                        started.notify_one();
                        rel.notified().await;
                        (StatusCode::OK, body)
                    }
                }),
            )
            .route(
                "/second-0.1.0.zip",
                get(move || {
                    let body = (*zip_b_srv).clone();
                    async move { (StatusCode::OK, body) }
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let dir = tempfile::tempdir().unwrap();
        let cfg = Arc::new(ConfigManager::for_user_dir(
            dir.path(),
            AppConfig::default(),
        ));
        let dao = Arc::new(PluginStateDao::new(Arc::new(
            Database::open_in_memory().unwrap(),
        )));
        let provider = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let env = PluginEnvironment::desktop_default(
            Platform {
                name: Platform::MACOS.to_owned(),
                arch: "aarch64".to_owned(),
                bit_mode: 64,
                version: "15".to_owned(),
            },
            "3.0.1",
        );
        let repo = Arc::new(PluginRepository::with_requirement_checker(
            env,
            dao,
            provider.clone(),
            Arc::new(|_| Vec::new()),
        ));
        let supervisor = Arc::new(ServicePluginSupervisor::new(
            repo.clone(),
            Arc::new(PluginSessionRegistry::new()),
            provider,
        ));
        let manager = OfficialPluginManager::with_transport(
            format!("http://{addr}/catalog.json"),
            Arc::new(HttpOfficialPluginTransport::new(cfg)),
            repo.clone(),
            supervisor,
            PluginArchiveLimits::default(),
        );

        let mgr_a = manager.clone();
        let task_a =
            tokio::spawn(async move { mgr_a.install_or_update("com.crosspaste.mouse").await });
        a_started.notified().await;

        // While A is mid-download with an active staging dir, install B concurrently.
        let out_b = manager
            .install_or_update("com.crosspaste.second")
            .await
            .expect("concurrent install B must succeed");
        assert_eq!(out_b.plugin_id, "com.crosspaste.second");

        // Now let A finish — its staging directory must still be intact and its published
        // release-manifest.json bytes must pass SHA256SUMS.txt verification!
        release_a.notify_one();
        let out_a = task_a
            .await
            .unwrap()
            .expect("concurrent install A must succeed without losing its staging dir");
        assert_eq!(out_a.plugin_id, "com.crosspaste.mouse");

        server.abort();
    }

    #[tokio::test]
    async fn rejects_corrupted_download_sha256_and_leaves_no_partial_plugin() {
        let zip_v1 = make_service_plugin_zip("0.1.0", r#"["devices.read"]"#);
        let (manifest_v1, sums_v1) = make_release_manifest_and_sums("0.1.0", &zip_v1);
        let mut tampered = zip_v1.clone();
        tampered[0] ^= 0xff;

        let app = Router::new()
            .route(
                "/release-manifest.json",
                get(move || {
                    let b = manifest_v1.clone();
                    async move { (StatusCode::OK, b) }
                }),
            )
            .route(
                "/SHA256SUMS.txt",
                get(move || {
                    let b = sums_v1.clone();
                    async move { (StatusCode::OK, b) }
                }),
            )
            .route(
                "/crossmouse-0.1.0-universal.zip",
                get(move || {
                    let b = tampered.clone();
                    async move { (StatusCode::OK, b) }
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let dir = tempfile::tempdir().unwrap();
        let cfg = Arc::new(ConfigManager::for_user_dir(
            dir.path(),
            AppConfig::default(),
        ));
        let dao = Arc::new(PluginStateDao::new(Arc::new(
            Database::open_in_memory().unwrap(),
        )));
        let provider = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let env = PluginEnvironment::desktop_default(
            Platform {
                name: Platform::MACOS.to_owned(),
                arch: "aarch64".to_owned(),
                bit_mode: 64,
                version: "15".to_owned(),
            },
            "3.0.1",
        );
        let repo = Arc::new(PluginRepository::with_requirement_checker(
            env,
            dao,
            provider.clone(),
            Arc::new(|_| Vec::new()),
        ));
        let supervisor = Arc::new(ServicePluginSupervisor::new(
            repo.clone(),
            Arc::new(PluginSessionRegistry::new()),
            provider,
        ));
        let manager = OfficialPluginManager::with_transport(
            format!("http://{addr}/release-manifest.json"),
            Arc::new(HttpOfficialPluginTransport::new(cfg)),
            repo.clone(),
            supervisor,
            PluginArchiveLimits::default(),
        );

        let err = manager
            .install_or_update("com.crosspaste.mouse")
            .await
            .unwrap_err();
        assert!(matches!(err, PluginInstallError::ChecksumMismatch { .. }));
        assert!(repo.reload().await.is_empty());

        let op = manager
            .current_snapshot()
            .operations
            .get("com.crosspaste.mouse")
            .cloned()
            .unwrap();
        assert_eq!(op.phase, OfficialPluginInstallPhase::Failed);
        assert!(matches!(
            op.error,
            Some(PluginInstallError::ChecksumMismatch { .. })
        ));

        server.abort();
    }

    #[tokio::test]
    async fn first_operation_uninstall_overlapping_with_first_install_preserves_rollback() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = Arc::new(ConfigManager::for_user_dir(
            dir.path(),
            AppConfig::default(),
        ));
        let db = Arc::new(Database::open_in_memory().unwrap());
        let dao = Arc::new(PluginStateDao::new(db.clone()));
        let provider = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let env = PluginEnvironment::desktop_default(
            Platform {
                name: Platform::MACOS.to_owned(),
                arch: "aarch64".to_owned(),
                bit_mode: 64,
                version: "15".to_owned(),
            },
            "3.0.1",
        );
        let repo = Arc::new(PluginRepository::with_requirement_checker(
            env,
            dao.clone(),
            provider.clone(),
            Arc::new(|_| Vec::new()),
        ));
        let supervisor = Arc::new(ServicePluginSupervisor::new(
            repo.clone(),
            Arc::new(PluginSessionRegistry::new()),
            provider,
        ));

        // Pre-populate an already-installed plugin and a stale staging directory on disk BEFORE
        // creating `OfficialPluginManager` (simulating app restart where uninstall is the first
        // operation).
        let plugins_dir = repo.plugins_directory();
        let installed_dir = plugins_dir.join("com.crosspaste.mouse");
        fs::create_dir_all(installed_dir.join("CrossMouse.app/Contents/MacOS")).unwrap();
        fs::write(
            installed_dir.join("CrossMouse.app/Contents/MacOS/crossmouse"),
            b"real-binary-bytes",
        )
        .unwrap();
        fs::write(
            installed_dir.join("manifest.json"),
            r#"{
                "id": "com.crosspaste.mouse",
                "version": "0.1.0",
                "minAppVersion": "3.0.1",
                "name": { "en": "CrossMouse" },
                "runtime": "service",
                "capabilities": ["devices.read"],
                "platforms": { "macos": { "command": ["./CrossMouse.app/Contents/MacOS/crossmouse"] } }
            }"#,
        )
        .unwrap();
        let stale_dir = plugins_dir.join(".crosspaste-staging-stale-previous-run");
        fs::create_dir_all(&stale_dir).unwrap();

        repo.persist_official_state("com.crosspaste.mouse", "0.1.0", false, None, None)
            .await
            .unwrap();
        assert_eq!(repo.reload().await.len(), 1);

        // Inject SQLite delete failure so uninstall must roll back from its backup copy.
        db.connection()
            .execute_batch(
                "CREATE TRIGGER fail_uninstall_delete BEFORE DELETE ON PluginStateEntity \
                 BEGIN SELECT RAISE(ABORT, 'injected uninstall delete failure'); END;",
            )
            .unwrap();

        let manager = OfficialPluginManager::with_transport(
            "http://127.0.0.1:9/release-manifest.json",
            Arc::new(HttpOfficialPluginTransport::new(cfg)),
            repo.clone(),
            supervisor,
            PluginArchiveLimits::default(),
        );

        let m1 = manager.clone();
        let dir_for_uninstall = installed_dir.clone();
        let m2 = manager.clone();
        let m3 = manager.clone();
        let (uninstall_res, _other_install_res, _same_install_res) = tokio::join!(
            m1.uninstall("com.crosspaste.mouse", Some(&dir_for_uninstall)),
            m2.install_or_update("com.crosspaste.second"),
            m3.install_or_update("com.crosspaste.mouse"),
        );

        assert!(matches!(uninstall_res, Err(PluginInstallError::Io(_))));
        assert!(
            !stale_dir.exists(),
            "stale staging dir from prior run must still be cleaned up once"
        );
        assert_eq!(
            fs::read(installed_dir.join("CrossMouse.app/Contents/MacOS/crossmouse")).unwrap(),
            b"real-binary-bytes",
            "uninstall rollback must restore original plugin files even when overlapping with first install"
        );
        assert_eq!(repo.reload().await.len(), 1);
        assert!(!dao.get_all().unwrap().is_empty());

        db.connection()
            .execute_batch("DROP TRIGGER fail_uninstall_delete;")
            .unwrap();
    }

    #[tokio::test]
    async fn microsoft_store_channel_blocks_remote_catalog_fetch_and_downloads_and_bundled_uninstall()
     {
        let tmp = tempfile::tempdir().unwrap();
        let bundled_dir = tmp.path().join("bundled");
        let mouse_dir = bundled_dir.join("com.crosspaste.mouse");
        fs::create_dir_all(&mouse_dir).unwrap();
        fs::write(
            mouse_dir.join("manifest.json"),
            r#"{
                "id": "com.crosspaste.mouse",
                "version": "0.1.0",
                "minAppVersion": "3.0.1",
                "name": { "en": "CrossMouse" },
                "runtime": "service",
                "capabilities": ["devices.read"],
                "platforms": { "windows": { "command": ["./crossmouse.exe"] } }
            }"#,
        )
        .unwrap();

        let db = Arc::new(Database::open_in_memory().unwrap());
        let dao = Arc::new(PluginStateDao::new(db));
        let paths = Arc::new(UserDataPathProvider::new(tmp.path().to_path_buf()));
        let env = PluginEnvironment::desktop_default(
            Platform {
                name: Platform::WINDOWS.to_owned(),
                arch: "x86_64".to_owned(),
                bit_mode: 64,
                version: "11".to_owned(),
            },
            "3.0.1",
        );
        let repo = Arc::new(
            PluginRepository::with_requirement_checker(
                env,
                dao,
                paths.clone(),
                Arc::new(|_| Vec::new()),
            )
            .with_app_bundled_plugins_dir(Some(bundled_dir))
            .with_packaging_channel(PackagingChannel::MicrosoftStore),
        );
        let supervisor = Arc::new(ServicePluginSupervisor::new(
            repo.clone(),
            Arc::new(PluginSessionRegistry::new()),
            paths,
        ));

        struct CountingTransport(AtomicUsize);
        impl OfficialPluginTransport for CountingTransport {
            fn fetch_bytes<'a>(
                &'a self,
                _url: &'a str,
                _max_bytes: usize,
                _cancel_rx: &'a mut watch::Receiver<bool>,
            ) -> BoxFuture<'a, Result<Vec<u8>, PluginInstallError>> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Box::pin(async { Err(PluginInstallError::Network("must not be called".into())) })
            }

            fn download_to_file<'a>(
                &'a self,
                _url: &'a str,
                _dest_path: &'a Path,
                _expected_size: u64,
                _max_bytes: u64,
                _cancel_rx: &'a mut watch::Receiver<bool>,
                _on_progress: ProgressCallback<'a>,
            ) -> BoxFuture<'a, Result<(String, u64), PluginInstallError>> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Box::pin(async { Err(PluginInstallError::Network("must not be called".into())) })
            }
        }

        let transport = Arc::new(CountingTransport(AtomicUsize::new(0)));
        let manager = OfficialPluginManager::with_transport(
            "https://oss.crosspaste.com/plugins/com.crosspaste.mouse/latest/release-manifest.json",
            transport.clone(),
            repo.clone(),
            supervisor,
            PluginArchiveLimits::default(),
        );

        assert!(manager.is_store_managed());
        let snap = manager.refresh_catalog(true).await.unwrap();
        assert!(snap.store_managed);
        assert!(snap.catalog.is_empty());
        assert_eq!(transport.0.load(Ordering::SeqCst), 0);

        let install_res = manager
            .install_or_update(OFFICIAL_CROSSMOUSE_PLUGIN_ID)
            .await;
        assert_eq!(install_res, Err(PluginInstallError::StoreManaged));
        assert_eq!(transport.0.load(Ordering::SeqCst), 0);

        let uninstall_res = manager
            .uninstall(OFFICIAL_CROSSMOUSE_PLUGIN_ID, Some(&mouse_dir))
            .await;
        assert_eq!(
            uninstall_res,
            Err(PluginInstallError::AppBundledCannotUninstall(
                OFFICIAL_CROSSMOUSE_PLUGIN_ID.to_owned()
            ))
        );
        assert!(mouse_dir.join("manifest.json").is_file());
    }

    #[tokio::test]
    async fn direct_build_skips_remote_catalog_while_compatible_bundled_crossmouse_is_disabled() {
        let tmp = tempfile::tempdir().unwrap();
        let bundled_dir = tmp.path().join("bundled");
        let mouse_dir = bundled_dir.join("com.crosspaste.mouse");
        fs::create_dir_all(&mouse_dir).unwrap();
        fs::write(
            mouse_dir.join("manifest.json"),
            r#"{
                "id": "com.crosspaste.mouse",
                "version": "0.1.0",
                "minAppVersion": "3.0.1",
                "name": { "en": "CrossMouse" },
                "runtime": "service",
                "capabilities": ["devices.read"],
                "platforms": { "macos": { "command": ["./crossmouse"] } }
            }"#,
        )
        .unwrap();

        let db = Arc::new(Database::open_in_memory().unwrap());
        let dao = Arc::new(PluginStateDao::new(db));
        let paths = Arc::new(UserDataPathProvider::new(tmp.path().to_path_buf()));
        let env = PluginEnvironment::desktop_default(
            Platform {
                name: Platform::MACOS.to_owned(),
                arch: "arm64".to_owned(),
                bit_mode: 64,
                version: "14".to_owned(),
            },
            "3.0.1",
        );
        let repo = Arc::new(
            PluginRepository::with_requirement_checker(
                env,
                dao,
                paths.clone(),
                Arc::new(|_| Vec::new()),
            )
            .with_app_bundled_plugins_dir(Some(bundled_dir)),
        );
        let supervisor = Arc::new(ServicePluginSupervisor::new(
            repo.clone(),
            Arc::new(PluginSessionRegistry::new()),
            paths,
        ));

        struct CountingTransport(AtomicUsize);
        impl OfficialPluginTransport for CountingTransport {
            fn fetch_bytes<'a>(
                &'a self,
                _url: &'a str,
                _max_bytes: usize,
                _cancel_rx: &'a mut watch::Receiver<bool>,
            ) -> BoxFuture<'a, Result<Vec<u8>, PluginInstallError>> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Box::pin(async { Err(PluginInstallError::Network("simulated offline".into())) })
            }

            fn download_to_file<'a>(
                &'a self,
                _url: &'a str,
                _dest_path: &'a Path,
                _expected_size: u64,
                _max_bytes: u64,
                _cancel_rx: &'a mut watch::Receiver<bool>,
                _on_progress: ProgressCallback<'a>,
            ) -> BoxFuture<'a, Result<(String, u64), PluginInstallError>> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Box::pin(async { Err(PluginInstallError::Network("simulated offline".into())) })
            }
        }

        let transport = Arc::new(CountingTransport(AtomicUsize::new(0)));
        let manager = OfficialPluginManager::with_transport(
            "https://oss.crosspaste.com/plugins/com.crosspaste.mouse/latest/release-manifest.json",
            transport.clone(),
            repo.clone(),
            supervisor,
            PluginArchiveLimits::default(),
        );

        // Before explicit enablement, both automatic and forced catalog refreshes stay offline.
        manager.refresh_catalog(false).await.unwrap();
        manager.refresh_catalog(true).await.unwrap();
        assert_eq!(transport.0.load(Ordering::SeqCst), 0);

        // Once enabled, update checks resume normally.
        let plugins = repo.reload().await;
        let approval = crosspaste_plugin::PluginEnableApproval::from_manifest(
            plugins[0].manifest.as_ref().unwrap(),
        );
        repo.set_enabled(&mouse_dir, true, Some(&approval)).await;
        let _ = manager.refresh_catalog(false).await;
        assert_eq!(transport.0.load(Ordering::SeqCst), 1);

        // An incompatible bundled copy (e.g. requires newer app) still allows remote update lookup
        // even while disabled so the user can recover via update.
        repo.set_enabled(&mouse_dir, false, None).await;
        fs::write(
            mouse_dir.join("manifest.json"),
            r#"{
                "id": "com.crosspaste.mouse",
                "version": "0.1.0",
                "minAppVersion": "99.0.0",
                "name": { "en": "CrossMouse" },
                "runtime": "service",
                "capabilities": ["devices.read"],
                "platforms": { "macos": { "command": ["./crossmouse"] } }
            }"#,
        )
        .unwrap();
        repo.reload().await;
        let _ = manager.refresh_catalog(false).await;
        assert_eq!(transport.0.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn multi_plugin_catalog_defers_only_disabled_bundled_plugins_regardless_of_query_string()
    {
        let tmp = tempfile::tempdir().unwrap();
        let bundled_dir = tmp.path().join("bundled");
        let mouse_dir = bundled_dir.join("com.crosspaste.mouse");
        fs::create_dir_all(&mouse_dir).unwrap();
        fs::write(
            mouse_dir.join("manifest.json"),
            r#"{
                "id": "com.crosspaste.mouse",
                "version": "0.1.0",
                "minAppVersion": "3.0.1",
                "name": { "en": "CrossMouse" },
                "runtime": "service",
                "capabilities": ["devices.read"],
                "platforms": { "macos": { "command": ["./crossmouse"] } }
            }"#,
        )
        .unwrap();

        let db = Arc::new(Database::open_in_memory().unwrap());
        let dao = Arc::new(PluginStateDao::new(db));
        let paths = Arc::new(UserDataPathProvider::new(tmp.path().to_path_buf()));
        let env = PluginEnvironment::desktop_default(
            Platform {
                name: Platform::MACOS.to_owned(),
                arch: "arm64".to_owned(),
                bit_mode: 64,
                version: "14".to_owned(),
            },
            "3.0.1",
        );
        let repo = Arc::new(
            PluginRepository::with_requirement_checker(
                env,
                dao,
                paths.clone(),
                Arc::new(|_| Vec::new()),
            )
            .with_app_bundled_plugins_dir(Some(bundled_dir)),
        );
        let supervisor = Arc::new(ServicePluginSupervisor::new(
            repo.clone(),
            Arc::new(PluginSessionRegistry::new()),
            paths,
        ));

        let catalog_body = serde_json::json!({
            "schemaVersion": 1,
            "plugins": [
                {
                    "pluginId": "com.crosspaste.mouse",
                    "manifestUrl": "com.crosspaste.mouse/latest/release-manifest.json"
                },
                {
                    "pluginId": "com.example.other",
                    "manifestUrl": "com.example.other/latest/release-manifest.json"
                }
            ]
        })
        .to_string();
        let make_release = |plugin_id: &str, version: &str| {
            serde_json::json!({
                "schemaVersion": 1,
                "pluginId": plugin_id,
                "version": version,
                "minAppVersion": "3.0.1",
                "name": { "en": plugin_id },
                "description": { "en": "Test plugin" },
                "runtime": "service",
                "capabilities": ["devices.read"],
                "artifacts": [
                    {
                        "os": "macos",
                        "arch": ["arm64", "x64"],
                        "filename": "pkg.zip",
                        "archiveFormat": "zip",
                        "sizeBytes": 128,
                        "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                        "command": ["./run"]
                    }
                ]
            })
            .to_string()
        };

        struct RecordingTransport {
            urls: Mutex<Vec<String>>,
            responses: HashMap<String, Vec<u8>>,
        }
        impl OfficialPluginTransport for RecordingTransport {
            fn fetch_bytes<'a>(
                &'a self,
                url: &'a str,
                _max_bytes: usize,
                _cancel_rx: &'a mut watch::Receiver<bool>,
            ) -> BoxFuture<'a, Result<Vec<u8>, PluginInstallError>> {
                self.urls.lock().unwrap().push(url.to_owned());
                let response = self.responses.get(url).cloned();
                Box::pin(async move {
                    response.ok_or_else(|| PluginInstallError::Network(format!("unexpected {url}")))
                })
            }

            fn download_to_file<'a>(
                &'a self,
                _url: &'a str,
                _dest_path: &'a Path,
                _expected_size: u64,
                _max_bytes: u64,
                _cancel_rx: &'a mut watch::Receiver<bool>,
                _on_progress: ProgressCallback<'a>,
            ) -> BoxFuture<'a, Result<(String, u64), PluginInstallError>> {
                Box::pin(async { Err(PluginInstallError::Network("not used".into())) })
            }
        }

        let catalog_url = "https://oss.crosspaste.com/plugins/catalog.json?channel=stable";
        let mouse_manifest_url =
            "https://oss.crosspaste.com/plugins/com.crosspaste.mouse/latest/release-manifest.json";
        let other_manifest_url =
            "https://oss.crosspaste.com/plugins/com.example.other/latest/release-manifest.json";

        let mut responses = HashMap::new();
        responses.insert(catalog_url.to_owned(), catalog_body.into_bytes());
        responses.insert(
            mouse_manifest_url.to_owned(),
            make_release("com.crosspaste.mouse", "0.2.0").into_bytes(),
        );
        responses.insert(
            other_manifest_url.to_owned(),
            make_release("com.example.other", "1.0.0").into_bytes(),
        );
        let transport = Arc::new(RecordingTransport {
            urls: Mutex::new(Vec::new()),
            responses,
        });

        let manager = OfficialPluginManager::with_transport(
            catalog_url,
            transport.clone(),
            repo.clone(),
            supervisor,
            PluginArchiveLimits::default(),
        );

        // 1. With bundled CrossMouse disabled, `catalog.json?channel=stable` still refreshes
        //    other plugins while never fetching CrossMouse's sub-manifest.
        let snap1 = manager.refresh_catalog(true).await.unwrap();
        assert!(snap1.catalog.contains_key("com.example.other"));
        assert!(!snap1.catalog.contains_key("com.crosspaste.mouse"));
        {
            let fetched = transport.urls.lock().unwrap();
            assert_eq!(
                fetched.as_slice(),
                &[catalog_url.to_owned(), other_manifest_url.to_owned()]
            );
        }

        // 1b. Installing `com.example.other` from the multi-plugin catalog must only fetch
        //     the catalog index and `com.example.other`'s sub-manifest — never CrossMouse's
        //     sub-manifest while bundled CrossMouse is disabled.
        transport.urls.lock().unwrap().clear();
        let install_other_err = manager
            .install_or_update("com.example.other")
            .await
            .expect_err("mock download_to_file returns sentinel error after manifest resolution");
        assert!(matches!(
            install_other_err,
            PluginInstallError::Network(ref msg) if msg == "not used"
        ));
        {
            let fetched = transport.urls.lock().unwrap();
            assert_eq!(
                fetched.as_slice(),
                &[catalog_url.to_owned(), other_manifest_url.to_owned()]
            );
        }

        // 2. Once bundled CrossMouse is enabled, even a non-forced refresh bypasses the partial
        //    cache and fetches CrossMouse's sub-manifest.
        let plugins = repo.reload().await;
        let approval = crosspaste_plugin::PluginEnableApproval::from_manifest(
            plugins[0].manifest.as_ref().unwrap(),
        );
        repo.set_enabled(&mouse_dir, true, Some(&approval)).await;
        let snap2 = manager.refresh_catalog(false).await.unwrap();
        assert!(snap2.catalog.contains_key("com.example.other"));
        assert!(snap2.catalog.contains_key("com.crosspaste.mouse"));
        {
            let fetched = transport.urls.lock().unwrap();
            assert!(fetched.iter().any(|u| u == mouse_manifest_url));
        }

        // 3. Single CrossMouse manifest URL with a query string still stays completely offline
        //    while bundled CrossMouse is disabled.
        repo.set_enabled(&mouse_dir, false, None).await;
        let single_transport = Arc::new(RecordingTransport {
            urls: Mutex::new(Vec::new()),
            responses: HashMap::new(),
        });
        let single_mgr = OfficialPluginManager::with_transport(
            "https://oss.crosspaste.com/plugins/com.crosspaste.mouse/latest/release-manifest.json?channel=stable",
            single_transport.clone(),
            repo.clone(),
            Arc::new(ServicePluginSupervisor::new(
                repo,
                Arc::new(PluginSessionRegistry::new()),
                Arc::new(UserDataPathProvider::new(tmp.path().to_path_buf())),
            )),
            PluginArchiveLimits::default(),
        );
        single_mgr.refresh_catalog(true).await.unwrap();
        assert!(single_transport.urls.lock().unwrap().is_empty());
    }
}
