//! Port of Kotlin `TelnetHelper` and `TelnetResult`: probing a peer's `/sync/telnet` for its
//! protocol version and identity, one address or a race over several.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crosspaste_core::dto::sync::HostInfo;
use crosspaste_core::net::sync_info_header;
use crosspaste_crypto::SpkiSha256;
use futures_util::StreamExt;
use futures_util::stream::FuturesUnordered;
use reqwest::StatusCode;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};

use crate::net::HostAndPort;
use crate::net::client_error::ClientApiError;
use crate::net::network_interface::NetworkInterfaceService;
use crate::net::paste_client::{HEADER_APP_INSTANCE_ID, PasteClient, PasteResponse, TlsProbeError};
use crate::net::sync_api::{
    HEADER_MAX_TRANSPORT_VERSION, MAX_TRANSPORT_VERSION, VersionRelation, parse_version_relation,
};
use crate::net::sync_info_advertiser::SyncInfoAdvertiser;
use crate::net::sync_info_factory::SyncInfoFactory;

pub const FAST_TIMEOUT: Duration = Duration::from_millis(500);
pub const SLOW_TIMEOUT: Duration = Duration::from_millis(2000);
/// Short-term memory cache TTL for unratcheted legacy v3 endpoints that failed TLS-First and
/// answered over plaintext HTTP. Keeps repeated polls from triggering a TLS ClientHello error on
/// legacy peers while still re-probing TLS periodically to detect in-place upgrades.
const PLAINTEXT_CACHE_TTL: Duration = Duration::from_secs(60);
const PLAINTEXT_CACHE_CAPACITY: usize = 128;

/// What a `/sync/telnet` probe learned: the peer's protocol version relation, the identity
/// it answered with (`None` from an older peer that does not send it), the optional maximum
/// transport version advertised via `X-CrossPaste-Max-Transport-Version`, and whether the probe
/// succeeded over TLS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelnetResult {
    pub version_relation: VersionRelation,
    pub peer_app_instance_id: Option<String>,
    pub max_transport_version: Option<i32>,
    pub used_tls: bool,
}

impl TelnetResult {
    /// Whether this peer may be a connection candidate for `expected`. The identity is
    /// unauthenticated and only filters candidates (the encrypted heartbeat or mTLS grants
    /// trust): an unknown identity is admitted, only a different one is refused, which is
    /// another device now holding a historical address. `None` disables the filter.
    pub fn identity_accepted(&self, expected: Option<&str>) -> bool {
        match (expected, &self.peer_app_instance_id) {
            (Some(expected), Some(peer)) => peer == expected,
            _ => true,
        }
    }
}

/// Detailed outcome of a single `/sync/telnet` probe used internally by
/// [`crate::sync::sync_resolver::SyncResolver`] to distinguish an unreachable endpoint from a
/// live TLS server whose certificate SPKI does not match the currently pinned fingerprint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TelnetProbeOutcome {
    Success(TelnetResult),
    PinMismatch,
    Failed,
}

/// Detailed outcome of racing candidate hosts in [`TelnetHelper::switch_host_detailed`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct SwitchHostOutcome {
    pub(crate) matched: Option<(HostInfo, TelnetResult)>,
    pub(crate) pin_mismatched_hosts: Vec<HostInfo>,
}

/// Result of an anonymous unpinned TLS 1.3 `/sync/telnet` diagnostic probe invoked only after
/// pinned probes failed with [`TelnetProbeOutcome::PinMismatch`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UnpinnedTlsProbeResult {
    pub(crate) telnet_result: TelnetResult,
    pub(crate) observed_server_spki: SpkiSha256,
}

pub struct TelnetHelper {
    advertiser: SyncInfoAdvertiser,
    paste_client: Arc<PasteClient>,
    /// The address set last advertised to each probed address, so each peer is told once
    /// and again when this device's address changes or the peer listens on a different port.
    /// The peer's identity is only known from the response.
    last_advertised: Mutex<HashMap<HostAndPort, Vec<HostInfo>>>,
    /// Short-term cache of unratcheted endpoints known to speak plaintext v3 HTTP.
    /// Never consulted when the expected peer is ratcheted/pinned to TLS.
    plaintext_fallback_cache: Mutex<HashMap<HostAndPort, tokio::time::Instant>>,
}

impl TelnetHelper {
    pub fn new(
        network_interface_service: Arc<NetworkInterfaceService>,
        paste_client: Arc<PasteClient>,
        sync_info_factory: Arc<SyncInfoFactory>,
    ) -> Self {
        Self {
            advertiser: SyncInfoAdvertiser::new(network_interface_service, sync_info_factory),
            paste_client,
            last_advertised: Mutex::default(),
            plaintext_fallback_cache: Mutex::default(),
        }
    }

    /// Probes every address at once and returns the first that answers with an accepted
    /// identity, or `None` when none does within `timeout`. Returns as soon as every probe
    /// has failed, without waiting out the timeout; the losing probes are dropped.
    pub async fn switch_host(
        &self,
        host_info_list: &[HostInfo],
        port: u16,
        expected_app_instance_id: Option<&str>,
        timeout: Duration,
    ) -> Option<(HostInfo, TelnetResult)> {
        self.switch_host_detailed(host_info_list, port, expected_app_instance_id, timeout)
            .await
            .matched
    }

    /// Probes every address in parallel, returning either the first identity-accepted match or
    /// the subset of hosts (preserving input priority order) whose pinned TLS handshake failed
    /// with SPKI pin mismatch.
    pub(crate) async fn switch_host_detailed(
        &self,
        host_info_list: &[HostInfo],
        port: u16,
        expected_app_instance_id: Option<&str>,
        timeout: Duration,
    ) -> SwitchHostOutcome {
        if host_info_list.is_empty() {
            return SwitchHostOutcome::default();
        }
        let mismatched_indices = Mutex::new(BTreeSet::<usize>::new());
        let mut probes: FuturesUnordered<_> = host_info_list
            .iter()
            .enumerate()
            .map(|(index, host_info)| async move {
                let outcome = self
                    .probe_host(
                        &host_info.host_address,
                        port,
                        expected_app_instance_id,
                        timeout,
                    )
                    .await;
                (index, host_info, outcome)
            })
            .collect();
        let race = async {
            while let Some((index, host_info, outcome)) = probes.next().await {
                match outcome {
                    TelnetProbeOutcome::Success(result) => {
                        // Filtered inside the race: a reachable device with the wrong identity must
                        // not win over the right one.
                        if result.identity_accepted(expected_app_instance_id) {
                            return Some((host_info.clone(), result));
                        }
                        tracing::info!(
                            "switchHost skip {}:{port} identity mismatch ({:?} != {:?})",
                            host_info.host_address,
                            result.peer_app_instance_id,
                            expected_app_instance_id
                        );
                    }
                    TelnetProbeOutcome::PinMismatch => {
                        mismatched_indices
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert(index);
                    }
                    TelnetProbeOutcome::Failed => {}
                }
            }
            None
        };
        if let Some(matched) = tokio::time::timeout(timeout, race).await.ok().flatten() {
            return SwitchHostOutcome {
                matched: Some(matched),
                pin_mismatched_hosts: Vec::new(),
            };
        }
        let indices = mismatched_indices
            .into_inner()
            .unwrap_or_else(|e| e.into_inner());
        let pin_mismatched_hosts = indices
            .into_iter()
            .filter_map(|index| host_info_list.get(index).cloned())
            .collect();
        SwitchHostOutcome {
            matched: None,
            pin_mismatched_hosts,
        }
    }

    /// Probes one address without a known expected peer ID. `None` when it does not answer 200
    /// with a version in time.
    pub async fn telnet(
        &self,
        host_address: &str,
        port: u16,
        timeout: Duration,
    ) -> Option<TelnetResult> {
        self.telnet_for_peer(host_address, port, None, timeout)
            .await
    }

    /// Probes one address for an optional expected peer. When `expected_app_instance_id` is
    /// pinned/ratcheted to Protocol v4 TLS, probes strictly over pinned mTLS with no plaintext
    /// fallback; otherwise uses TLS-First with fast millisecond fallback to plaintext HTTP.
    pub async fn telnet_for_peer(
        &self,
        host_address: &str,
        port: u16,
        expected_app_instance_id: Option<&str>,
        timeout: Duration,
    ) -> Option<TelnetResult> {
        match self
            .probe_host(host_address, port, expected_app_instance_id, timeout)
            .await
        {
            TelnetProbeOutcome::Success(result) => Some(result),
            TelnetProbeOutcome::PinMismatch | TelnetProbeOutcome::Failed => None,
        }
    }

    /// Internal detailed counterpart to [`Self::telnet_for_peer`] distinguishing TLS SPKI pin
    /// mismatch from unreachable/failed probes while preserving strict pinned-only behavior.
    pub(crate) async fn probe_host(
        &self,
        host_address: &str,
        port: u16,
        expected_app_instance_id: Option<&str>,
        timeout: Duration,
    ) -> TelnetProbeOutcome {
        self.probe(host_address, port, expected_app_instance_id, timeout, true)
            .await
    }

    /// Check the version without sending another discovery hint back to the candidate.
    #[allow(dead_code)]
    pub async fn probe_endpoint(&self, address: &HostAndPort) -> Option<TelnetResult> {
        self.probe_endpoint_for_peer(address, None).await
    }

    /// Internal detailed counterpart to [`Self::probe_endpoint_for_peer`] that distinguishes
    /// TLS SPKI pin mismatch from unreachable/failed probes without advertising back.
    pub(crate) async fn probe_endpoint_detailed(
        &self,
        address: &HostAndPort,
        expected_app_instance_id: Option<&str>,
    ) -> TelnetProbeOutcome {
        self.probe(
            &address.host,
            address.port,
            expected_app_instance_id,
            FAST_TIMEOUT,
            false,
        )
        .await
    }

    /// Check the version for `expected_app_instance_id` without sending another discovery hint.
    pub async fn probe_endpoint_for_peer(
        &self,
        address: &HostAndPort,
        expected_app_instance_id: Option<&str>,
    ) -> Option<TelnetResult> {
        match self
            .probe_endpoint_detailed(address, expected_app_instance_id)
            .await
        {
            TelnetProbeOutcome::Success(result) => Some(result),
            TelnetProbeOutcome::PinMismatch | TelnetProbeOutcome::Failed => None,
        }
    }

    /// Anonymous TLS 1.3 `/sync/telnet` diagnostic probe with **zero plaintext fallback**,
    /// **no client certificate**, and **no address-advertisement header**. Used strictly after
    /// pinned probes failed with [`TelnetProbeOutcome::PinMismatch`] to separate Ghost IP reuse
    /// from a peer that reinstalled or rotated its TLS identity while keeping the same
    /// `appInstanceId`.
    pub(crate) async fn probe_unpinned_tls_identity(
        &self,
        host_address: &str,
        port: u16,
        timeout: Duration,
    ) -> Option<UnpinnedTlsProbeResult> {
        let host_and_port = HostAndPort::new(host_address, port);
        let https_url = host_and_port.https_url("sync/telnet");
        let (response, observed_server_spki) = match self
            .paste_client
            .get_unpinned_tls_with_spki(&https_url, HeaderMap::new(), false, timeout)
            .await
        {
            Ok(res) => res,
            Err(e) => {
                tracing::debug!(
                    "Unpinned TLS identity probe failed for {host_address}:{port}: {e:?}"
                );
                return None;
            }
        };
        let telnet_result = parse_telnet_response(&response, &host_and_port, true)?;
        Some(UnpinnedTlsProbeResult {
            telnet_result,
            observed_server_spki,
        })
    }

    /// Clears cached plaintext-fallback and return-address advertisement state for `host:port`
    /// (invoked after TLS SPKI pin rotation so subsequent probes start clean).
    pub(crate) fn invalidate_endpoint_cache(&self, host_address: &str, port: u16) {
        let endpoint = HostAndPort::new(host_address, port);
        self.forget_plaintext(&endpoint);
        self.last_advertised
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&endpoint);
    }

    fn is_cached_plaintext(&self, endpoint: &HostAndPort, now: tokio::time::Instant) -> bool {
        let mut cache = self
            .plaintext_fallback_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        match cache.get(endpoint) {
            Some(&expires_at) if expires_at > now => true,
            Some(_) => {
                cache.remove(endpoint);
                false
            }
            None => false,
        }
    }

    fn remember_plaintext(&self, endpoint: HostAndPort, now: tokio::time::Instant) {
        let mut cache = self
            .plaintext_fallback_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        cache.retain(|_, expires_at| *expires_at > now);
        if cache.len() >= PLAINTEXT_CACHE_CAPACITY
            && !cache.contains_key(&endpoint)
            && let Some(oldest_key) = cache
                .iter()
                .min_by_key(|(_, expires_at)| **expires_at)
                .map(|(key, _)| key.clone())
        {
            cache.remove(&oldest_key);
        }
        cache.insert(endpoint, now + PLAINTEXT_CACHE_TTL);
    }

    fn forget_plaintext(&self, endpoint: &HostAndPort) {
        self.plaintext_fallback_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(endpoint);
    }

    #[cfg(test)]
    pub(crate) fn is_plaintext_cached(&self, endpoint: &HostAndPort) -> bool {
        self.is_cached_plaintext(endpoint, tokio::time::Instant::now())
    }

    async fn probe(
        &self,
        host_address: &str,
        port: u16,
        expected_app_instance_id: Option<&str>,
        timeout: Duration,
        advertise: bool,
    ) -> TelnetProbeOutcome {
        let host_and_port = HostAndPort::new(host_address, port);
        // Tell the peer where to reach this device back: only the address(es) on its subnet,
        // and only when they differ from what it was last told. Best-effort: a missing hint
        // never turns a reachable host into an unreachable one.
        let advertise_host_info = if advertise {
            self.advertiser.subnet_matched_host_info(host_address)
        } else {
            Vec::new()
        };
        let already_advertised = self
            .last_advertised
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&host_and_port)
            == Some(&advertise_host_info);
        let advertise_header = if advertise_host_info.is_empty() || already_advertised {
            None
        } else {
            self.advertiser
                .build_header(advertise_host_info.clone())
                .await
        };
        let mut headers = HeaderMap::new();
        if let Some(value) = advertise_header
            .as_deref()
            .and_then(|header| HeaderValue::from_str(header).ok())
        {
            headers.insert(HeaderName::from_static(sync_info_header::HEADER), value);
        }

        let pinned_peer =
            expected_app_instance_id.filter(|peer| self.paste_client.peer_uses_tls(peer));
        let (response, used_tls, from_tls_fallback) = if let Some(peer) = pinned_peer {
            // Ratcheted/pinned peer: strictly TLS with SPKI pin, never fall back to plaintext.
            self.forget_plaintext(&host_and_port);
            let https_url = host_and_port.https_url("sync/telnet");
            match self
                .paste_client
                .get_pinned_tls_with_headers(peer, headers, &https_url, timeout)
                .await
            {
                Ok(response) => (response, true, false),
                Err(ClientApiError::TlsPinMismatch) => {
                    tracing::info!(
                        "telnet {host_address}:{port} rejected due to TLS SPKI pin mismatch"
                    );
                    return TelnetProbeOutcome::PinMismatch;
                }
                Err(e) => {
                    tracing::debug!("pinned TLS telnet {host_address} fail: {e:?}");
                    return TelnetProbeOutcome::Failed;
                }
            }
        } else {
            let now = tokio::time::Instant::now();
            let deadline = now + timeout;
            let resolved = match self
                .paste_client
                .resolve_probe_target(host_address, port, timeout)
                .await
            {
                Ok(resolved) => resolved,
                Err(e) => {
                    tracing::debug!("telnet {host_address} resolve fail: {e:?}");
                    return TelnetProbeOutcome::Failed;
                }
            };
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return TelnetProbeOutcome::Failed;
            }
            let https_url = host_and_port.https_url("sync/telnet");
            let http_url = host_and_port.url("sync/telnet");
            if self.is_cached_plaintext(&host_and_port, now) {
                match self
                    .paste_client
                    .get_with_headers_resolved(headers.clone(), &http_url, &resolved, remaining)
                    .await
                {
                    Ok(response) if response.status != StatusCode::UPGRADE_REQUIRED => {
                        (response, false, false)
                    }
                    Err(ClientApiError::ConnectionRefused | ClientApiError::RequestTimeout) => {
                        self.forget_plaintext(&host_and_port);
                        return TelnetProbeOutcome::Failed;
                    }
                    Ok(_) | Err(_) => {
                        self.forget_plaintext(&host_and_port);
                        let remaining =
                            deadline.saturating_duration_since(tokio::time::Instant::now());
                        if remaining.is_zero() {
                            return TelnetProbeOutcome::Failed;
                        }
                        match self
                            .paste_client
                            .get_unpinned_tls_probe_resolved(
                                headers, &https_url, &resolved, remaining, remaining,
                            )
                            .await
                        {
                            Ok(response) => (response, true, false),
                            Err(e) => {
                                tracing::debug!("telnet {host_address} TLS retry fail: {e:?}");
                                return TelnetProbeOutcome::Failed;
                            }
                        }
                    }
                }
            } else {
                let connect_basis = if matches!(
                    resolved,
                    crate::net::paste_client::ResolvedProbeTarget::IpLiteral
                ) {
                    timeout
                } else {
                    remaining
                };
                match self
                    .paste_client
                    .get_unpinned_tls_probe_resolved(
                        headers.clone(),
                        &https_url,
                        &resolved,
                        connect_basis,
                        remaining,
                    )
                    .await
                {
                    Ok(response) => (response, true, false),
                    Err(TlsProbeError::FallbackEligible(tls_err)) => {
                        if expected_app_instance_id
                            .is_some_and(|peer| self.paste_client.peer_uses_tls(peer))
                        {
                            tracing::warn!(
                                peer = ?expected_app_instance_id,
                                endpoint = %host_and_port,
                                "Aborted plaintext telnet fallback: peer ratcheted to TLS v4 mid-probe"
                            );
                            return TelnetProbeOutcome::Failed;
                        }
                        tracing::debug!(
                            "telnet TLS-First {host_address} fell back to plaintext: {tls_err:?}"
                        );
                        let remaining =
                            deadline.saturating_duration_since(tokio::time::Instant::now());
                        if remaining.is_zero() {
                            return TelnetProbeOutcome::Failed;
                        }
                        match self
                            .paste_client
                            .get_with_headers_resolved(headers, &http_url, &resolved, remaining)
                            .await
                        {
                            Ok(response) => (response, false, true),
                            Err(e) => {
                                tracing::debug!("telnet {host_address} plaintext fail: {e:?}");
                                return TelnetProbeOutcome::Failed;
                            }
                        }
                    }
                    Err(TlsProbeError::Terminal(e)) => {
                        tracing::debug!("telnet {host_address} fail: {e:?}");
                        return TelnetProbeOutcome::Failed;
                    }
                }
            }
        };

        let Some(result) = parse_telnet_response(&response, &host_and_port, used_tls) else {
            return TelnetProbeOutcome::Failed;
        };

        // Defense in depth: even when `expected_app_instance_id` was not provided, never accept
        // a plaintext telnet response from a peer already ratcheted to Protocol v4 TLS.
        if !used_tls
            && result
                .peer_app_instance_id
                .as_deref()
                .is_some_and(|peer| self.paste_client.peer_uses_tls(peer))
        {
            tracing::warn!(
                peer = ?result.peer_app_instance_id,
                endpoint = %host_and_port,
                "Rejected plaintext telnet response from TLS-ratcheted peer"
            );
            self.forget_plaintext(&host_and_port);
            return TelnetProbeOutcome::Failed;
        }

        if used_tls
            || result
                .max_transport_version
                .is_some_and(|v| v >= MAX_TRANSPORT_VERSION)
        {
            self.forget_plaintext(&host_and_port);
        } else if from_tls_fallback {
            // Set the TTL only on an actual TLS-First -> HTTP fallback; cache hits must preserve
            // the original deadline so continuous polling still re-probes TLS after TTL expiry.
            self.remember_plaintext(host_and_port.clone(), tokio::time::Instant::now());
        }

        // Delivered only on a 200 that carried the header, so a failed probe re-advertises.
        if advertise_header.is_some() {
            self.last_advertised
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(host_and_port, advertise_host_info);
        }
        TelnetProbeOutcome::Success(result)
    }
}

fn parse_telnet_response(
    response: &PasteResponse,
    host_and_port: &HostAndPort,
    used_tls: bool,
) -> Option<TelnetResult> {
    // A 200 is the norm on every poll; any other status means the host answered
    // abnormally, which "no reachable host" alone would hide.
    if response.status == StatusCode::OK {
        tracing::debug!(
            "telnet status {} {host_and_port} (tls={used_tls})",
            response.status
        );
    } else {
        tracing::info!(
            "telnet status {} {host_and_port} (tls={used_tls})",
            response.status
        );
        return None;
    }
    let version_relation = parse_version_relation(&response.body)?;
    let peer_app_instance_id = response
        .headers
        .get(HEADER_APP_INSTANCE_ID)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let max_transport_version = response
        .headers
        .get(HEADER_MAX_TRANSPORT_VERSION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<i32>().ok());
    Some(TelnetResult {
        version_relation,
        peer_app_instance_id,
        max_transport_version,
        used_tls,
    })
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use axum::Router;
    use axum::http::HeaderMap as AxumHeaderMap;
    use axum::http::StatusCode as AxumStatusCode;
    use axum::response::IntoResponse;
    use axum::routing::get;

    use super::*;
    use crate::net::sync_api::VERSION;
    use crate::sync::test_support::{Device, LOOPBACK, REFUSING, closed_port, host, serve};

    fn telnet_helper(device: &Device) -> TelnetHelper {
        TelnetHelper::new(
            device.network_interface_service.clone(),
            Arc::new(PasteClient::new(
                device.id().to_owned(),
                device.secure_store.clone(),
            )),
            device.sync_info_factory.clone(),
        )
    }

    /// A peer answering `body` with `status`, as `identity`, recording the hints it is sent.
    fn peer(
        status: AxumStatusCode,
        body: impl Into<String>,
        identity: Option<&'static str>,
        hints: Arc<Mutex<Vec<Option<String>>>>,
    ) -> Router {
        let body = body.into();
        Router::new().route(
            "/sync/telnet",
            get(move |headers: AxumHeaderMap| async move {
                let hint = headers
                    .get(sync_info_header::HEADER)
                    .map(|value| value.to_str().unwrap().to_owned());
                hints.lock().unwrap().push(hint);
                let mut response = (status, body).into_response();
                if let Some(identity) = identity {
                    response
                        .headers_mut()
                        .insert(HEADER_APP_INSTANCE_ID, HeaderValue::from_static(identity));
                }
                response
            }),
        )
    }

    fn version_body() -> String {
        VERSION.to_string()
    }

    #[tokio::test]
    async fn telnet_reads_the_version_and_identity() {
        let desktop = Device::new("desktop");
        let helper = telnet_helper(&desktop);
        let hints = Arc::default();
        let phone = serve(peer(
            AxumStatusCode::OK,
            version_body(),
            Some("phone"),
            hints,
        ))
        .await;
        assert_eq!(
            helper.telnet(LOOPBACK, phone.port, FAST_TIMEOUT).await,
            Some(TelnetResult {
                version_relation: VersionRelation::EqualTo,
                peer_app_instance_id: Some("phone".into()),
                max_transport_version: None,
                used_tls: false,
            })
        );

        let older = serve(peer(AxumStatusCode::OK, "2", None, Arc::default())).await;
        assert_eq!(
            helper.telnet(LOOPBACK, older.port, FAST_TIMEOUT).await,
            Some(TelnetResult {
                version_relation: VersionRelation::HigherThan,
                peer_app_instance_id: None,
                max_transport_version: None,
                used_tls: false,
            })
        );
    }

    #[tokio::test]
    async fn telnet_fails_without_a_200_version() {
        let desktop = Device::new("desktop");
        let helper = telnet_helper(&desktop);
        let not_found = serve(peer(AxumStatusCode::NOT_FOUND, "3", None, Arc::default())).await;
        assert_eq!(
            helper.telnet(LOOPBACK, not_found.port, FAST_TIMEOUT).await,
            None
        );
        let text = serve(peer(AxumStatusCode::OK, "hello", None, Arc::default())).await;
        assert_eq!(helper.telnet(LOOPBACK, text.port, FAST_TIMEOUT).await, None);
        let closed = closed_port().await;
        assert_eq!(helper.telnet(LOOPBACK, closed, FAST_TIMEOUT).await, None);
    }

    #[tokio::test]
    async fn telnet_advertises_this_device_once_per_address_change() {
        let desktop = Device::new("desktop");
        let served = desktop.serve().await;
        let helper = telnet_helper(&desktop);
        let hints: Arc<Mutex<Vec<Option<String>>>> = Arc::default();
        let phone = serve(peer(
            AxumStatusCode::OK,
            version_body(),
            None,
            hints.clone(),
        ))
        .await;

        helper
            .telnet(LOOPBACK, phone.port, FAST_TIMEOUT)
            .await
            .unwrap();
        helper
            .telnet(LOOPBACK, phone.port, FAST_TIMEOUT)
            .await
            .unwrap();
        desktop.interfaces.lock().unwrap()[0].network_prefix_length = 16;
        helper
            .telnet(LOOPBACK, phone.port, FAST_TIMEOUT)
            .await
            .unwrap();
        let new_port = serve(peer(
            AxumStatusCode::OK,
            version_body(),
            None,
            hints.clone(),
        ))
        .await;
        helper
            .telnet(LOOPBACK, new_port.port, FAST_TIMEOUT)
            .await
            .unwrap();

        let hints = hints.lock().unwrap().clone();
        assert_eq!(hints.len(), 4);
        let first = sync_info_header::decode(hints[0].as_deref().unwrap()).unwrap();
        assert_eq!(first.app_info.app_instance_id, "desktop");
        assert_eq!(first.endpoint_info.port, i32::from(served.port));
        assert_eq!(first.endpoint_info.host_info_list[0].host_address, LOOPBACK);
        assert_eq!(hints[1], None, "unchanged: not sent again");
        assert_eq!(
            hints[2], hints[3],
            "new destination port receives the current hint"
        );
        let third = sync_info_header::decode(hints[2].as_deref().unwrap()).unwrap();
        assert_eq!(
            third.endpoint_info.host_info_list[0].network_prefix_length,
            16
        );
    }

    #[tokio::test]
    async fn telnet_advertises_nothing_across_subnets() {
        let desktop = Device::new("desktop");
        desktop.interfaces.lock().unwrap()[0].host_address = "10.0.0.5".into();
        let helper = telnet_helper(&desktop);
        let hints: Arc<Mutex<Vec<Option<String>>>> = Arc::default();
        let phone = serve(peer(
            AxumStatusCode::OK,
            version_body(),
            None,
            hints.clone(),
        ))
        .await;
        helper
            .telnet(LOOPBACK, phone.port, FAST_TIMEOUT)
            .await
            .unwrap();
        assert_eq!(hints.lock().unwrap().clone(), vec![None]);
    }

    #[tokio::test]
    async fn switch_host_takes_the_first_accepted_identity() {
        let desktop = Device::new("desktop");
        let helper = telnet_helper(&desktop);
        assert_eq!(helper.switch_host(&[], 1, None, FAST_TIMEOUT).await, None);

        let phone = serve(peer(
            AxumStatusCode::OK,
            version_body(),
            Some("phone"),
            Arc::default(),
        ))
        .await;
        let hosts = [host(REFUSING, 2), host(LOOPBACK, 1)];
        let (found, result) = helper
            .switch_host(&hosts, phone.port, Some("phone"), SLOW_TIMEOUT)
            .await
            .unwrap();
        assert_eq!(found.host_address, LOOPBACK);
        assert_eq!(result.version_relation, VersionRelation::EqualTo);

        // Another device at the address is refused; an unknown identity is admitted
        assert_eq!(
            helper
                .switch_host(&hosts, phone.port, Some("tablet"), SLOW_TIMEOUT)
                .await,
            None
        );
        let old = serve(peer(
            AxumStatusCode::OK,
            version_body(),
            None,
            Arc::default(),
        ))
        .await;
        assert!(
            helper
                .switch_host(&hosts, old.port, Some("tablet"), SLOW_TIMEOUT)
                .await
                .is_some()
        );
    }

    #[tokio::test]
    async fn switch_host_returns_once_every_probe_failed() {
        let desktop = Device::new("desktop");
        let helper = telnet_helper(&desktop);
        let closed = closed_port().await;
        let started = Instant::now();
        let hosts = [host(REFUSING, 2), host(LOOPBACK, 1)];
        assert_eq!(
            helper
                .switch_host(&hosts, closed, None, Duration::from_secs(30))
                .await,
            None
        );
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn identity_filter() {
        let result = |peer: Option<&str>| TelnetResult {
            version_relation: VersionRelation::EqualTo,
            peer_app_instance_id: peer.map(str::to_owned),
            max_transport_version: None,
            used_tls: false,
        };
        assert!(result(Some("a")).identity_accepted(Some("a")));
        assert!(!result(Some("b")).identity_accepted(Some("a")));
        assert!(result(None).identity_accepted(Some("a")));
        assert!(result(Some("b")).identity_accepted(None));
    }

    #[tokio::test]
    async fn probe_unpinned_tls_identity_is_anonymous_no_advertise_and_zero_plaintext() {
        use axum::http::Extensions;
        use crosspaste_crypto::{SecureKeyPair, TlsIdentity};

        use crate::net::tls::TransportContext;
        use crate::secure::SecureStore;
        use crate::server::PasteServer;

        let desktop = Device::new("desktop");
        let _served_local = desktop.serve().await;
        let helper = telnet_helper(&desktop);

        // 1. Plaintext-only server must NEVER be contacted by `probe_unpinned_tls_identity`.
        let plain_hints: Arc<Mutex<Vec<Option<String>>>> = Arc::default();
        let plain_server = serve(peer(
            AxumStatusCode::OK,
            version_body(),
            Some("phone"),
            plain_hints.clone(),
        ))
        .await;
        assert_eq!(
            helper
                .probe_unpinned_tls_identity(LOOPBACK, plain_server.port, FAST_TIMEOUT)
                .await,
            None
        );
        assert!(
            plain_hints.lock().unwrap().is_empty(),
            "probe_unpinned_tls_identity must never fall back to plaintext HTTP"
        );

        // 2. TLS 1.3 server observes anonymous TLS (no client cert) and NO crosspaste-sync-info header.
        type ObservedProbe = (bool, bool, Option<String>);
        let observed: Arc<Mutex<Vec<ObservedProbe>>> = Arc::default();
        let observed_clone = observed.clone();
        let server_tls = Arc::new(TlsIdentity::generate());
        let expected_spki = *server_tls.spki_sha256();
        let server_db = Arc::new(crosspaste_storage::Database::open_in_memory().unwrap());
        let server_store = Arc::new(SecureStore::with_tls_identity(
            Arc::new(SecureKeyPair::generate()),
            server_tls,
            Arc::new(crosspaste_storage::secure::SqlSecureDao::new(server_db)),
        ));
        let router = Router::new().route(
            "/sync/telnet",
            get(move |headers: AxumHeaderMap, extensions: Extensions| {
                let observed = observed_clone.clone();
                async move {
                    let (is_tls, has_client_cert) = match extensions.get::<TransportContext>() {
                        Some(TransportContext::Tls {
                            peer_spki_sha256, ..
                        }) => (true, peer_spki_sha256.is_some()),
                        _ => (false, false),
                    };
                    let hint = headers
                        .get(sync_info_header::HEADER)
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_owned);
                    observed
                        .lock()
                        .unwrap()
                        .push((is_tls, has_client_cert, hint));
                    let mut resp = (AxumStatusCode::OK, version_body()).into_response();
                    resp.headers_mut()
                        .insert(HEADER_APP_INSTANCE_ID, HeaderValue::from_static("phone"));
                    resp.headers_mut()
                        .insert(HEADER_MAX_TRANSPORT_VERSION, HeaderValue::from_static("4"));
                    resp
                }
            }),
        );
        let (port_tx, _port_rx) = tokio::sync::watch::channel(0u16);
        let tls_server = PasteServer::new(0, router, port_tx)
            .with_tls(server_store)
            .unwrap();
        let tls_port = tls_server.start().await.unwrap();

        let probe = helper
            .probe_unpinned_tls_identity(LOOPBACK, tls_port, SLOW_TIMEOUT)
            .await
            .expect("anonymous TLS 1.3 probe must succeed");
        assert_eq!(probe.observed_server_spki, expected_spki);
        assert_eq!(
            probe.telnet_result.peer_app_instance_id.as_deref(),
            Some("phone")
        );
        assert_eq!(probe.telnet_result.max_transport_version, Some(4));
        assert!(probe.telnet_result.used_tls);
        assert_eq!(
            *observed.lock().unwrap(),
            vec![(true, false, None)],
            "probe must use TLS 1.3 with no client cert and no address-advertisement header"
        );

        // 3. `switch_host_detailed` distinguishes PinMismatch from Failed and preserves host order.
        let other_spki = [0xEE; 32];
        desktop
            .secure_store
            .save_peer_tls_pin("phone", &other_spki, MAX_TRANSPORT_VERSION)
            .unwrap();
        let hosts = [host(REFUSING, 2), host(LOOPBACK, 1)];
        let outcome = helper
            .switch_host_detailed(&hosts, tls_port, Some("phone"), SLOW_TIMEOUT)
            .await;
        assert_eq!(outcome.matched, None);
        assert_eq!(outcome.pin_mismatched_hosts, vec![host(LOOPBACK, 1)]);

        tls_server.stop().await;
    }
}
