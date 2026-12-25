//! Pure grouping, Pairing v3 session filtering/timers, input validation, blacklist filtering,
//! view-model mapping, and pairing error/recovery helpers for Devices.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::{Ipv4Addr, SocketAddr};

use crosspaste_app::device::is_self_sync_info;
use crosspaste_app::net::sync_api::{MAX_TRANSPORT_VERSION, VersionRelation};
use crosspaste_app::net::{
    HostAndPort, MAX_HOSTNAME_LENGTH, is_valid_host as app_is_valid_host,
    is_valid_hostname as app_is_valid_hostname, is_valid_ip as app_is_valid_ip,
    normalize_host as app_normalize_host, normalize_routable_ipv4,
};
use crosspaste_app::pairing::protocol_service::{
    PairingV3PinResult, PairingV3RefreshResult, PairingV3StartResult,
};
use crosspaste_app::sync::SyncRuntimeInfo;
use crosspaste_core::dto::pairing_v3::PairingV3ErrorCode;
use crosspaste_core::dto::sync::{HostInfo, SyncInfo};

use super::models::{
    DeviceConnectState, DevicePlatformKind, NearbyDeviceViewModel, PairedDeviceViewModel,
    PairingRole, PairingSessionState, PairingSessionViewModel, PairingV3Recovery, PairingV3UiError,
    PairingV3UiResult,
};

/// Sticky online / offline grouping state, 1:1 port of Kotlin `DeviceGroups`.
///
/// A `CONNECTING` transition inherits the device's previous bucket so periodic re-probes
/// against an offline peer do not make it jump between online and offline lists.
#[derive(Debug, Default, Clone)]
pub struct StickyDeviceGroups {
    last_online: HashMap<String, bool>,
}

impl StickyDeviceGroups {
    pub fn partition(
        &mut self,
        devices: Vec<PairedDeviceViewModel>,
    ) -> (Vec<PairedDeviceViewModel>, Vec<PairedDeviceViewModel>) {
        let mut next_last_online = HashMap::with_capacity(devices.len());
        let mut online = Vec::new();
        let mut offline = Vec::new();

        for device in devices {
            let is_online = match device.connect_state {
                DeviceConnectState::Disconnected => false,
                DeviceConnectState::Connecting => self
                    .last_online
                    .get(&device.app_instance_id)
                    .copied()
                    .unwrap_or(false),
                _ => true,
            };
            next_last_online.insert(device.app_instance_id.clone(), is_online);
            if is_online {
                online.push(device);
            } else {
                offline.push(device);
            }
        }

        self.last_online = next_last_online;
        (online, offline)
    }
}

/// Default Pairing v3 PIN lifetime in seconds (Kotlin `PairingV3.DEFAULT_PIN_LIFETIME = 30.seconds`).
pub const PAIRING_DEFAULT_PIN_LIFETIME_SECONDS: f64 = 30.0;

/// Default Pairing v3 acceptance window renewal interval in seconds
/// (Kotlin `PairingAcceptanceWindow.DEFAULT_WINDOW_DURATION / 2 = 2.5 minutes`).
pub const PAIRING_ACCEPTANCE_WINDOW_RENEW_INTERVAL_SECS: u64 = 150;

/// Fixed QR bitmap resolution matching Kotlin `val qrBitmapSize = 512`.
pub const PAIRING_QR_BITMAP_SIZE: i32 = 512;

/// ZXing `QRCodeWriter` default quiet zone (4 modules per side).
pub const PAIRING_QR_QUIET_ZONE_MODULES: i32 = 4;

/// QR display width ratio matching Kotlin `(maxWidth * 0.65f).coerceIn(120.dp, 320.dp)`.
pub const PAIRING_QR_WIDTH_RATIO: f64 = 0.65;

/// Minimum QR display size in logical pixels.
pub const PAIRING_QR_MIN_DISPLAY_SIZE: f64 = 120.0;

/// Maximum QR display size in logical pixels.
pub const PAIRING_QR_MAX_DISPLAY_SIZE: f64 = 320.0;

/// Default QR token lifetime in seconds matching Kotlin `AppTokenService` (`100 * 300ms = 30s`).
pub const PAIRING_QR_LIFETIME_SECONDS: i64 = 30;

/// Pairing v3 6-digit PIN length.
pub const PAIRING_PIN_LENGTH: usize = 6;

/// Default CrossPaste sync server port string.
pub const DEFAULT_SYNC_PORT: &str = "13129";

/// Returns `true` for acceptor states that auto-close their own token card
/// (`Trusted` and `Cancelled`), matching Kotlin `PairingV3TokenCards.kt`.
pub fn is_pairing_session_self_dismissing(state: PairingSessionState) -> bool {
    matches!(
        state,
        PairingSessionState::Trusted | PairingSessionState::Cancelled
    )
}

/// Filters Pairing v3 sessions down to those where the local device is the acceptor.
pub fn acceptor_pairing_sessions(
    sessions: &[PairingSessionViewModel],
) -> Vec<PairingSessionViewModel> {
    sessions
        .iter()
        .filter(|s| s.role == PairingRole::Acceptor)
        .cloned()
        .collect()
}

/// Sessions that need a visible floating token card on the acceptor side, matching Kotlin
/// `PairingV3TokenCards.kt`.
///
/// Self-dismissing states (`Trusted`, `Cancelled`) auto-close; `Rejected` is hidden without being
/// dismissed so the initiator's next request still receives `PAIRING_REJECTED`.
pub fn visible_token_card_sessions(
    sessions: &[PairingSessionViewModel],
) -> Vec<PairingSessionViewModel> {
    sessions
        .iter()
        .filter(|s| {
            s.role == PairingRole::Acceptor
                && !is_pairing_session_self_dismissing(s.state)
                && s.state != PairingSessionState::Rejected
        })
        .cloned()
        .collect()
}

/// Returns acceptor session IDs in self-dismissing states (`Trusted` / `Cancelled`).
pub fn self_dismissing_session_ids(sessions: &[PairingSessionViewModel]) -> Vec<String> {
    sessions
        .iter()
        .filter(|s| s.role == PairingRole::Acceptor && is_pairing_session_self_dismissing(s.state))
        .map(|s| s.session_id.clone())
        .collect()
}

/// Returns the most recent initiator session targeting `peer_app_instance_id`.
pub fn latest_initiator_session(
    sessions: &[PairingSessionViewModel],
    peer_app_instance_id: &str,
) -> Option<PairingSessionViewModel> {
    sessions
        .iter()
        .filter(|s| {
            s.role == PairingRole::Initiator && s.peer_app_instance_id == peer_app_instance_id
        })
        .max_by_key(|s| s.created_at)
        .cloned()
}

/// Returns the most recent non-terminal initiator session targeting `peer_app_instance_id`.
pub fn latest_active_initiator_session(
    sessions: &[PairingSessionViewModel],
    peer_app_instance_id: &str,
) -> Option<PairingSessionViewModel> {
    sessions
        .iter()
        .filter(|s| {
            s.role == PairingRole::Initiator
                && s.peer_app_instance_id == peer_app_instance_id
                && !s.state.is_terminal()
        })
        .max_by_key(|s| s.created_at)
        .cloned()
}

/// Rounded-up whole seconds remaining before `expires_at_ms` (epoch millis), clamped at `0`.
pub fn pairing_seconds_until(expires_at_ms: i64, now_epoch_ms: i64) -> i64 {
    let diff = expires_at_ms.saturating_sub(now_epoch_ms);
    if diff <= 0 {
        0
    } else {
        diff.saturating_add(999) / 1000
    }
}

/// Draining progress bar fraction in `[0.0, 1.0]` for a Pairing v3 PIN countdown.
pub fn pairing_pin_progress(seconds_remaining: i64, lifetime_seconds: f64) -> f64 {
    if !lifetime_seconds.is_finite() || lifetime_seconds <= 0.0 {
        return 0.0;
    }
    ((seconds_remaining as f64) / lifetime_seconds).clamp(0.0, 1.0)
}

/// Computes the clamped logical QR display size matching Kotlin
/// `(availableWidth * 0.65f).coerceIn(120.dp, 320.dp)`.
pub fn pairing_qr_display_size(available_width: f64) -> f64 {
    if !available_width.is_finite() {
        return PAIRING_QR_MIN_DISPLAY_SIZE;
    }
    (available_width * PAIRING_QR_WIDTH_RATIO)
        .clamp(PAIRING_QR_MIN_DISPLAY_SIZE, PAIRING_QR_MAX_DISPLAY_SIZE)
}

/// Whole seconds remaining before the current QR payload expires, clamped to `0..=30`.
/// Returns `30` while loading (`expires_at_ms <= 0`) so the countdown never flashes `0`.
pub fn pairing_qr_seconds_remaining(expires_at_ms: i64, now_epoch_ms: i64) -> i64 {
    if expires_at_ms <= 0 {
        return PAIRING_QR_LIFETIME_SECONDS;
    }
    pairing_seconds_until(expires_at_ms, now_epoch_ms).min(PAIRING_QR_LIFETIME_SECONDS)
}

/// One-shot gate for auto-confirming a Pairing v3 verification dialog the first time all
/// 6 digits are entered. Once consumed (by auto-confirm or a complete manual submission),
/// subsequent attempts in the same dialog require an explicit Confirm action so editing a
/// mistyped digit, refreshing the PIN, or retrying after failure never triggers unintended
/// submissions (Kotlin `#5382`).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct TokenAutoConfirmGate {
    consumed: bool,
}

impl TokenAutoConfirmGate {
    pub const fn new() -> Self {
        Self { consumed: false }
    }

    pub const fn consumed(&self) -> bool {
        self.consumed
    }

    pub fn try_consume(&mut self, can_auto_confirm: bool) -> bool {
        if !can_auto_confirm || self.consumed {
            return false;
        }
        self.consumed = true;
        true
    }

    pub fn mark_consumed(&mut self) {
        self.consumed = true;
    }
}

/// Sanitizes an IPv4 input field to ASCII digits and `.`, limited to 15 characters.
pub fn format_ip_input(raw: &str) -> String {
    raw.chars()
        .filter(|c| c.is_ascii_digit() || *c == '.')
        .take(15)
        .collect()
}

/// Sanitizes a manual device IP/hostname input by stripping line breaks while preserving raw
/// characters (so pasted `host:port` or URLs stay visibly invalid rather than being rewritten
/// into a different hostname), capped to [`MAX_HOSTNAME_LENGTH`] trimmed characters
/// (Kotlin `#5386`).
pub fn sanitize_host_input(raw: &str) -> String {
    let cleaned: String = raw.chars().filter(|&c| c != '\r' && c != '\n').collect();
    if cleaned.trim().chars().count() <= MAX_HOSTNAME_LENGTH {
        return cleaned;
    }
    let mut out = String::with_capacity(cleaned.len());
    let mut trimmed_count = 0usize;
    let mut seen_non_ws = false;
    for ch in cleaned.chars() {
        if !seen_non_ws && ch.is_whitespace() {
            out.push(ch);
            continue;
        }
        seen_non_ws = true;
        if trimmed_count >= MAX_HOSTNAME_LENGTH {
            break;
        }
        out.push(ch);
        trimmed_count += 1;
    }
    out
}

/// Validates an RFC 1123 hostname (not an IP literal, matching Kotlin `NetUtils.isValidHostname`).
pub fn is_valid_hostname(input: &str) -> bool {
    app_is_valid_hostname(input.trim())
}

/// Validates either an IPv4 literal or an RFC 1123 hostname (matching Kotlin `NetUtils.isValidHost`).
pub fn is_valid_host(input: &str) -> bool {
    app_is_valid_host(input.trim())
}

/// Canonicalizes a validated host string: strips leading zeros from IPv4 literals while preserving
/// hostnames (matching Kotlin `NetUtils.normalizeHost`).
pub fn normalize_host(input: &str) -> String {
    app_normalize_host(input.trim())
}

/// Sanitizes a TCP port input field to ASCII digits, limited to 5 characters without rewriting
/// out-of-range numbers into a different valid port; callers validate via [`parse_valid_port`].
pub fn sanitize_port_input(raw: &str) -> String {
    raw.chars().filter(char::is_ascii_digit).take(5).collect()
}

/// Sanitizes a 6-digit Pairing v3 PIN input field to ASCII digits, limited to 6 characters.
pub fn sanitize_pin_input(raw: &str) -> String {
    raw.chars()
        .filter(char::is_ascii_digit)
        .take(PAIRING_PIN_LENGTH)
        .collect()
}

/// Parses a valid TCP port (`1..=65535`).
pub fn parse_valid_port(raw: &str) -> Option<u16> {
    let trimmed = raw.trim();
    if !is_valid_port(trimmed) {
        return None;
    }
    trimmed.parse::<u16>().ok()
}

/// Returns `true` when both the IPv4/hostname and TCP port are valid for manual device addition.
pub fn is_valid_add_device_input(host: &str, port: &str) -> bool {
    is_valid_host(host) && parse_valid_port(port).is_some()
}

/// Validates an IPv4 address string (matching Kotlin `NetUtils.isValidIp`).
pub fn is_valid_ipv4(input: &str) -> bool {
    input.trim().parse::<Ipv4Addr>().is_ok()
}

/// Validates a TCP port string (`1..=65535`, matching Kotlin `NetUtils.isValidPort`).
pub fn is_valid_port(input: &str) -> bool {
    input
        .trim()
        .parse::<u16>()
        .ok()
        .is_some_and(|port| port > 0)
}

/// Parses the JSON blacklist stored in `AppConfig::blacklist`.
pub fn parse_blacklist(raw: &str) -> Vec<SyncInfo> {
    if raw.trim().is_empty() {
        return Vec::new();
    }
    serde_json::from_str::<Vec<SyncInfo>>(raw).unwrap_or_default()
}

/// Filters mDNS-discovered devices into the visible "Nearby Devices" list, matching
/// Kotlin `GeneralNearbyDeviceManager.nearbySyncInfos`, while also excluding any non-extension
/// peer advertising the same hardware `device_id`.
pub fn filter_nearby_devices(
    discovered: &BTreeMap<String, SyncInfo>,
    paired_ids: &HashSet<String>,
    blacklisted_ids: &HashSet<String>,
    local_app_instance_id: &str,
    local_device_id: &str,
) -> Vec<NearbyDeviceViewModel> {
    let mut list: Vec<NearbyDeviceViewModel> = discovered
        .values()
        .filter(|info| {
            let id = &info.app_info.app_instance_id;
            !is_self_sync_info(local_app_instance_id, local_device_id, info)
                && !paired_ids.contains(id)
                && !blacklisted_ids.contains(id)
        })
        .map(sync_info_to_nearby_vm)
        .collect();
    list.sort_by(|a, b| a.app_instance_id.cmp(&b.app_instance_id));
    list
}

pub(super) fn sync_info_to_nearby_vm(info: &SyncInfo) -> NearbyDeviceViewModel {
    let platform = &info.endpoint_info.platform;
    NearbyDeviceViewModel {
        app_instance_id: info.app_info.app_instance_id.clone(),
        device_id: info.endpoint_info.device_id.clone(),
        device_name: info.endpoint_info.device_name.clone(),
        user_name: info.app_info.user_name.clone(),
        app_version: info.app_info.app_version.clone(),
        platform_kind: DevicePlatformKind::from_platform(platform),
        platform_display_name: platform.display_name().to_owned(),
        platform_version: platform.version.clone(),
        arch: platform.arch.clone(),
        host_addresses: info
            .endpoint_info
            .host_info_list
            .iter()
            .map(|h| h.host_address.clone())
            .collect(),
        port: u16::try_from(info.endpoint_info.port).unwrap_or(0),
    }
}

/// Returns `true` only when a paired peer is currently `Connected` and still using a legacy
/// transport version (`< MAX_TRANSPORT_VERSION`, i.e. Protocol v3 plaintext).
pub fn is_legacy_transport_state(
    connect_state: DeviceConnectState,
    min_transport_version: i32,
) -> bool {
    connect_state == DeviceConnectState::Connected && min_transport_version < MAX_TRANSPORT_VERSION
}

pub(super) fn runtime_info_to_paired_vm(
    info: &SyncRuntimeInfo,
    version_relation: VersionRelation,
    min_transport_version: Option<i32>,
) -> PairedDeviceViewModel {
    let platform = &info.platform;
    let display_name = info
        .note_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&info.device_name)
        .to_owned();
    let connect_state = DeviceConnectState::from_raw(info.connect_state);
    let is_legacy_transport = min_transport_version
        .is_some_and(|version| is_legacy_transport_state(connect_state, version));
    PairedDeviceViewModel {
        app_instance_id: info.app_instance_id.clone(),
        device_id: info.device_id.clone(),
        device_name: info.device_name.clone(),
        note_name: info.note_name.clone(),
        display_name,
        user_name: info.user_name.clone(),
        app_version: info.app_version.clone(),
        platform_kind: DevicePlatformKind::from_platform(platform),
        platform_display_name: platform.display_name().to_owned(),
        platform_version: platform.version.clone(),
        arch: platform.arch.clone(),
        connect_host_address: info.connect_host_address.clone(),
        port: u16::try_from(info.port).unwrap_or(0),
        connect_state,
        allow_send: info.allow_send,
        allow_receive: info.allow_receive,
        version_relation: version_relation.into(),
        is_legacy_transport,
    }
}

pub(super) fn map_start_result(result: PairingV3StartResult) -> PairingV3UiResult {
    match result {
        PairingV3StartResult::Started {
            session_id,
            token_generation,
            pin_expires_at,
            peer_key_fingerprint_display,
        } => PairingV3UiResult::SessionReady {
            session_id,
            token_generation,
            pin_expires_at,
            peer_key_fingerprint_display,
        },
        PairingV3StartResult::Refused(code) => PairingV3UiResult::Error {
            reason: map_error_code(code),
            recovery: start_recovery(code),
        },
        PairingV3StartResult::NetworkError(_) => PairingV3UiResult::Error {
            reason: PairingV3UiError::NetworkFailure,
            recovery: PairingV3Recovery::RetryStart,
        },
    }
}

pub(super) fn map_pin_result(result: PairingV3PinResult) -> PairingV3UiResult {
    match result {
        PairingV3PinResult::Paired { .. } => PairingV3UiResult::Paired,
        PairingV3PinResult::Refused(code) => PairingV3UiResult::Error {
            reason: map_error_code(code),
            recovery: pin_recovery(code),
        },
        PairingV3PinResult::NetworkError { commit_pending, .. } => PairingV3UiResult::Error {
            reason: PairingV3UiError::NetworkFailure,
            recovery: if commit_pending {
                PairingV3Recovery::RetryCommit
            } else {
                PairingV3Recovery::Restart
            },
        },
    }
}

pub(super) fn map_refresh_result(
    session_id: &str,
    result: PairingV3RefreshResult,
) -> PairingV3UiResult {
    match result {
        PairingV3RefreshResult::Refreshed {
            token_generation,
            pin_expires_at,
        } => PairingV3UiResult::SessionReady {
            session_id: session_id.to_owned(),
            token_generation,
            pin_expires_at,
            peer_key_fingerprint_display: String::new(),
        },
        PairingV3RefreshResult::Refused(code) => PairingV3UiResult::Error {
            reason: map_error_code(code),
            recovery: pin_recovery(code),
        },
        PairingV3RefreshResult::NetworkError(_) => PairingV3UiResult::Error {
            reason: PairingV3UiError::NetworkFailure,
            recovery: PairingV3Recovery::RefreshOffer,
        },
    }
}

fn map_error_code(code: PairingV3ErrorCode) -> PairingV3UiError {
    match code {
        PairingV3ErrorCode::PairingPinExpired => PairingV3UiError::PinExpired,
        PairingV3ErrorCode::PairingProofInvalid => PairingV3UiError::IncorrectPin,
        PairingV3ErrorCode::PairingRejected => PairingV3UiError::Rejected,
        PairingV3ErrorCode::PairingCancelled => PairingV3UiError::Cancelled,
        PairingV3ErrorCode::PairingSessionExpired
        | PairingV3ErrorCode::PairingSessionConsumed
        | PairingV3ErrorCode::PairingSessionNotFound => PairingV3UiError::SessionExpired,
        PairingV3ErrorCode::PairingRateLimited => PairingV3UiError::RateLimited,
        PairingV3ErrorCode::PairingCapacityExceeded => PairingV3UiError::CapacityExceeded,
        PairingV3ErrorCode::PairingDisabled => PairingV3UiError::NotAccepting,
        PairingV3ErrorCode::PairingVersionUnsupported
        | PairingV3ErrorCode::PairingCiphersuiteUnsupported => PairingV3UiError::Unsupported,
        PairingV3ErrorCode::PairingIdentityInvalid
        | PairingV3ErrorCode::PairingTranscriptMismatch => PairingV3UiError::IdentityInvalid,
        PairingV3ErrorCode::PairingInvalidState => PairingV3UiError::Failed,
    }
}

fn start_recovery(code: PairingV3ErrorCode) -> PairingV3Recovery {
    match code {
        PairingV3ErrorCode::PairingCapacityExceeded
        | PairingV3ErrorCode::PairingRateLimited
        | PairingV3ErrorCode::PairingDisabled => PairingV3Recovery::RetryStart,
        _ => PairingV3Recovery::None,
    }
}

fn pin_recovery(code: PairingV3ErrorCode) -> PairingV3Recovery {
    match code {
        PairingV3ErrorCode::PairingPinExpired
        | PairingV3ErrorCode::PairingProofInvalid
        | PairingV3ErrorCode::PairingRateLimited => PairingV3Recovery::RefreshOffer,
        _ => PairingV3Recovery::None,
    }
}

/// Fetches `/sync/syncInfo` for manual device add, with a connected/resolved-IPv4 fallback for
/// older peers (e.g. Kotlin `2.3.2.2845`) whose server only matches literal IPv4 `Host` headers
/// and thus returns an empty `host_info_list` for hostname requests even when discovery is enabled.
/// Discovery-off peers still return an empty list on the IPv4 query, preserving the `#5000` guard.
pub(super) async fn fetch_manual_add_sync_info<FFetch, FetchFut, FResolve, ResolveFut>(
    dialed_host: &str,
    dialed_port: u16,
    local_app_instance_id: &str,
    local_device_id: &str,
    fetch_sync_info: FFetch,
    resolve_ipv4s: FResolve,
) -> Option<SyncInfo>
where
    FFetch: Fn(HostAndPort) -> FetchFut,
    FetchFut: std::future::Future<Output = Option<(SyncInfo, Option<SocketAddr>)>>,
    FResolve: FnOnce(String) -> ResolveFut,
    ResolveFut: std::future::Future<Output = Vec<String>>,
{
    let (initial, remote_addr) =
        fetch_sync_info(HostAndPort::new(dialed_host, dialed_port)).await?;
    if is_self_sync_info(local_app_instance_id, local_device_id, &initial) {
        return Some(initial);
    }
    if !initial.endpoint_info.host_info_list.is_empty() || app_is_valid_ip(dialed_host) {
        return Some(initial);
    }

    // Prefer the exact IPv4 socket address that answered the initial hostname request so
    // multi-homed hostnames (e.g. unreachable LAN + reachable VPN) retry the reachable peer
    // instead of guessing the first DNS record.
    let connected_ip =
        remote_addr.and_then(|addr| normalize_routable_ipv4(Some(&addr.ip().to_string())));
    let candidates = if let Some(ip) = connected_ip {
        vec![ip]
    } else {
        resolve_ipv4s(dialed_host.to_owned()).await
    };

    for candidate_ip in candidates.into_iter().take(4) {
        let Some((fallback, _)) =
            fetch_sync_info(HostAndPort::new(candidate_ip, dialed_port)).await
        else {
            continue;
        };
        if fallback.app_info.app_instance_id == initial.app_info.app_instance_id {
            if !fallback.endpoint_info.host_info_list.is_empty() {
                return Some(fallback);
            }
            return Some(initial);
        }
    }
    Some(initial)
}

/// When the user dialed a hostname, prepends it as a `/32` connect candidate so initial connect
/// and reconnect try the stable name first (even when interface IPs change via DHCP). Only called
/// after verifying the peer advertised at least one address, preserving the `#4996`/`#5000`
/// discovery-off guard (Kotlin `#5386`).
pub(super) fn prepare_manual_add_sync_info(mut sync_info: SyncInfo, dialed_host: &str) -> SyncInfo {
    if app_is_valid_ip(dialed_host) {
        return sync_info;
    }
    let mut hosts = Vec::with_capacity(sync_info.endpoint_info.host_info_list.len() + 1);
    hosts.push(HostInfo {
        network_prefix_length: 32,
        host_address: dialed_host.to_owned(),
        last_seen: 0,
    });
    for existing in sync_info.endpoint_info.host_info_list {
        if !existing.host_address.eq_ignore_ascii_case(dialed_host) {
            hosts.push(existing);
        }
    }
    sync_info.endpoint_info.host_info_list = hosts;
    sync_info
}
