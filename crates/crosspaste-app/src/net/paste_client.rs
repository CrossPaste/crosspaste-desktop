//! Port of Kotlin `PasteClient` with its `ClientEncryptPlugin` and `ClientDecryptPlugin`, plus
//! Protocol v4 Per-Peer mTLS / SPKI-pinned HTTP client pooling.
//!
//! For legacy v3 plaintext peers, a request for a [`Target`] with `secure` set has its body
//! encrypted for that peer, and a successful response decrypted: a JSON one whole, an
//! `application/octet-stream` one record by record. Pairing v3 requests have no target and are
//! never application-layer encrypted.
//!
//! For Protocol v4 peers (pinned SPKI SHA-256 / `min_transport_version >= 4`), `PasteClient`
//! automatically selects a per-`(peer_id, spki)` TLS 1.3 mTLS `reqwest::Client`, upgrades the
//! request URL to `https://`, and disables application-layer `secure: 1` / AES-CBC.
//!
//! An encrypted request body is always sent as `application/json`, as Kotlin's encrypt plugin
//! does even for `postBinary`: a route cannot tell binary from JSON by the request type. A
//! binary response, on the other hand, must be `application/octet-stream`, or neither side
//! decrypts it as records.
//!
//! Bodies are read whole before they are returned, as Kotlin's decrypt plugin and every Kotlin
//! caller do; the largest is a 16 MiB file chunk.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Bytes;

use crosspaste_core::dto::pull::{FILE_PULL_PATH, ICON_PULL_PREFIX};
use crosspaste_core::dto::push::{
    FILE_PUSH_PATH, ICON_PUSH_PREFIX, PUSH_COMPLETE_PATH, PUSH_PREPARE_PATH,
};
use crosspaste_core::exception::StandardErrorCode;
use crosspaste_crypto::{SecureMessageProcessor, SpkiSha256};
use reqwest::header::{ACCEPT_ENCODING, CONTENT_TYPE, HeaderMap, HeaderValue};
use reqwest::{RequestBuilder, StatusCode};
use serde::Serialize;

use crate::concurrency::lock;
use crate::net::HostAndPort;
use crate::net::client_error::{ClientApiError, ClientApiResult, classify};
use crate::net::plugin::encrypted_http_body::{
    ChunkedResponseDecoder, EncryptedBodyError, MAX_JSON_RESPONSE_CIPHERTEXT_SIZE,
    decrypt_json_response, too_large,
};
use crate::net::response::has_content_type;
use crate::net::sync_api::{ENDPOINT_PROOF_PREFIX, MAX_TRANSPORT_VERSION};
use crate::net::tls::{build_pinned_client_config, build_unpinned_client_config};
use crate::secure::SecureStore;

/// Push responses contain session metadata, an error, or up to 16,384 missing indexes.
/// Even the longest valid index list fits within this bound.
const MAX_PUSH_RESPONSE_BYTES: usize = 128 * 1024;

pub use crate::protocol::{HEADER_APP_INSTANCE_ID, HEADER_SECURE, HEADER_TARGET_APP_INSTANCE_ID};

/// Kotlin `HttpTimeout.requestTimeoutMillis` and the `post`/`get` default.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_millis(3000);
/// Bounded connect + TLS handshake timeout for fast TLS-First probes (e.g. 500 ms `/sync/telnet`),
/// leaving the remaining half of the caller's budget for plaintext fallback against legacy v3
/// plaintext HTTP servers that buffer binary TLS ClientHello bytes instead of returning HTTP 400
/// (such as HarmonyOS 2.3.0's ArkTS `HttpServer`).
const FAST_TLS_PROBE_CONNECT_TIMEOUT: Duration = Duration::from_millis(250);
/// Bounded connect + TLS handshake timeout for standard/slow TLS-First probes (e.g. 2–3 s
/// `/sync/telnet`, `/sync/syncInfo`, `/sync/showPairingCode`, `/sync/pairing/v3/intent`).
const STANDARD_TLS_PROBE_CONNECT_TIMEOUT: Duration = Duration::from_millis(500);
/// Threshold separating fast probes (`FAST_TIMEOUT`) from standard/slow probes.
const FAST_TLS_PROBE_THRESHOLD: Duration = Duration::from_millis(1000);

/// The peer a sync request is for: Kotlin's `targetAppInstanceId` header, plus `secure: 1`
/// when encrypted sync is enabled on a plaintext v3 transport.
#[derive(Debug, Clone, Copy)]
pub struct Target<'a> {
    pub app_instance_id: &'a str,
    pub secure: bool,
}

/// A response whose body has been read, and decrypted when it was application-layer encrypted.
#[derive(Debug)]
pub struct PasteResponse {
    pub url: String,
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
    pub remote_addr: Option<SocketAddr>,
}

/// Resolved outbound transport mode for a paired peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PeerTransport {
    Plaintext,
    PinnedTls(SpkiSha256),
}

/// Classification of an unpinned TLS-First probe error.
#[derive(Debug)]
pub(crate) enum TlsProbeError {
    /// TCP reached the port, then TLS handshake failed (e.g. legacy v3 plaintext HTTP peer).
    FallbackEligible(ClientApiError),
    /// TCP refused/unreachable, DNS failed, timed out, or non-fallback error.
    Terminal(ClientApiError),
}

/// Resolved target for an unpinned TLS-First probe, keeping DNS resolution inside the caller's
/// overall deadline and completely separate from the short TLS handshake connect timeout.
#[derive(Debug, Clone)]
pub(crate) enum ResolvedProbeTarget {
    /// Original host is already an IP literal; no DNS lookup is required.
    IpLiteral,
    /// Hostname resolved to concrete socket addresses before starting the TLS handshake timer.
    Domain {
        domain: String,
        addrs: Vec<SocketAddr>,
    },
}

type BoxDnsFuture = Pin<Box<dyn Future<Output = std::io::Result<Vec<SocketAddr>>> + Send>>;
type DnsResolverFn = dyn Fn(String, u16) -> BoxDnsFuture + Send + Sync;

fn default_dns_resolver(host: String, port: u16) -> BoxDnsFuture {
    Box::pin(async move {
        let addrs = tokio::net::lookup_host((host.as_str(), port))
            .await?
            .collect::<Vec<_>>();
        Ok(addrs)
    })
}

struct PeerTlsPool {
    revision: u64,
    clients: HashMap<(String, SpkiSha256), reqwest::Client>,
}

struct EncryptedPeersCache {
    revision: u64,
    peers: HashSet<String>,
}

pub struct PasteClient {
    app_instance_id: String,
    secure_store: Arc<SecureStore>,
    plaintext_client: reqwest::Client,
    unpinned_tls_fast_client: reqwest::Client,
    unpinned_tls_client: reqwest::Client,
    dns_resolver: Arc<DnsResolverFn>,
    peer_tls_clients: Mutex<PeerTlsPool>,
    /// Legacy v3 peers that rejected an unencrypted request with `DECRYPT_FAIL` because their
    /// local `enableEncryptSync` requires encrypted transport (Kotlin `#5355`). Shared across
    /// pull, push, and live paste delivery so all routes skip extra plaintext round-trips.
    encrypted_peers: Mutex<EncryptedPeersCache>,
}

impl PasteClient {
    pub fn new(app_instance_id: String, secure_store: Arc<SecureStore>) -> Self {
        let plaintext_client = base_client_builder(false)
            // Plaintext LAN client never needs OS CA roots; bypassing OS root loading avoids
            // startup panics on minimal Linux hosts without `ca-certificates`.
            .tls_certs_only([])
            .build()
            .expect("plaintext HTTP client always builds");

        let (unpinned_tls_fast_config, _) =
            build_unpinned_client_config(None).expect("unpinned TLS 1.3 client config builds");
        let unpinned_tls_fast_client = base_client_builder(true)
            .connect_timeout(FAST_TLS_PROBE_CONNECT_TIMEOUT)
            .tls_backend_preconfigured(unpinned_tls_fast_config)
            .build()
            .expect("fast unpinned TLS HTTP client always builds");

        let (unpinned_tls_config, _) =
            build_unpinned_client_config(None).expect("unpinned TLS 1.3 client config builds");
        let unpinned_tls_client = base_client_builder(true)
            .connect_timeout(STANDARD_TLS_PROBE_CONNECT_TIMEOUT)
            .tls_backend_preconfigured(unpinned_tls_config)
            .build()
            .expect("unpinned TLS HTTP client always builds");

        let revision = secure_store.transport_revision();
        Self {
            app_instance_id,
            secure_store,
            plaintext_client,
            unpinned_tls_fast_client,
            unpinned_tls_client,
            dns_resolver: Arc::new(default_dns_resolver),
            peer_tls_clients: Mutex::new(PeerTlsPool {
                revision,
                clients: HashMap::new(),
            }),
            encrypted_peers: Mutex::new(EncryptedPeersCache {
                revision,
                peers: HashSet::new(),
            }),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_dns_resolver<F, Fut>(mut self, resolver: F) -> Self
    where
        F: Fn(String, u16) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = std::io::Result<Vec<SocketAddr>>> + Send + 'static,
    {
        self.dns_resolver = Arc::new(move |host, port| Box::pin(resolver(host, port)));
        self
    }

    /// Resolves `host:port` under the caller's overall `timeout` budget before any short-timeout
    /// unpinned TLS-First probe starts. IP literals bypass DNS completely.
    pub(crate) async fn resolve_probe_target(
        &self,
        host: &str,
        port: u16,
        timeout: Duration,
    ) -> ClientApiResult<ResolvedProbeTarget> {
        let bare = host.trim_start_matches('[').trim_end_matches(']');
        if bare.parse::<IpAddr>().is_ok() {
            return Ok(ResolvedProbeTarget::IpLiteral);
        }
        let domain = bare.to_owned();
        let resolved = tokio::time::timeout(timeout, (self.dns_resolver)(domain.clone(), port))
            .await
            .map_err(|_| ClientApiError::RequestTimeout)?
            .map_err(|e| {
                tracing::debug!("DNS lookup failed for {domain}:{port}: {e}");
                ClientApiError::UnknownError
            })?;
        if resolved.is_empty() {
            tracing::debug!("DNS lookup returned no addresses for {domain}:{port}");
            return Err(ClientApiError::UnknownError);
        }
        Ok(ResolvedProbeTarget::Domain {
            domain,
            addrs: resolved,
        })
    }

    fn plaintext_client_for_probe(
        &self,
        resolved: &ResolvedProbeTarget,
    ) -> ClientApiResult<Cow<'_, reqwest::Client>> {
        match resolved {
            ResolvedProbeTarget::IpLiteral => Ok(Cow::Borrowed(&self.plaintext_client)),
            ResolvedProbeTarget::Domain { domain, addrs } => base_client_builder(false)
                .tls_certs_only([])
                .resolve_to_addrs(domain, addrs)
                .build()
                .map(Cow::Owned)
                .map_err(|e| {
                    tracing::error!("Failed to build resolved plaintext HTTP client: {e}");
                    ClientApiError::UnknownError
                }),
        }
    }

    fn unpinned_tls_client_for_probe(
        &self,
        resolved: &ResolvedProbeTarget,
        connect_timeout_basis: Duration,
        request_timeout: Duration,
    ) -> Result<Cow<'_, reqwest::Client>, TlsProbeError> {
        let basis_connect = tls_probe_connect_timeout(connect_timeout_basis);
        let connect_budget = if request_timeout > basis_connect {
            basis_connect
        } else {
            tls_probe_connect_timeout(request_timeout)
        };
        match resolved {
            ResolvedProbeTarget::IpLiteral if connect_budget == FAST_TLS_PROBE_CONNECT_TIMEOUT => {
                Ok(Cow::Borrowed(&self.unpinned_tls_fast_client))
            }
            ResolvedProbeTarget::IpLiteral
                if connect_budget == STANDARD_TLS_PROBE_CONNECT_TIMEOUT =>
            {
                Ok(Cow::Borrowed(&self.unpinned_tls_client))
            }
            _ => {
                let (tls_config, _) = build_unpinned_client_config(None).map_err(|e| {
                    tracing::error!("Failed to build unpinned TLS client config: {e}");
                    TlsProbeError::Terminal(ClientApiError::UnknownError)
                })?;
                let mut builder = base_client_builder(true)
                    .connect_timeout(connect_budget)
                    .tls_backend_preconfigured(tls_config);
                if let ResolvedProbeTarget::Domain { domain, addrs } = resolved {
                    builder = builder.resolve_to_addrs(domain, addrs);
                }
                builder.build().map(Cow::Owned).map_err(|e| {
                    tracing::error!("Failed to build resolved unpinned TLS HTTP client: {e}");
                    TlsProbeError::Terminal(ClientApiError::UnknownError)
                })
            }
        }
    }

    pub(crate) fn app_instance_id(&self) -> &str {
        &self.app_instance_id
    }

    pub(crate) fn secure_store(&self) -> &Arc<SecureStore> {
        &self.secure_store
    }

    /// Resolves whether outbound requests to `peer_app_instance_id` must use pinned mTLS or
    /// legacy v3 plaintext. Fails closed if the peer is ratcheted to v4+ without a pinned SPKI or
    /// if the security database cannot be read.
    pub(crate) fn resolve_peer_transport(
        &self,
        peer_app_instance_id: &str,
    ) -> ClientApiResult<PeerTransport> {
        let security = self
            .secure_store
            .get_peer_transport_security(peer_app_instance_id)
            .map_err(|e| {
                tracing::error!(
                    peer = %peer_app_instance_id,
                    "Failed to read peer transport security: {e}"
                );
                ClientApiError::UnknownError
            })?;
        match security {
            Some(entry) if entry.min_transport_version >= MAX_TRANSPORT_VERSION => {
                match entry.pinned_spki_sha256 {
                    Some(spki) => Ok(PeerTransport::PinnedTls(spki)),
                    None => {
                        tracing::error!(
                            peer = %peer_app_instance_id,
                            min_version = entry.min_transport_version,
                            "Ratcheted peer missing pinned SPKI; refusing plaintext fallback"
                        );
                        Err(ClientApiError::with_code(
                            StandardErrorCode::UNTRUSTED_IDENTITY,
                            "Pinned TLS certificate missing for ratcheted peer",
                        ))
                    }
                }
            }
            Some(entry) => match entry.pinned_spki_sha256 {
                Some(spki) => Ok(PeerTransport::PinnedTls(spki)),
                None => Ok(PeerTransport::Plaintext),
            },
            None => Ok(PeerTransport::Plaintext),
        }
    }

    /// Returns `true` when `peer_app_instance_id` uses TLS (pinned or ratcheted to v4+).
    /// Fails closed (`true`) if reading transport security fails so callers never downgrade to
    /// plaintext on a storage error.
    pub fn peer_uses_tls(&self, peer_app_instance_id: &str) -> bool {
        !matches!(
            self.resolve_peer_transport(peer_app_instance_id),
            Ok(PeerTransport::Plaintext)
        )
    }

    /// Builds `https://...` or `http://...` for a paired peer based on its current transport mode.
    pub fn peer_url(&self, peer_app_instance_id: &str, to: &HostAndPort, path: &str) -> String {
        to.url_for_tls(path, self.peer_uses_tls(peer_app_instance_id))
    }

    /// Returns whether `peer_app_instance_id` is eligible for a one-shot encrypted retry after
    /// receiving `DECRYPT_FAIL` over non-TLS plaintext (`#5355`): the peer is not using TLS and
    /// we hold its paired crypt public key locally.
    pub(crate) fn can_retry_encrypted_plaintext(&self, peer_app_instance_id: &str) -> bool {
        !self.peer_uses_tls(peer_app_instance_id)
            && self
                .secure_store
                .exist_crypt_public_key(peer_app_instance_id)
                .unwrap_or(false)
    }

    /// Returns whether a failed encrypted retry still proves the peer accepted the encrypted
    /// channel (an application-level `Failure` other than `DECRYPT_FAIL` / `ENCRYPT_FAIL`),
    /// rather than failing decryption or hitting a transport/network error.
    pub(crate) fn should_remember_encrypted_peer_on_retry_error(error: &ClientApiError) -> bool {
        matches!(
            error,
            ClientApiError::Failure(fail)
                if fail.error_code != StandardErrorCode::DECRYPT_FAIL.code()
                    && fail.error_code != StandardErrorCode::ENCRYPT_FAIL.code()
        )
    }

    /// Returns whether `peer_app_instance_id` previously required application-layer encryption on
    /// a non-TLS v3 transport (`#5355`). Automatically prunes entries whose credentials were
    /// revoked or upgraded to TLS whenever `SecureStore::transport_revision` advances.
    pub(crate) fn peer_requires_encrypt_sync(&self, peer_app_instance_id: &str) -> bool {
        let current_rev = self.secure_store.transport_revision();
        let mut cache = lock(&self.encrypted_peers);
        if cache.revision != current_rev {
            cache
                .peers
                .retain(|peer| self.can_retry_encrypted_plaintext(peer));
            cache.revision = current_rev;
        }
        cache.peers.contains(peer_app_instance_id)
    }

    /// Remembers that `peer_app_instance_id` requires application-layer encryption on non-TLS
    /// transports so subsequent pull, push, and live paste calls skip the plaintext round-trip.
    pub(crate) fn remember_peer_requires_encrypt_sync(&self, peer_app_instance_id: &str) {
        if !self.can_retry_encrypted_plaintext(peer_app_instance_id) {
            return;
        }
        let current_rev = self.secure_store.transport_revision();
        let mut cache = lock(&self.encrypted_peers);
        if cache.revision != current_rev {
            cache
                .peers
                .retain(|peer| self.can_retry_encrypted_plaintext(peer));
            cache.revision = current_rev;
        }
        cache.peers.insert(peer_app_instance_id.to_owned());
    }

    /// Evicts any pooled pinned-TLS HTTP clients and cached `#5355` encryption hints for
    /// `peer_app_instance_id` immediately so rotated pins or re-paired peers never reuse stale
    /// connection or encryption state.
    pub(crate) fn invalidate_peer_tls_pool(&self, peer_app_instance_id: &str) {
        lock(&self.encrypted_peers)
            .peers
            .remove(peer_app_instance_id);
        let mut pool = lock(&self.peer_tls_clients);
        pool.clients
            .retain(|(cached_peer, _), _| cached_peer != peer_app_instance_id);
        pool.revision = self.secure_store.transport_revision();
    }

    fn pinned_tls_client(
        &self,
        peer_app_instance_id: &str,
        spki: SpkiSha256,
    ) -> ClientApiResult<reqwest::Client> {
        let current_rev = self.secure_store.transport_revision();
        let mut pool = lock(&self.peer_tls_clients);
        if pool.revision != current_rev {
            pool.clients.retain(|(cached_peer, cached_spki), _| {
                self.secure_store
                    .get_peer_transport_security(cached_peer)
                    .ok()
                    .flatten()
                    .and_then(|entry| entry.pinned_spki_sha256)
                    == Some(*cached_spki)
            });
            pool.revision = current_rev;
        }
        let key = (peer_app_instance_id.to_owned(), spki);
        if let Some(client) = pool.clients.get(&key) {
            return Ok(client.clone());
        }
        let tls_config = build_pinned_client_config(spki, self.secure_store.tls_identity())
            .map_err(|e| {
                tracing::error!(
                    peer = %peer_app_instance_id,
                    "Failed to build pinned TLS client config: {e}"
                );
                ClientApiError::UnknownError
            })?;
        let client = base_client_builder(true)
            .tls_backend_preconfigured(tls_config)
            .build()
            .map_err(|e| {
                tracing::error!(
                    peer = %peer_app_instance_id,
                    "Failed to build pinned TLS HTTP client: {e}"
                );
                ClientApiError::UnknownError
            })?;
        pool.clients.insert(key, client.clone());
        Ok(client)
    }

    fn select_client_and_url<'a>(
        &self,
        url: &'a str,
        target: Option<Target<'_>>,
    ) -> ClientApiResult<(reqwest::Client, Cow<'a, str>, bool)> {
        if let Some(target) = target {
            match self.resolve_peer_transport(target.app_instance_id)? {
                PeerTransport::PinnedTls(spki) => {
                    let client = self.pinned_tls_client(target.app_instance_id, spki)?;
                    return Ok((client, ensure_https_url(url), true));
                }
                PeerTransport::Plaintext => {
                    if is_https_url(url) {
                        tracing::warn!(
                            peer = %target.app_instance_id,
                            "Refusing targeted HTTPS request without a pinned peer certificate"
                        );
                        return Err(ClientApiError::with_code(
                            StandardErrorCode::UNTRUSTED_IDENTITY,
                            "Pinned TLS certificate missing for HTTPS peer request",
                        ));
                    }
                    return Ok((self.plaintext_client.clone(), Cow::Borrowed(url), false));
                }
            }
        }
        if is_https_url(url) {
            Ok((self.unpinned_tls_client.clone(), Cow::Borrowed(url), true))
        } else {
            Ok((self.plaintext_client.clone(), Cow::Borrowed(url), false))
        }
    }

    fn select_client_and_parsed_url(
        &self,
        url: reqwest::Url,
        target: Target<'_>,
    ) -> ClientApiResult<(reqwest::Client, reqwest::Url, bool)> {
        match self.resolve_peer_transport(target.app_instance_id)? {
            PeerTransport::PinnedTls(spki) => {
                let client = self.pinned_tls_client(target.app_instance_id, spki)?;
                let url = ensure_https_parsed_url(url)?;
                Ok((client, url, true))
            }
            PeerTransport::Plaintext => {
                if url.scheme() == "https" {
                    tracing::warn!(
                        peer = %target.app_instance_id,
                        "Refusing targeted HTTPS request without a pinned peer certificate"
                    );
                    return Err(ClientApiError::with_code(
                        StandardErrorCode::UNTRUSTED_IDENTITY,
                        "Pinned TLS certificate missing for HTTPS peer request",
                    ));
                }
                Ok((self.plaintext_client.clone(), url, false))
            }
        }
    }

    /// Posts `message` as JSON to `url`.
    pub async fn post<T: Serialize + ?Sized>(
        &self,
        message: &T,
        target: Option<Target<'_>>,
        url: &str,
        timeout: Duration,
    ) -> ClientApiResult<PasteResponse> {
        self.post_json(message, target, url, timeout, HeaderMap::new(), None)
            .await
    }

    pub async fn post_push_json<T: Serialize + ?Sized>(
        &self,
        message: &T,
        target: Target<'_>,
        url: &str,
        timeout: Duration,
        headers: HeaderMap,
    ) -> ClientApiResult<PasteResponse> {
        self.post_json(
            message,
            Some(target),
            url,
            timeout,
            headers,
            Some(MAX_PUSH_RESPONSE_BYTES),
        )
        .await
    }

    pub(crate) async fn post_json<T: Serialize + ?Sized>(
        &self,
        message: &T,
        target: Option<Target<'_>>,
        url: &str,
        timeout: Duration,
        headers: HeaderMap,
        response_limit: Option<usize>,
    ) -> ClientApiResult<PasteResponse> {
        let json = serde_json::to_vec(message).map_err(|e| {
            tracing::error!("request body does not serialize: {e}");
            ClientApiError::UnknownError
        })?;
        let (client, resolved_url, use_tls) = self.select_client_and_url(url, target)?;
        let request = client
            .post(resolved_url.as_ref())
            .headers(headers)
            .timeout(timeout);
        self.send(
            request,
            Some((Bytes::from(json), "application/json")),
            target,
            use_tls,
            response_limit,
        )
        .await
    }

    /// Kotlin `postBinary`. Plaintext secure requests still use JSON as their content type;
    /// TLS requests send the raw binary bytes directly.
    pub async fn post_binary(
        &self,
        bytes: Vec<u8>,
        content_type: &'static str,
        target: Target<'_>,
        url: &str,
        timeout: Duration,
        headers: HeaderMap,
    ) -> ClientApiResult<PasteResponse> {
        self.post_binary_bytes(
            Bytes::from(bytes),
            content_type,
            target,
            url,
            timeout,
            headers,
        )
        .await
    }

    /// Reference-counted counterpart to [`Self::post_binary`] so encrypted retry paths can resend
    /// large file chunks without copying the payload buffer.
    pub(crate) async fn post_binary_bytes(
        &self,
        bytes: Bytes,
        content_type: &'static str,
        target: Target<'_>,
        url: &str,
        timeout: Duration,
        headers: HeaderMap,
    ) -> ClientApiResult<PasteResponse> {
        let (client, resolved_url, use_tls) = self.select_client_and_url(url, Some(target))?;
        let request = client
            .post(resolved_url.as_ref())
            .headers(headers)
            .timeout(timeout);
        self.send(
            request,
            Some((bytes, content_type)),
            Some(target),
            use_tls,
            Some(MAX_PUSH_RESPONSE_BYTES),
        )
        .await
    }

    /// Plaintext JSON POST reusing an already-resolved probe target (avoids repeating slow DNS on
    /// TLS-First fallback).
    pub(crate) async fn post_json_resolved<T: Serialize + ?Sized>(
        &self,
        message: &T,
        url: &str,
        resolved: &ResolvedProbeTarget,
        timeout: Duration,
        headers: HeaderMap,
    ) -> ClientApiResult<PasteResponse> {
        let json = serde_json::to_vec(message).map_err(|e| {
            tracing::error!("request body does not serialize: {e}");
            ClientApiError::UnknownError
        })?;
        let client = self.plaintext_client_for_probe(resolved)?;
        let request = client.post(url).headers(headers).timeout(timeout);
        self.send(
            request,
            Some((Bytes::from(json), "application/json")),
            None,
            false,
            None,
        )
        .await
    }

    pub async fn get(
        &self,
        target: Option<Target<'_>>,
        url: &str,
        timeout: Duration,
    ) -> ClientApiResult<PasteResponse> {
        self.get_with_headers(target, HeaderMap::new(), url, timeout)
            .await
    }

    /// A GET with extra request headers (Kotlin's `headersBuilder`).
    pub async fn get_with_headers(
        &self,
        target: Option<Target<'_>>,
        headers: HeaderMap,
        url: &str,
        timeout: Duration,
    ) -> ClientApiResult<PasteResponse> {
        let (client, resolved_url, use_tls) = self.select_client_and_url(url, target)?;
        let request = client
            .get(resolved_url.as_ref())
            .headers(headers)
            .timeout(timeout);
        self.send(request, None, target, use_tls, None).await
    }

    pub(crate) async fn get_bounded(
        &self,
        target: Target<'_>,
        url: reqwest::Url,
        timeout: Duration,
        response_limit: usize,
    ) -> ClientApiResult<PasteResponse> {
        let (client, resolved_url, use_tls) = self.select_client_and_parsed_url(url, target)?;
        let request = client.get(resolved_url).timeout(timeout);
        self.send(request, None, Some(target), use_tls, Some(response_limit))
            .await
    }

    /// Plaintext GET reusing an already-resolved probe target (avoids repeating slow DNS on
    /// TLS-First fallback).
    pub(crate) async fn get_with_headers_resolved(
        &self,
        headers: HeaderMap,
        url: &str,
        resolved: &ResolvedProbeTarget,
        timeout: Duration,
    ) -> ClientApiResult<PasteResponse> {
        let client = self.plaintext_client_for_probe(resolved)?;
        let request = client.get(url).headers(headers).timeout(timeout);
        self.send(request, None, None, false, None).await
    }

    /// Sends an unpinned TLS GET request against an already-resolved target and classifies whether
    /// a failure is eligible for a legacy v3 plaintext fallback.
    ///
    /// `connect_timeout_basis` selects the connect-timeout tier (and matching prebuilt TLS client
    /// pool for IP literals) before microsecond deadline deductions on an initial IP probe, while
    /// `request_timeout` always caps total request duration.
    pub(crate) async fn get_unpinned_tls_probe_resolved(
        &self,
        headers: HeaderMap,
        url: &str,
        resolved: &ResolvedProbeTarget,
        connect_timeout_basis: Duration,
        request_timeout: Duration,
    ) -> Result<PasteResponse, TlsProbeError> {
        let client =
            self.unpinned_tls_client_for_probe(resolved, connect_timeout_basis, request_timeout)?;
        let request = client
            .get(url)
            .headers(headers)
            .header(HEADER_APP_INSTANCE_ID, &self.app_instance_id)
            .timeout(request_timeout);
        let response = request.send().await.map_err(|error| {
            let eligible = is_tls_fallback_eligible(&error);
            let classified = classify(error);
            if eligible {
                TlsProbeError::FallbackEligible(classified)
            } else {
                TlsProbeError::Terminal(classified)
            }
        })?;
        let url = response.url().to_string();
        let status = response.status();
        let headers = response.headers().clone();
        let remote_addr = response.remote_addr();
        let body = response
            .bytes()
            .await
            .map_err(|error| TlsProbeError::Terminal(classify(error)))?
            .to_vec();
        Ok(PasteResponse {
            url,
            status,
            headers,
            body,
            remote_addr,
        })
    }

    /// Sends a pinned mTLS GET request for `peer_app_instance_id` without attaching
    /// `targetAppInstanceId` (used for `/sync/telnet` probing against ratcheted peers).
    pub(crate) async fn get_pinned_tls_with_headers(
        &self,
        peer_app_instance_id: &str,
        headers: HeaderMap,
        url: &str,
        timeout: Duration,
    ) -> ClientApiResult<PasteResponse> {
        let spki = match self.resolve_peer_transport(peer_app_instance_id)? {
            PeerTransport::PinnedTls(spki) => spki,
            PeerTransport::Plaintext => {
                return Err(ClientApiError::with_code(
                    StandardErrorCode::UNTRUSTED_IDENTITY,
                    "Peer does not have a pinned TLS certificate",
                ));
            }
        };
        let client = self.pinned_tls_client(peer_app_instance_id, spki)?;
        let resolved_url = ensure_https_url(url);
        let request = client
            .get(resolved_url.as_ref())
            .headers(headers)
            .timeout(timeout);
        self.send(request, None, None, true, None).await
    }

    /// Sends a one-shot unpinned TLS 1.3 GET (strictly `https://`, zero plaintext fallback),
    /// optionally presenting this device's mTLS client certificate, and returns the response
    /// together with the server certificate's observed SPKI SHA-256.
    pub(crate) async fn get_unpinned_tls_with_spki(
        &self,
        url: &str,
        headers: HeaderMap,
        present_client_cert: bool,
        timeout: Duration,
    ) -> ClientApiResult<(PasteResponse, SpkiSha256)> {
        let client_identity =
            present_client_cert.then(|| self.secure_store.tls_identity().as_ref());
        let (tls_config, recorder) =
            build_unpinned_client_config(client_identity).map_err(|e| {
                tracing::error!("Failed to build unpinned TLS client config: {e}");
                ClientApiError::UnknownError
            })?;
        let client = base_client_builder(true)
            .tls_backend_preconfigured(tls_config)
            .build()
            .map_err(|e| {
                tracing::error!("Failed to build unpinned TLS HTTP client: {e}");
                ClientApiError::UnknownError
            })?;
        let request = client
            .get(ensure_https_url(url).as_ref())
            .headers(headers)
            .header(HEADER_APP_INSTANCE_ID, &self.app_instance_id)
            .timeout(timeout);
        let response = request.send().await.map_err(classify)?;
        let observed_spki = recorder.observed_spki().ok_or_else(|| {
            tracing::error!("Unpinned TLS GET completed without observing server certificate");
            ClientApiError::UnknownError
        })?;
        let url = response.url().to_string();
        let status = response.status();
        let headers = response.headers().clone();
        let remote_addr = response.remote_addr();
        let body = response.bytes().await.map_err(classify)?.to_vec();
        Ok((
            PasteResponse {
                url,
                status,
                headers,
                body,
                remote_addr,
            },
            observed_spki,
        ))
    }

    /// Sends a one-shot anonymous or mTLS unpinned TLS 1.3 GET (zero plaintext fallback).
    pub(crate) async fn get_unpinned_tls(
        &self,
        url: &str,
        headers: HeaderMap,
        present_client_cert: bool,
        timeout: Duration,
    ) -> ClientApiResult<PasteResponse> {
        self.get_unpinned_tls_with_spki(url, headers, present_client_cert, timeout)
            .await
            .map(|(response, _)| response)
    }

    /// Sends a one-shot unpinned mTLS GET (presenting this device's client certificate) and
    /// returns the response together with the server certificate's observed SPKI SHA-256.
    pub(crate) async fn get_recording_mtls(
        &self,
        target_app_instance_id: &str,
        url: &str,
        timeout: Duration,
    ) -> ClientApiResult<(PasteResponse, SpkiSha256)> {
        let mut headers = HeaderMap::new();
        if let Ok(value) = HeaderValue::from_str(target_app_instance_id) {
            headers.insert(HEADER_TARGET_APP_INSTANCE_ID, value);
        }
        self.get_unpinned_tls_with_spki(url, headers, true, timeout)
            .await
    }

    /// Sends a GET over a one-shot TLS 1.3 mTLS client strictly pinned to `expected_server_spki`
    /// without caching the client in `peer_tls_clients` (used for 2-Step bootstrap challenge
    /// against an existing or candidate rotated server SPKI).
    pub(crate) async fn get_session_pinned_mtls(
        &self,
        expected_server_spki: SpkiSha256,
        target_app_instance_id: Option<&str>,
        headers: HeaderMap,
        url: &str,
        timeout: Duration,
    ) -> ClientApiResult<PasteResponse> {
        let tls_config =
            build_pinned_client_config(expected_server_spki, self.secure_store.tls_identity())
                .map_err(|e| {
                    tracing::error!("Failed to build session-pinned mTLS client config: {e}");
                    ClientApiError::UnknownError
                })?;
        let client = base_client_builder(true)
            .tls_backend_preconfigured(tls_config)
            .build()
            .map_err(|e| {
                tracing::error!("Failed to build session-pinned mTLS HTTP client: {e}");
                ClientApiError::UnknownError
            })?;
        let mut request = client
            .get(ensure_https_url(url).as_ref())
            .headers(headers)
            .header(HEADER_APP_INSTANCE_ID, &self.app_instance_id)
            .timeout(timeout);
        if let Some(target_id) = target_app_instance_id {
            request = request.header(HEADER_TARGET_APP_INSTANCE_ID, target_id);
        }
        let response = request.send().await.map_err(classify)?;
        let url = response.url().to_string();
        let status = response.status();
        let headers = response.headers().clone();
        let remote_addr = response.remote_addr();
        let body = response.bytes().await.map_err(classify)?.to_vec();
        Ok(PasteResponse {
            url,
            status,
            headers,
            body,
            remote_addr,
        })
    }

    /// Sends a one-shot unpinned mTLS JSON POST (presenting this device's client certificate)
    /// against an already-resolved target, returning the response and observed server SPKI SHA-256,
    /// or classifying whether a failure is eligible for a legacy v3 plaintext fallback.
    pub(crate) async fn post_recording_mtls_resolved<T: Serialize + ?Sized>(
        &self,
        message: &T,
        headers: HeaderMap,
        url: &str,
        resolved: &ResolvedProbeTarget,
        timeout: Duration,
    ) -> Result<(PasteResponse, SpkiSha256), TlsProbeError> {
        let json = serde_json::to_vec(message).map_err(|e| {
            tracing::error!("request body does not serialize: {e}");
            TlsProbeError::Terminal(ClientApiError::UnknownError)
        })?;
        let (tls_config, recorder) =
            build_unpinned_client_config(Some(self.secure_store.tls_identity())).map_err(|e| {
                tracing::error!("Failed to build recording mTLS client config: {e}");
                TlsProbeError::Terminal(ClientApiError::UnknownError)
            })?;
        let mut builder = base_client_builder(true)
            .connect_timeout(tls_probe_connect_timeout(timeout))
            .tls_backend_preconfigured(tls_config);
        if let ResolvedProbeTarget::Domain { domain, addrs } = resolved {
            builder = builder.resolve_to_addrs(domain, addrs);
        }
        let client = builder.build().map_err(|e| {
            tracing::error!("Failed to build recording mTLS HTTP client: {e}");
            TlsProbeError::Terminal(ClientApiError::UnknownError)
        })?;
        let request = client
            .post(ensure_https_url(url).as_ref())
            .headers(headers)
            .header(HEADER_APP_INSTANCE_ID, &self.app_instance_id)
            .header(CONTENT_TYPE, "application/json")
            .body(json)
            .timeout(timeout);
        let response = request.send().await.map_err(|error| {
            let eligible = recorder.observed_spki().is_none() && is_tls_fallback_eligible(&error);
            let classified = classify(error);
            if eligible {
                TlsProbeError::FallbackEligible(classified)
            } else {
                TlsProbeError::Terminal(classified)
            }
        })?;
        let observed_spki = recorder.observed_spki().ok_or_else(|| {
            tracing::error!("Recording mTLS POST completed without observing server certificate");
            TlsProbeError::Terminal(ClientApiError::UnknownError)
        })?;
        let url = response.url().to_string();
        let status = response.status();
        let headers = response.headers().clone();
        let remote_addr = response.remote_addr();
        let body = response
            .bytes()
            .await
            .map_err(|error| TlsProbeError::Terminal(classify(error)))?
            .to_vec();
        Ok((
            PasteResponse {
                url,
                status,
                headers,
                body,
                remote_addr,
            },
            observed_spki,
        ))
    }

    /// Sends a JSON POST over a TLS 1.3 mTLS client pinned to `expected_server_spki` (used for
    /// bootstrap confirmation and Pairing v3 session-pinned `proof`/`commit`/`refresh`/`cancel`).
    pub(crate) async fn post_session_pinned_mtls<T: Serialize + ?Sized>(
        &self,
        message: &T,
        expected_server_spki: SpkiSha256,
        target_app_instance_id: Option<&str>,
        headers: HeaderMap,
        url: &str,
        timeout: Duration,
    ) -> ClientApiResult<PasteResponse> {
        let json = serde_json::to_vec(message).map_err(|e| {
            tracing::error!("request body does not serialize: {e}");
            ClientApiError::UnknownError
        })?;
        let tls_config =
            build_pinned_client_config(expected_server_spki, self.secure_store.tls_identity())
                .map_err(|e| {
                    tracing::error!("Failed to build session-pinned mTLS client config: {e}");
                    ClientApiError::UnknownError
                })?;
        let client = base_client_builder(true)
            .tls_backend_preconfigured(tls_config)
            .build()
            .map_err(|e| {
                tracing::error!("Failed to build session-pinned mTLS HTTP client: {e}");
                ClientApiError::UnknownError
            })?;
        let mut request = client
            .post(ensure_https_url(url).as_ref())
            .headers(headers)
            .header(HEADER_APP_INSTANCE_ID, &self.app_instance_id)
            .header(CONTENT_TYPE, "application/json")
            .body(json)
            .timeout(timeout);
        if let Some(target_id) = target_app_instance_id {
            request = request.header(HEADER_TARGET_APP_INSTANCE_ID, target_id);
        }
        let response = request.send().await.map_err(classify)?;
        let url = response.url().to_string();
        let status = response.status();
        let headers = response.headers().clone();
        let remote_addr = response.remote_addr();
        let body = response.bytes().await.map_err(classify)?.to_vec();
        Ok(PasteResponse {
            url,
            status,
            headers,
            body,
            remote_addr,
        })
    }

    /// Performs a TLS-First GET on a public dual-stack route (`https://` first, falling back to
    /// `http://` only on a TLS handshake/protocol failure within the remaining timeout budget,
    /// and never falling back to plaintext if `target_app_instance_id` ratcheted to Protocol v4).
    /// Hostname DNS resolution runs under the overall `timeout` before the short TLS connect
    /// timer starts so slow DNS never triggers premature plaintext fallback.
    /// Returns `(response, used_tls)`.
    pub(crate) async fn get_tls_first_for_peer(
        &self,
        headers: HeaderMap,
        to: &HostAndPort,
        path: &str,
        target_app_instance_id: Option<&str>,
        timeout: Duration,
    ) -> ClientApiResult<(PasteResponse, bool)> {
        let deadline = tokio::time::Instant::now() + timeout;
        let resolved = self
            .resolve_probe_target(&to.host, to.port, timeout)
            .await?;
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err(ClientApiError::RequestTimeout);
        }
        let https_url = to.https_url(path);
        let connect_basis = if matches!(resolved, ResolvedProbeTarget::IpLiteral) {
            timeout
        } else {
            remaining
        };
        match self
            .get_unpinned_tls_probe_resolved(
                headers.clone(),
                &https_url,
                &resolved,
                connect_basis,
                remaining,
            )
            .await
        {
            Ok(response) => Ok((response, true)),
            Err(TlsProbeError::FallbackEligible(err)) => {
                if target_app_instance_id.is_some_and(|peer| self.peer_uses_tls(peer)) {
                    tracing::warn!(
                        peer = ?target_app_instance_id,
                        endpoint = %to,
                        path,
                        "Aborted plaintext fallback: peer ratcheted to TLS v4 mid-probe"
                    );
                    return Err(err);
                }
                let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                if remaining.is_zero() {
                    return Err(ClientApiError::RequestTimeout);
                }
                let http_url = to.url(path);
                let response = self
                    .get_with_headers_resolved(headers, &http_url, &resolved, remaining)
                    .await?;
                Ok((response, false))
            }
            Err(TlsProbeError::Terminal(err)) => Err(err),
        }
    }

    async fn send(
        &self,
        mut request: RequestBuilder,
        body: Option<(Bytes, &'static str)>,
        target: Option<Target<'_>>,
        use_tls: bool,
        response_limit: Option<usize>,
    ) -> ClientApiResult<PasteResponse> {
        request = request.header(HEADER_APP_INSTANCE_ID, &self.app_instance_id);
        let mut processor = None;
        if let Some(target) = target {
            request = request.header(HEADER_TARGET_APP_INSTANCE_ID, target.app_instance_id);
            if target.secure && !use_tls {
                request = request.header(HEADER_SECURE, "1");
                processor = Some(self.message_processor(target.app_instance_id)?);
            }
        }
        if let Some((bytes, content_type)) = body {
            match &processor {
                Some(processor) => {
                    request = request
                        .header(CONTENT_TYPE, "application/json")
                        .body(processor.encrypt(&bytes));
                }
                None => {
                    request = request.header(CONTENT_TYPE, content_type).body(bytes);
                }
            }
        }
        let response = request.send().await.map_err(classify)?;
        let url = response.url().to_string();
        let status = response.status();
        let headers = response.headers().clone();
        let remote_addr = response.remote_addr();
        let response_secure = !use_tls
            && status.is_success()
            && (processor.is_some()
                || headers.get(HEADER_SECURE).map(HeaderValue::as_bytes) == Some(b"1"));
        let processor = if response_secure {
            match processor {
                Some(processor) => Some(processor),
                None => match target {
                    Some(target) => Some(self.message_processor(target.app_instance_id)?),
                    None => None,
                },
            }
        } else {
            None
        };
        let body = match (processor, response_limit) {
            (Some(processor), limit) => read_decrypted(response, &processor, limit).await?,
            (None, Some(limit)) => read_bounded(response, limit).await?,
            (None, None) => response.bytes().await.map_err(classify)?.to_vec(),
        };
        Ok(PasteResponse {
            url,
            status,
            headers,
            body,
            remote_addr,
        })
    }

    fn message_processor(
        &self,
        target_app_instance_id: &str,
    ) -> ClientApiResult<Arc<SecureMessageProcessor>> {
        self.secure_store
            .get_message_processor(target_app_instance_id)
            .map_err(|e| {
                tracing::error!("Encrypt fail for {target_app_instance_id}: {e}");
                ClientApiError::EncryptFail
            })
    }

    #[cfg(test)]
    pub(crate) fn peer_tls_pool_len(&self) -> usize {
        lock(&self.peer_tls_clients).clients.len()
    }
}

fn base_client_builder(tls_only: bool) -> reqwest::ClientBuilder {
    let mut headers = HeaderMap::new();
    headers.insert(ACCEPT_ENCODING, HeaderValue::from_static("identity"));
    let default_redirects = reqwest::redirect::Policy::default();
    reqwest::Client::builder()
        .no_proxy()
        .default_headers(headers)
        .timeout(DEFAULT_TIMEOUT)
        .redirect(reqwest::redirect::Policy::custom(move |attempt| {
            // Never allow redirects on TLS LAN clients (prevents scheme downgrades or cross-host
            // redirection) and keep file transfers and discovery proofs on the selected endpoint.
            if tls_only
                || (attempt
                    .previous()
                    .first()
                    .is_some_and(|prev| prev.scheme() == "https")
                    && attempt.url().scheme() != "https")
                || attempt.previous().first().is_some_and(|url| {
                    matches!(
                        url.path(),
                        PUSH_PREPARE_PATH | FILE_PUSH_PATH | PUSH_COMPLETE_PATH | FILE_PULL_PATH
                    ) || url.path().starts_with(ICON_PULL_PREFIX)
                        || url.path().starts_with(ICON_PUSH_PREFIX)
                        || url.path().starts_with(ENDPOINT_PROOF_PREFIX)
                })
            {
                attempt.stop()
            } else {
                default_redirects.redirect(attempt)
            }
        }))
}

fn is_https_url(url: &str) -> bool {
    url.get(..8)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("https://"))
}

fn ensure_https_url(url: &str) -> Cow<'_, str> {
    if url
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("http://"))
    {
        Cow::Owned(format!("https://{}", &url[7..]))
    } else {
        Cow::Borrowed(url)
    }
}

fn ensure_https_parsed_url(mut url: reqwest::Url) -> ClientApiResult<reqwest::Url> {
    if url.scheme() == "http" {
        url.set_scheme("https")
            .map_err(|()| ClientApiError::UnknownError)?;
    }
    Ok(url)
}

fn tls_probe_connect_timeout(timeout: Duration) -> Duration {
    let cap = if timeout <= FAST_TLS_PROBE_THRESHOLD {
        FAST_TLS_PROBE_CONNECT_TIMEOUT
    } else {
        STANDARD_TLS_PROBE_CONNECT_TIMEOUT
    };
    (timeout / 2).min(cap).max(Duration::from_millis(1))
}

/// Returns `true` only when a TLS request failed during the connection/TLS handshake phase on a
/// potentially reachable host (e.g. dialing a legacy v3 plaintext HTTP server that either rejects
/// binary TLS ClientHello bytes immediately or buffers them silently waiting for `\r\n\r\n` until
/// the bounded TLS connect timeout expires), excluding post-handshake request/response errors and
/// timeouts (`!error.is_connect()`), builder errors, TCP-level refusal/unreachable errors, and DNS
/// lookup failures.
fn is_tls_fallback_eligible(error: &reqwest::Error) -> bool {
    if !error.is_connect() || error.is_builder() {
        return false;
    }
    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(err) = source {
        if let Some(io_err) = err.downcast_ref::<std::io::Error>() {
            use std::io::ErrorKind;
            if matches!(
                io_err.kind(),
                ErrorKind::ConnectionRefused
                    | ErrorKind::AddrNotAvailable
                    | ErrorKind::NetworkUnreachable
                    | ErrorKind::HostUnreachable
            ) {
                return false;
            }
        }
        let msg = err.to_string();
        if msg.contains("dns error") || msg.contains("failed to lookup address information") {
            return false;
        }
        source = err.source();
    }
    true
}

/// Kotlin `ClientDecryptPlugin`: other content types are left as they are.
async fn read_decrypted(
    mut response: reqwest::Response,
    processor: &SecureMessageProcessor,
    response_limit: Option<usize>,
) -> ClientApiResult<Vec<u8>> {
    let decrypted = if has_content_type(response.headers(), "application/json") {
        let limit = response_limit.unwrap_or(MAX_JSON_RESPONSE_CIPHERTEXT_SIZE as usize);
        let encrypted = read_bounded(response, limit).await?;
        decrypt_json_response(processor, &encrypted)
    } else if has_content_type(response.headers(), "application/octet-stream") {
        let mut decoder = ChunkedResponseDecoder::new(processor);
        if let Some(limit) = response_limit {
            decoder
                .push(&read_bounded(response, limit).await?)
                .map_err(body_error)?;
            return decoder.finish().map_err(body_error);
        }
        while let Some(chunk) = response.chunk().await.map_err(classify)? {
            decoder.push(&chunk).map_err(body_error)?;
        }
        decoder.finish()
    } else if let Some(limit) = response_limit {
        return read_bounded(response, limit).await;
    } else {
        return Ok(response.bytes().await.map_err(classify)?.to_vec());
    };
    decrypted.map_err(body_error)
}

async fn read_bounded(mut response: reqwest::Response, limit: usize) -> ClientApiResult<Vec<u8>> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(classify)? {
        if chunk.len() > limit - body.len() {
            return Err(body_error(too_large("HTTP response", limit as i64)));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// Kotlin `safeApiCall`: a key mismatch is `DecryptFail`; an oversized or truncated body is an
/// `IOException`, so `UnknownError`.
fn body_error(error: EncryptedBodyError) -> ClientApiError {
    tracing::warn!("encrypted response refused: {error}");
    match error {
        EncryptedBodyError::Decrypt => ClientApiError::DecryptFail,
        EncryptedBodyError::Payload(_) => ClientApiError::UnknownError,
    }
}
