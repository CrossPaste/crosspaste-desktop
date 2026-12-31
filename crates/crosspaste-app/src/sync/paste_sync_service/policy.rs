//! Sans-I/O delivery routing, retry scheduling, HTTP-to-WebSocket failover caching, receipt
//! deduplication, and cross-subnet relay target/host resolution policy for [`super::PasteSyncService`].
//!
//! Pure synchronous functions and state containers with no async runtime, HTTP/WS I/O, DNS
//! lookups, or database dependencies.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::time::Duration;

use crosspaste_core::dto::sync::HostInfo;
use crosspaste_core::exception::StandardErrorCode as Code;
use crosspaste_core::paste::{PasteData, PasteItem};
use crosspaste_storage::sync::{SyncRuntimeInfo, sync_state};
use sha2::{Digest, Sha256};

use crate::net::client_api::{ClientApiError, ClientApiResult};
use crate::net::sync_api::VersionRelation;
use crate::net::ws::is_ws_payload_too_large;
use crate::net::{HostAndPort, normalize_routable_ipv4};

const RECENT_RECEIPT_LIMIT: usize = 4096;

/// A numbered delivery and a digest of its wire payload. Peers can reuse an ID for new
/// content, so only an identical payload under the same ID counts as a retry.
pub(super) type Receipt = (String, i64, [u8; 32]);

pub(super) fn compute_receipt(paste: &PasteData) -> Option<Receipt> {
    if paste.id <= 0 {
        return None;
    }
    let payload = serde_json::to_vec(paste).ok()?;
    Some((
        paste.app_instance_id.clone(),
        paste.id,
        Sha256::digest(payload).into(),
    ))
}

/// Bounded FIFO deduplication ring of recently received live paste deliveries.
#[derive(Default)]
pub(super) struct RecentReceipts {
    order: VecDeque<Receipt>,
    ids: HashSet<Receipt>,
}

impl RecentReceipts {
    pub(super) fn contains(&self, receipt: &Receipt) -> bool {
        self.ids.contains(receipt)
    }

    pub(super) fn insert(&mut self, receipt: Receipt) {
        if self.ids.insert(receipt.clone()) {
            self.order.push_back(receipt);
        }
        if self.order.len() > RECENT_RECEIPT_LIMIT
            && let Some(expired) = self.order.pop_front()
        {
            self.ids.remove(&expired);
        }
    }
}

/// Normalizes and bounds incoming relay-seen peer IDs.
pub(super) fn sanitize_relay_seen<'a>(
    seen: impl Iterator<Item = &'a str>,
    max_relay_ids: usize,
) -> BTreeSet<String> {
    seen.map(str::trim)
        .filter(|id| !id.is_empty())
        .take(max_relay_ids)
        .map(str::to_owned)
        .collect()
}

/// Evaluates whether a duplicate live delivery from `peer` should still be acknowledged or refused
/// according to the peer's current `allow_receive` flag.
pub(super) fn evaluate_duplicate_receive_peer(peer: Option<&SyncRuntimeInfo>) -> Result<(), Code> {
    match peer {
        Some(info) if info.allow_receive => Ok(()),
        Some(_) => Err(Code::SYNC_NOT_ALLOW_RECEIVE_BY_USER),
        None => Err(Code::NOT_FOUND_APP_INSTANCE_ID),
    }
}

/// Pure Sans-I/O cache tracking peers whose HTTP endpoint failed over to an active WebSocket
/// reverse channel, scoped to `(HostAndPort, ws_session_id)`.
#[derive(Debug, Default)]
pub(super) struct ReverseChannelCache {
    endpoints: HashMap<String, (HostAndPort, u64)>,
}

impl ReverseChannelCache {
    pub(super) fn is_valid_and_prune(
        &mut self,
        peer: &str,
        address: &HostAndPort,
        current_session: Option<u64>,
    ) -> bool {
        let matches = self
            .endpoints
            .get(peer)
            .is_some_and(|(cached_address, cached_session)| {
                cached_address == address && current_session == Some(*cached_session)
            });
        if !matches {
            self.endpoints.remove(peer);
        }
        matches
    }

    pub(super) fn record_if_matching(
        &mut self,
        peer: &str,
        address: HostAndPort,
        session_id: u64,
        current_session: Option<u64>,
    ) {
        if current_session == Some(session_id) {
            self.endpoints
                .insert(peer.to_owned(), (address, session_id));
        }
    }

    pub(super) fn clear(&mut self, peer: &str) {
        self.endpoints.remove(peer);
    }

    #[cfg(test)]
    pub(super) fn cached_endpoint(&self, peer: &str) -> Option<HostAndPort> {
        self.endpoints.get(peer).map(|(address, _)| address.clone())
    }
}

/// Pure outcome of one local fan-out delivery attempt across target peers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum LocalBatchOutcome {
    Done,
    RetryAfter {
        delay: Duration,
        failed_peer_ids: HashSet<String>,
    },
}

/// Pure channel selection for delivering one paste to one peer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum DeliveryRoute {
    Reject(Code),
    FilePush { address: HostAndPort },
    HttpWithWsFallback { address: HostAndPort },
    WebSocketDirect { is_extension: bool },
}

/// Pure decision after a send on a cached reverse-channel WebSocket fails.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CachedWsFailureAction {
    FallbackToHttp { skip_ws_fallback: bool },
    SurfaceError,
}

/// Pure decision after an HTTP paste send fails.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HttpFailureAction {
    FallbackToWs { session_id: u64 },
    ReturnHttpError,
}

/// Pure first-stage plan for resolving a peer's numeric [`HostInfo`] for relay subnet filtering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum RelayHostResolutionPlan {
    Resolved(HostInfo),
    LookupHostname {
        hostname: String,
        fallback_active: Option<HostInfo>,
    },
    FallbackAdvertised {
        fallback_active: Option<HostInfo>,
    },
}

pub(super) fn is_eligible_local_target(
    local_id: &str,
    info: &SyncRuntimeInfo,
    version_relation: VersionRelation,
    is_file: bool,
    allowed: Option<&HashSet<String>>,
) -> bool {
    if info.app_instance_id == local_id {
        return false;
    }
    if allowed.is_some_and(|targets| !targets.contains(&info.app_instance_id)) {
        return false;
    }
    if !info.allow_send
        || info.connect_state != sync_state::CONNECTED
        || version_relation != VersionRelation::EqualTo
    {
        return false;
    }
    // Desktop-to-extension file sends are post-first-release work.
    if info.platform.is_extension() && is_file {
        return false;
    }
    true
}

/// Builds the `X-CrossPaste-Relay-Seen` peer list for a local fan-out round, returning `None`
/// if it exceeds `max_relay_ids`.
pub(super) fn build_local_seen_set<'a>(
    local_id: &str,
    pending_peer_ids: impl Iterator<Item = &'a str>,
    max_relay_ids: usize,
) -> Option<Vec<String>> {
    let mut seen = BTreeSet::new();
    seen.insert(local_id.to_owned());
    seen.extend(pending_peer_ids.map(str::to_owned));
    (seen.len() <= max_relay_ids).then(|| seen.into_iter().collect())
}

/// Evaluates delivery results for a local fan-out attempt and computes the next retry delay and
/// retriable peer subset.
pub(super) fn evaluate_local_batch_results(
    results: &[(String, ClientApiResult<()>)],
    attempt: usize,
    max_attempts: usize,
    retry_base_delay: Duration,
) -> LocalBatchOutcome {
    let mut failed_peer_ids = HashSet::new();
    for (peer_id, result) in results {
        if let Err(error) = result
            && !is_non_retriable(error)
        {
            failed_peer_ids.insert(peer_id.clone());
        }
    }
    if failed_peer_ids.is_empty() || attempt + 1 >= max_attempts {
        LocalBatchOutcome::Done
    } else {
        LocalBatchOutcome::RetryAfter {
            delay: retry_base_delay * (1 << attempt),
            failed_peer_ids,
        }
    }
}

/// Validates direct `send_local` preconditions before routing the paste.
///
/// Explicit manual sends (`send_local`) override auto-sync content-type and file-size settings;
/// per-device `allow_send` is still enforced downstream by [`select_delivery_route`].
pub(super) fn validate_send_local_request<'a>(
    paste: Option<&'a PasteData>,
    peer: Option<&'a SyncRuntimeInfo>,
) -> Result<(&'a PasteData, &'a SyncRuntimeInfo), Code> {
    let peer = peer.ok_or(Code::NOT_FOUND_APP_INSTANCE_ID)?;
    let paste = paste
        .filter(|paste| !paste.remote)
        .ok_or(Code::SYNC_PASTE_NOT_FOUND_DATA)?;
    if paste.is_file_type()
        || paste
            .paste_appear_item
            .as_ref()
            .is_some_and(|item| matches!(item, PasteItem::Files(_) | PasteItem::Images(_)))
    {
        return Err(Code::SYNC_PASTE_NOT_FOUND_RESOURCE);
    }
    Ok((paste, peer))
}

pub(super) fn http_address(peer: &SyncRuntimeInfo) -> Option<HostAndPort> {
    let port = u16::try_from(peer.port).ok().filter(|&port| port > 0)?;
    let host = peer
        .connect_host_address
        .as_deref()
        .filter(|host| !host.is_empty())?;
    Some(HostAndPort::new(host, port))
}

/// Selects the outbound transport route for sending a paste to `peer`.
pub(super) fn select_delivery_route(
    paste_is_remote: bool,
    paste_is_file: bool,
    peer: &SyncRuntimeInfo,
    has_file_push: bool,
) -> DeliveryRoute {
    if !peer.allow_send {
        return DeliveryRoute::Reject(Code::SYNC_NOT_ALLOW_SEND_BY_USER);
    }
    if peer.connect_state != sync_state::CONNECTED {
        return DeliveryRoute::Reject(Code::CANT_GET_SYNC_ADDRESS);
    }
    let is_extension = peer.platform.is_extension();
    if paste_is_remote && paste_is_file {
        if is_extension {
            return DeliveryRoute::Reject(Code::SYNC_PASTE_NOT_FOUND_RESOURCE);
        }
        let Some(address) = http_address(peer) else {
            return DeliveryRoute::Reject(Code::CANT_GET_SYNC_ADDRESS);
        };
        if !has_file_push {
            return DeliveryRoute::Reject(Code::SYNC_PASTE_NOT_FOUND_RESOURCE);
        }
        return DeliveryRoute::FilePush { address };
    }
    if !is_extension && let Some(address) = http_address(peer) {
        return DeliveryRoute::HttpWithWsFallback { address };
    }
    DeliveryRoute::WebSocketDirect { is_extension }
}

/// Classifies an error from sending over a cached reverse-channel WebSocket.
pub(super) fn classify_cached_ws_failure(error: &ClientApiError) -> CachedWsFailureAction {
    if is_ws_payload_too_large(error) {
        CachedWsFailureAction::FallbackToHttp {
            skip_ws_fallback: true,
        }
    } else if is_ws_transport_unavailable(error) {
        CachedWsFailureAction::FallbackToHttp {
            skip_ws_fallback: false,
        }
    } else {
        CachedWsFailureAction::SurfaceError
    }
}

/// Decides whether a failed HTTP paste send should fail over to an active WebSocket reverse
/// channel.
pub(super) fn decide_http_send_failure(
    http_error: &ClientApiError,
    skip_ws_fallback: bool,
    active_ws_session_id: Option<u64>,
) -> HttpFailureAction {
    if skip_ws_fallback || !should_fallback_to_websocket(http_error) {
        return HttpFailureAction::ReturnHttpError;
    }
    match active_ws_session_id {
        Some(session_id) => HttpFailureAction::FallbackToWs { session_id },
        None => HttpFailureAction::ReturnHttpError,
    }
}

/// Selects the error to surface when WebSocket reverse-channel failover also fails: transport
/// unavailability keeps the original HTTP error, while an explicit peer reply surfaces directly.
pub(super) fn select_ws_fallback_error(
    http_error: ClientApiError,
    ws_error: ClientApiError,
) -> ClientApiError {
    if is_ws_transport_unavailable(&ws_error) {
        http_error
    } else {
        ws_error
    }
}

/// Whether a failed HTTP paste send should fall back to an active WebSocket reverse channel.
/// Transport failures and stale-IP identity/key mismatches fall back; explicit receive/send
/// policy refusals do not.
pub(super) fn should_fallback_to_websocket(http_error: &ClientApiError) -> bool {
    match http_error {
        ClientApiError::ConnectionRefused
        | ClientApiError::RequestTimeout
        | ClientApiError::DecryptFail
        | ClientApiError::TlsPinMismatch
        | ClientApiError::UnknownError => true,
        ClientApiError::EncryptFail => false,
        ClientApiError::Failure(fail) => {
            fail.error_code != Code::SYNC_NOT_ALLOW_RECEIVE_BY_APP.code()
                && fail.error_code != Code::SYNC_NOT_ALLOW_SEND_BY_APP.code()
                && fail.error_code != Code::SYNC_PASTE_REJECTED_BY_PEER.code()
                && fail.error_code != Code::SYNC_NOT_ALLOW_RECEIVE_BY_USER.code()
                && fail.error_code != Code::SYNC_NOT_ALLOW_SEND_BY_USER.code()
        }
    }
}

pub(super) fn is_ws_transport_unavailable(error: &ClientApiError) -> bool {
    matches!(
        error,
        ClientApiError::ConnectionRefused | ClientApiError::RequestTimeout
    )
}

/// Kotlin `SyncPasteTaskExecutor.isNonRetriable`: permanent policy, auth, or peer-identity
/// rejections that must not be retried.
pub(super) fn is_non_retriable(error: &ClientApiError) -> bool {
    error.error_code().is_some_and(|code| {
        code == Code::SYNC_NOT_ALLOW_RECEIVE_BY_APP.code()
            || code == Code::SYNC_NOT_ALLOW_SEND_BY_APP.code()
            || code == Code::DECRYPT_FAIL.code()
            || code == Code::SYNC_PASTE_REJECTED_BY_PEER.code()
            || code == Code::NOT_MATCH_APP_INSTANCE_ID.code()
    })
}

// ---------------------------------------------------------------------------
// Cross-subnet relay policy
// ---------------------------------------------------------------------------

pub(super) fn is_eligible_relay_candidate(
    local_id: &str,
    source_id: &str,
    peer: &SyncRuntimeInfo,
    relay_seen: &BTreeSet<String>,
    paste_is_file: bool,
    version_relation: Option<VersionRelation>,
) -> bool {
    peer.app_instance_id != local_id
        && peer.app_instance_id != source_id
        && !relay_seen.contains(&peer.app_instance_id)
        && peer.allow_send
        && peer.connect_state == sync_state::CONNECTED
        && !(paste_is_file && peer.platform.is_extension())
        && version_relation == Some(VersionRelation::EqualTo)
}

/// Whether a paste arriving from `source` should be relayed to `target` (always allowed when
/// either endpoint is an extension; otherwise only across different subnets).
pub(super) fn should_relay_to_peer(
    source_is_extension: bool,
    target_is_extension: bool,
    source_host: Option<&HostInfo>,
    target_host: Option<&HostInfo>,
) -> bool {
    if source_is_extension || target_is_extension {
        return true;
    }
    match (source_host, target_host) {
        (Some(src), Some(dst)) => !src.filter(&dst.host_address),
        _ => false,
    }
}

/// Builds the outgoing relay-seen hop list, returning `None` if adding this hop or its targets
/// would exceed `max_relay_ids` (truncating would forget earlier hops and risk loops).
pub(super) fn build_relay_seen_set(
    mut seen: BTreeSet<String>,
    local_id: &str,
    source_id: &str,
    target_ids: impl Iterator<Item = String>,
    max_relay_ids: usize,
) -> Option<Vec<String>> {
    seen.insert(local_id.to_owned());
    seen.insert(source_id.to_owned());
    seen.extend(target_ids);
    (seen.len() <= max_relay_ids).then(|| seen.into_iter().collect())
}

fn match_advertised_host_or_slash32(info: &SyncRuntimeInfo, ip: String) -> HostInfo {
    if let Some(matched) = info
        .host_info_list
        .iter()
        .find(|entry| entry.host_address == ip)
    {
        matched.clone()
    } else {
        HostInfo {
            network_prefix_length: 32,
            host_address: ip,
            last_seen: 0,
        }
    }
}

/// First stage of Kotlin `SyncPasteTaskExecutor.resolveRelayHostInfo` (`#5386`): determines
/// whether a numeric [`HostInfo`] is already known (literal IP or observed routable IPv4), or
/// whether an async hostname lookup is required.
pub(super) fn plan_relay_host_resolution(
    info: &SyncRuntimeInfo,
    observed_remote_ip: Option<&str>,
) -> RelayHostResolutionPlan {
    let active_host = info
        .connect_host_address
        .as_deref()
        .map(str::trim)
        .filter(|h| !h.is_empty());
    let active = active_host.and_then(|host| {
        info.connect_network_prefix_length.map(|prefix| HostInfo {
            network_prefix_length: prefix,
            host_address: host.to_owned(),
            last_seen: 0,
        })
    });
    if let Some(ref host_info) = active
        && !host_info.is_hostname()
    {
        return RelayHostResolutionPlan::Resolved(host_info.clone());
    }
    if let Some(host) = active_host {
        let candidate = HostInfo {
            network_prefix_length: info.connect_network_prefix_length.unwrap_or(32),
            host_address: host.to_owned(),
            last_seen: 0,
        };
        if !candidate.is_hostname() {
            return RelayHostResolutionPlan::Resolved(candidate);
        }
        if let Some(observed_ip) = normalize_routable_ipv4(observed_remote_ip) {
            return RelayHostResolutionPlan::Resolved(match_advertised_host_or_slash32(
                info,
                observed_ip,
            ));
        }
        return RelayHostResolutionPlan::LookupHostname {
            hostname: host.to_owned(),
            fallback_active: active,
        };
    }
    RelayHostResolutionPlan::FallbackAdvertised {
        fallback_active: active,
    }
}

/// Second stage of relay host resolution after an optional DNS lookup completes or times out:
/// - Single unambiguous IPv4 answer -> matched advertised entry or `/32`
/// - Multiple distinct IPv4 answers -> preserve hostname entry (`fallback_active`) so relay is
///   never suppressed on an ambiguous subnet
/// - DNS empty / timed out -> single freshest advertised numeric IP if unambiguous, else
///   `fallback_active`
pub(super) fn complete_relay_host_resolution(
    info: &SyncRuntimeInfo,
    fallback_active: Option<HostInfo>,
    resolved_ips: Option<&[String]>,
) -> Option<HostInfo> {
    if let Some(ips) = resolved_ips {
        match ips {
            [single_ip] => {
                return Some(match_advertised_host_or_slash32(info, single_ip.clone()));
            }
            [_, _, ..] => {
                return fallback_active;
            }
            [] => {}
        }
    }
    let numeric_hosts: Vec<&HostInfo> = info
        .host_info_list
        .iter()
        .filter(|entry| !entry.host_address.trim().is_empty() && !entry.is_hostname())
        .collect();
    let freshest_last_seen = numeric_hosts.iter().map(|entry| entry.last_seen).max();
    if let Some(max_seen) = freshest_last_seen {
        let freshest: Vec<&HostInfo> = numeric_hosts
            .into_iter()
            .filter(|entry| entry.last_seen == max_seen)
            .collect();
        if freshest.len() == 1 {
            return Some(freshest[0].clone());
        }
    }
    fallback_active
}

#[cfg(test)]
mod tests {
    use crosspaste_core::platform::Platform;

    use super::*;

    fn platform(name: &str) -> Platform {
        Platform {
            name: name.into(),
            arch: "arm64".into(),
            bit_mode: 64,
            version: "15.0".into(),
        }
    }

    fn peer(id: &str, host: Option<&str>, port: i32, platform_name: &str) -> SyncRuntimeInfo {
        SyncRuntimeInfo {
            app_instance_id: id.into(),
            app_version: "3.0.0".into(),
            user_name: "user".into(),
            device_id: format!("dev-{id}"),
            device_name: format!("Device {id}"),
            platform: platform(platform_name),
            host_info_list: Vec::new(),
            port,
            note_name: None,
            connect_network_prefix_length: Some(24),
            connect_host_address: host.map(Into::into),
            connect_state: sync_state::CONNECTED,
            allow_send: true,
            allow_receive: true,
            create_time: 1,
            modify_time: 1,
        }
    }

    #[test]
    fn reverse_channel_cache_validates_endpoint_and_session_id() {
        let mut cache = ReverseChannelCache::default();
        let addr_a = HostAndPort::new("10.0.0.2", 13129);
        let addr_b = HostAndPort::new("10.0.0.3", 13129);

        // Stale session id is not recorded.
        cache.record_if_matching("peer", addr_a.clone(), 1, Some(2));
        assert_eq!(cache.cached_endpoint("peer"), None);

        cache.record_if_matching("peer", addr_a.clone(), 2, Some(2));
        assert!(cache.is_valid_and_prune("peer", &addr_a, Some(2)));
        // Endpoint change or session rotation invalidates and prunes entry.
        assert!(!cache.is_valid_and_prune("peer", &addr_b, Some(2)));
        assert_eq!(cache.cached_endpoint("peer"), None);

        cache.record_if_matching("peer", addr_a.clone(), 2, Some(2));
        assert!(!cache.is_valid_and_prune("peer", &addr_a, Some(3)));
        assert_eq!(cache.cached_endpoint("peer"), None);
    }

    #[test]
    fn delivery_route_failover_and_retry_classification() {
        let desktop = peer("peer-d", Some("10.0.0.2"), 13129, Platform::MACOS);
        let ext = peer(
            "peer-e",
            Some("10.0.0.2"),
            13129,
            Platform::CHROME_EXTENSION,
        );

        assert_eq!(
            select_delivery_route(false, false, &desktop, true),
            DeliveryRoute::HttpWithWsFallback {
                address: HostAndPort::new("10.0.0.2", 13129)
            }
        );
        assert_eq!(
            select_delivery_route(true, true, &desktop, true),
            DeliveryRoute::FilePush {
                address: HostAndPort::new("10.0.0.2", 13129)
            }
        );
        assert_eq!(
            select_delivery_route(true, true, &ext, true),
            DeliveryRoute::Reject(Code::SYNC_PASTE_NOT_FOUND_RESOURCE)
        );
        assert_eq!(
            select_delivery_route(false, false, &ext, true),
            DeliveryRoute::WebSocketDirect { is_extension: true }
        );

        // Policy refusals never fail over to WS; transport failures do.
        let policy_err =
            ClientApiError::with_code(Code::SYNC_NOT_ALLOW_RECEIVE_BY_USER, "not allowed");
        assert_eq!(
            decide_http_send_failure(&policy_err, false, Some(7)),
            HttpFailureAction::ReturnHttpError
        );
        assert_eq!(
            decide_http_send_failure(&ClientApiError::RequestTimeout, false, Some(7)),
            HttpFailureAction::FallbackToWs { session_id: 7 }
        );
        assert_eq!(
            decide_http_send_failure(&ClientApiError::RequestTimeout, true, Some(7)),
            HttpFailureAction::ReturnHttpError
        );

        // Retry scheduler filters non-retriable peers and computes exponential delay.
        let results = vec![
            ("p1".into(), Err(ClientApiError::RequestTimeout)),
            (
                "p2".into(),
                Err(ClientApiError::with_code(Code::DECRYPT_FAIL, "bad key")),
            ),
            ("p3".into(), Ok(())),
        ];
        assert_eq!(
            evaluate_local_batch_results(&results, 1, 3, Duration::from_secs(1)),
            LocalBatchOutcome::RetryAfter {
                delay: Duration::from_secs(2),
                failed_peer_ids: HashSet::from(["p1".to_owned()]),
            }
        );
        assert_eq!(
            evaluate_local_batch_results(&results, 2, 3, Duration::from_secs(1)),
            LocalBatchOutcome::Done
        );
    }

    #[test]
    fn relay_host_resolution_and_subnet_rules_are_pure() {
        let mut hostname_peer = peer("peer-h", Some("studio.local"), 13129, Platform::MACOS);
        hostname_peer.host_info_list = vec![
            HostInfo {
                network_prefix_length: 24,
                host_address: "192.168.50.10".into(),
                last_seen: 100,
            },
            HostInfo {
                network_prefix_length: 24,
                host_address: "10.0.0.10".into(),
                last_seen: 50,
            },
        ];

        // Observed routable IPv4 resolves immediately without DNS, inheriting matching prefix.
        assert_eq!(
            plan_relay_host_resolution(&hostname_peer, Some("192.168.50.10")),
            RelayHostResolutionPlan::Resolved(HostInfo {
                network_prefix_length: 24,
                host_address: "192.168.50.10".into(),
                last_seen: 100,
            })
        );

        // Without observed IP, requests hostname lookup; ambiguous multi-A preserves hostname fallback.
        let RelayHostResolutionPlan::LookupHostname {
            hostname,
            fallback_active,
        } = plan_relay_host_resolution(&hostname_peer, None)
        else {
            panic!("expected LookupHostname");
        };
        assert_eq!(hostname, "studio.local");
        assert_eq!(
            complete_relay_host_resolution(
                &hostname_peer,
                fallback_active.clone(),
                Some(&["192.168.50.10".into(), "10.0.0.10".into()]),
            ),
            fallback_active
        );
        // DNS timeout falls back to the single freshest advertised numeric host.
        assert_eq!(
            complete_relay_host_resolution(&hostname_peer, fallback_active, None),
            Some(HostInfo {
                network_prefix_length: 24,
                host_address: "192.168.50.10".into(),
                last_seen: 100,
            })
        );

        // Same-subnet peers do not relay; cross-subnet or extension peers do.
        let src = HostInfo {
            network_prefix_length: 24,
            host_address: "192.168.1.5".into(),
            last_seen: 0,
        };
        let same_sub = HostInfo {
            network_prefix_length: 24,
            host_address: "192.168.1.9".into(),
            last_seen: 0,
        };
        let other_sub = HostInfo {
            network_prefix_length: 24,
            host_address: "10.0.0.9".into(),
            last_seen: 0,
        };
        assert!(!should_relay_to_peer(
            false,
            false,
            Some(&src),
            Some(&same_sub)
        ));
        assert!(should_relay_to_peer(
            false,
            false,
            Some(&src),
            Some(&other_sub)
        ));
        assert!(should_relay_to_peer(true, false, None, None));
    }

    #[test]
    fn validate_send_local_request_allows_mixed_non_file_paste_with_companion_image() {
        let companion_image = PasteItem::Images(crosspaste_core::paste::create::files(
            vec![],
            None,
            vec!["app/1/preview.png".into()],
            indexmap::IndexMap::from([(
                "preview.png".into(),
                crosspaste_core::paste::FileInfoTree::File {
                    size: 128,
                    hash: "img".into(),
                },
            )]),
            None,
        ));
        let mixed_html = PasteData {
            id: 1,
            paste_type: crosspaste_core::paste::PasteType::HTML.code,
            paste_appear_item: Some(PasteItem::Html(crosspaste_core::paste::create::html(
                vec![],
                "<table></table>".into(),
                None,
            ))),
            paste_collection: crosspaste_core::paste::PasteCollection {
                paste_items: vec![companion_image.clone()],
            },
            ..PasteData::default()
        };
        let target = peer("peer-1", Some("10.0.0.2"), 13129, Platform::MACOS);

        assert!(validate_send_local_request(Some(&mixed_html), Some(&target)).is_ok());

        // True file/image primary paste still routes through file push, not non-file send_local.
        let image_primary = PasteData {
            id: 2,
            paste_type: crosspaste_core::paste::PasteType::IMAGE.code,
            paste_appear_item: Some(companion_image),
            ..PasteData::default()
        };
        assert_eq!(
            validate_send_local_request(Some(&image_primary), Some(&target)),
            Err(Code::SYNC_PASTE_NOT_FOUND_RESOURCE)
        );
    }
}
