//! Pure grouping, Pairing v3 session filtering/timers, input validation, blacklist filtering,
//! view-model mapping, and pairing error/recovery helpers for Devices.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::Ipv4Addr;

use crosspaste_app::device::{is_self_runtime_info, is_self_sync_info};
use crosspaste_app::net::sync_api::{MAX_TRANSPORT_VERSION, VersionRelation};
use crosspaste_app::net::{
    MAX_HOSTNAME_LENGTH, is_valid_host as app_is_valid_host,
    is_valid_hostname as app_is_valid_hostname, normalize_host as app_normalize_host,
};
use crosspaste_app::pairing::protocol_service::{
    PairingV3PinResult, PairingV3RefreshResult, PairingV3StartResult,
};
use crosspaste_app::sync::SyncRuntimeInfo;
use crosspaste_core::dto::pairing_v3::PairingV3ErrorCode;
use crosspaste_core::dto::sync::SyncInfo;

use crate::model::ConnectedDeviceViewModel;

use super::models::{
    CloudAccountDevice, CloudDevicesState, CloudLinkState, DeviceChannelBadgeKind, DeviceCloudInfo,
    DeviceConnectState, DeviceLanInfo, DevicePlatformKind, DeviceStatusIcon,
    DeviceStatusPresentation, DeviceStatusTone, DeviceTransportChannel, DeviceUiModel,
    LocalDeviceViewModel, NearbyDeviceViewModel, PairingRole, PairingSessionState,
    PairingSessionViewModel, PairingV3Recovery, PairingV3UiError, PairingV3UiResult,
};

/// Sticky online / offline grouping state, 1:1 port of Kotlin `DeviceGroups`, extended for
/// transport-agnostic [`DeviceUiModel`] entries.
///
/// A LAN `CONNECTING` transition inherits the device's previous bucket so periodic re-probes
/// against an offline peer do not make it jump between online and offline lists. A device with
/// live cloud presence (`cloud_online == true`) is always grouped online.
#[derive(Debug, Default, Clone)]
pub struct StickyDeviceGroups {
    last_online: HashMap<String, bool>,
}

impl StickyDeviceGroups {
    pub fn partition(
        &mut self,
        devices: Vec<DeviceUiModel>,
    ) -> (Vec<DeviceUiModel>, Vec<DeviceUiModel>) {
        let mut next_last_online = HashMap::with_capacity(devices.len());
        let mut online = Vec::new();
        let mut offline = Vec::new();

        for device in devices {
            let is_online = if device.cloud_online {
                true
            } else if let Some(lan) = &device.lan {
                match lan.connect_state {
                    DeviceConnectState::Disconnected => false,
                    DeviceConnectState::Connecting => self
                        .last_online
                        .get(&device.app_instance_id)
                        .copied()
                        .unwrap_or(false),
                    _ => true,
                }
            } else {
                device.online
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

pub fn runtime_info_to_device_ui_model(
    info: &SyncRuntimeInfo,
    version_relation: VersionRelation,
    min_transport_version: Option<i32>,
) -> DeviceUiModel {
    let platform = &info.platform;
    let display_name = info
        .note_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&info.device_name)
        .to_owned();
    let connect_state = DeviceConnectState::from_raw(info.connect_state);
    let lan_online = connect_state == DeviceConnectState::Connected;
    let is_legacy_transport = min_transport_version
        .is_some_and(|version| is_legacy_transport_state(connect_state, version));
    DeviceUiModel {
        app_instance_id: info.app_instance_id.clone(),
        device_id: info.device_id.clone(),
        device_name: info.device_name.clone(),
        note_name: info.note_name.clone(),
        display_name,
        platform_kind: DevicePlatformKind::from_platform(platform),
        platform_display_name: platform.display_name().to_owned(),
        platform_version: platform.version.clone(),
        arch: platform.arch.clone(),
        channel: DeviceTransportChannel::Lan,
        online: lan_online,
        lan_online,
        cloud_online: false,
        allow_send: info.allow_send,
        allow_receive: info.allow_receive,
        lan: Some(DeviceLanInfo {
            user_name: info.user_name.clone(),
            app_version: info.app_version.clone(),
            connect_host_address: info.connect_host_address.clone(),
            port: u16::try_from(info.port).unwrap_or(0),
            connect_state,
            allow_send: info.allow_send,
            allow_receive: info.allow_receive,
            version_relation: version_relation.into(),
            is_legacy_transport,
        }),
        cloud: None,
    }
}

/// Merges paired LAN peers with same-account cloud devices by `app_instance_id`.
///
/// Rules:
/// - Devices present in both LAN and cloud produce a single [`DeviceTransportChannel::Dual`]
///   entry, preserving LAN ordering, user-edited LAN display names (`note_name`), and richer
///   LAN platform metadata (falling back to cloud platform only if LAN platform is `Unknown`).
/// - Self LAN entries and cloud entries marked `is_current` or matching `local_app_instance_id`
///   are excluded.
/// - Cloud presence only counts as `cloud_online` while `cloud_state.link_state` is
///   [`CloudLinkState::Connected`].
pub fn merge_device_ui_models(
    lan_devices: &[(SyncRuntimeInfo, VersionRelation, Option<i32>)],
    cloud_state: &CloudDevicesState,
    local_app_instance_id: &str,
    local_device_id: &str,
) -> Vec<DeviceUiModel> {
    let cloud_link_connected = cloud_state.link_state == CloudLinkState::Connected;
    let mut remaining_cloud_order: Vec<String> = Vec::with_capacity(cloud_state.devices.len());
    let mut remaining_cloud_by_id: HashMap<String, &CloudAccountDevice> =
        HashMap::with_capacity(cloud_state.devices.len());
    for cloud in &cloud_state.devices {
        if cloud.is_current || cloud.app_instance_id == local_app_instance_id {
            continue;
        }
        if !remaining_cloud_by_id.contains_key(&cloud.app_instance_id) {
            remaining_cloud_order.push(cloud.app_instance_id.clone());
        }
        remaining_cloud_by_id.insert(cloud.app_instance_id.clone(), cloud);
    }

    let mut merged = Vec::with_capacity(lan_devices.len() + remaining_cloud_by_id.len());
    let mut seen_lan_ids = HashSet::with_capacity(lan_devices.len());

    for (info, version_relation, min_transport_version) in lan_devices {
        if is_self_runtime_info(local_app_instance_id, local_device_id, info) {
            continue;
        }
        if !seen_lan_ids.insert(info.app_instance_id.clone()) {
            continue;
        }
        let mut model =
            runtime_info_to_device_ui_model(info, *version_relation, *min_transport_version);
        if let Some(cloud) = remaining_cloud_by_id.remove(&info.app_instance_id) {
            let cloud_online =
                cloud_link_connected && cloud_state.presence.contains(&info.app_instance_id);
            if model.platform_kind == DevicePlatformKind::Unknown
                && cloud.platform_kind != DevicePlatformKind::Unknown
            {
                model.platform_kind = cloud.platform_kind;
                model.platform_display_name = cloud.platform_display_name.clone();
                if model.platform_version.is_empty() {
                    model.platform_version = cloud.platform_version.clone();
                }
                if model.arch.is_empty() {
                    model.arch = cloud.arch.clone();
                }
            }
            model.channel = DeviceTransportChannel::Dual;
            model.cloud_online = cloud_online;
            model.online = model.lan_online || cloud_online;
            model.cloud = Some(DeviceCloudInfo {
                cloud_device_id: cloud.device_id.clone(),
                last_seen_at: cloud.last_seen_at,
                is_owner: cloud.is_owner,
                allow_receive: cloud.allow_receive,
            });
        }
        merged.push(model);
    }

    for id in remaining_cloud_order {
        let Some(cloud) = remaining_cloud_by_id.remove(&id) else {
            continue;
        };
        let cloud_online =
            cloud_link_connected && cloud_state.presence.contains(&cloud.app_instance_id);
        merged.push(DeviceUiModel {
            app_instance_id: cloud.app_instance_id.clone(),
            device_id: cloud.device_id.clone(),
            device_name: cloud.device_name.clone(),
            note_name: None,
            display_name: cloud.device_name.clone(),
            platform_kind: cloud.platform_kind,
            platform_display_name: cloud.platform_display_name.clone(),
            platform_version: cloud.platform_version.clone(),
            arch: cloud.arch.clone(),
            channel: DeviceTransportChannel::Cloud,
            online: cloud_online,
            lan_online: false,
            cloud_online,
            allow_send: true,
            allow_receive: cloud.allow_receive,
            lan: None,
            cloud: Some(DeviceCloudInfo {
                cloud_device_id: cloud.device_id.clone(),
                last_seen_at: cloud.last_seen_at,
                is_owner: cloud.is_owner,
                allow_receive: cloud.allow_receive,
            }),
        });
    }

    merged
}

/// Resolves the transport channel badge shown for a paired/account device across all shells.
pub fn resolve_device_channel_badge(
    channel: DeviceTransportChannel,
    cloud_online: bool,
) -> DeviceChannelBadgeKind {
    match channel {
        DeviceTransportChannel::Lan => DeviceChannelBadgeKind::LanDirect,
        DeviceTransportChannel::Dual => DeviceChannelBadgeKind::DualChannel,
        DeviceTransportChannel::Cloud => {
            if cloud_online {
                DeviceChannelBadgeKind::CloudOnline
            } else {
                DeviceChannelBadgeKind::CloudOffline
            }
        }
    }
}

/// Returns the Fluent localization key for a [`DeviceChannelBadgeKind`].
pub fn device_channel_badge_i18n_key(badge: DeviceChannelBadgeKind) -> &'static str {
    match badge {
        DeviceChannelBadgeKind::LanDirect => "device_channel_lan_direct",
        DeviceChannelBadgeKind::CloudOnline => "device_channel_cloud_online",
        DeviceChannelBadgeKind::CloudOffline => "device_channel_cloud",
        DeviceChannelBadgeKind::DualChannel => "device_channel_dual",
    }
}

/// Resolves the preferred active transport channel label for the Device Detail info table,
/// always prioritizing LAN over Cloud (never displaying a "Dual Channel" label).
pub fn resolve_device_preferred_channel_detail_i18n_key(device: &DeviceUiModel) -> &'static str {
    if device.lan_online {
        "device_channel_lan_direct"
    } else if device.cloud_online {
        "device_channel_cloud"
    } else if device.lan.is_some() {
        "device_channel_lan_direct"
    } else {
        "device_channel_cloud"
    }
}

/// Resolves the single unified status pill presentation for a peer device row.
///
/// - Online states encode sync direction/pause via icon + tone and display the currently active
///   priority transport (`LAN` over `Cloud`, never `Dual Channel`).
/// - Non-online / error states preserve explicit status text (`Offline`, `Connecting`, `Pending`,
///   `Pairing error`, `Incompatible`) while distinguishing pure-cloud offline rows via `Cloud`.
pub fn resolve_peer_status_presentation(
    device: &DeviceUiModel,
    connecting: bool,
    local_cloud_allow_send: bool,
    local_cloud_allow_receive: bool,
) -> DeviceStatusPresentation {
    if connecting {
        return DeviceStatusPresentation {
            platform_icon_tone: DeviceStatusTone::Primary,
            tag_tone: DeviceStatusTone::Primary,
            solid_fill: true,
            icon: DeviceStatusIcon::Autorenew,
            label_key: "sync_status_connecting".to_owned(),
            tooltip_status_key: "sync_status_connecting".to_owned(),
            tooltip_channel_key: Some("device_channel_lan".to_owned()),
        };
    }

    if device.online {
        let via_lan = device.lan_online;
        let channel_key = if via_lan {
            "device_channel_lan"
        } else {
            "device_channel_cloud"
        };
        let (effective_send, effective_receive) = if via_lan {
            (device.allow_send, device.allow_receive)
        } else {
            (
                local_cloud_allow_send && device.allow_send,
                local_cloud_allow_receive && device.allow_receive,
            )
        };
        let (tone, icon, status_key) = match (effective_send, effective_receive) {
            (true, true) => (
                DeviceStatusTone::Success,
                DeviceStatusIcon::SyncAlt,
                "sync_status_synced",
            ),
            (true, false) => (
                DeviceStatusTone::Info,
                DeviceStatusIcon::ArrowForward,
                "sync_status_outgoing_only",
            ),
            (false, true) => (
                DeviceStatusTone::Info,
                DeviceStatusIcon::ArrowBack,
                "sync_status_incoming_only",
            ),
            (false, false) => (
                DeviceStatusTone::Neutral,
                DeviceStatusIcon::Pause,
                "sync_status_paused",
            ),
        };
        return DeviceStatusPresentation {
            platform_icon_tone: tone,
            tag_tone: tone,
            solid_fill: false,
            icon,
            label_key: channel_key.to_owned(),
            tooltip_status_key: status_key.to_owned(),
            tooltip_channel_key: Some(channel_key.to_owned()),
        };
    }

    match device.lan_connect_state() {
        Some(DeviceConnectState::Unmatched) => DeviceStatusPresentation {
            platform_icon_tone: DeviceStatusTone::Warning,
            tag_tone: DeviceStatusTone::Warning,
            solid_fill: false,
            icon: DeviceStatusIcon::Warning,
            label_key: "sync_status_unmatched".to_owned(),
            tooltip_status_key: "sync_status_unmatched".to_owned(),
            tooltip_channel_key: Some("device_channel_lan".to_owned()),
        },
        Some(DeviceConnectState::Unverified) => DeviceStatusPresentation {
            platform_icon_tone: DeviceStatusTone::Info,
            tag_tone: DeviceStatusTone::Warning,
            solid_fill: false,
            icon: DeviceStatusIcon::Shield,
            label_key: "sync_status_unverified".to_owned(),
            tooltip_status_key: "sync_status_unverified".to_owned(),
            tooltip_channel_key: Some("device_channel_lan".to_owned()),
        },
        Some(DeviceConnectState::Incompatible) => DeviceStatusPresentation {
            platform_icon_tone: DeviceStatusTone::Error,
            tag_tone: DeviceStatusTone::Error,
            solid_fill: true,
            icon: DeviceStatusIcon::Close,
            label_key: "sync_status_incompatible".to_owned(),
            tooltip_status_key: "sync_status_incompatible".to_owned(),
            tooltip_channel_key: Some("device_channel_lan".to_owned()),
        },
        Some(DeviceConnectState::Connecting) => DeviceStatusPresentation {
            platform_icon_tone: DeviceStatusTone::Primary,
            tag_tone: DeviceStatusTone::Primary,
            solid_fill: true,
            icon: DeviceStatusIcon::Autorenew,
            label_key: "sync_status_connecting".to_owned(),
            tooltip_status_key: "sync_status_connecting".to_owned(),
            tooltip_channel_key: Some("device_channel_lan".to_owned()),
        },
        Some(DeviceConnectState::Connected | DeviceConnectState::Disconnected) | None => {
            let pure_cloud = device.lan.is_none();
            DeviceStatusPresentation {
                platform_icon_tone: DeviceStatusTone::Error,
                tag_tone: DeviceStatusTone::Error,
                solid_fill: false,
                icon: if pure_cloud {
                    DeviceStatusIcon::Cloud
                } else {
                    DeviceStatusIcon::LinkOff
                },
                label_key: "sync_status_disconnected".to_owned(),
                tooltip_status_key: "sync_status_disconnected".to_owned(),
                tooltip_channel_key: Some(
                    if pure_cloud {
                        "device_channel_cloud"
                    } else {
                        "device_channel_lan"
                    }
                    .to_owned(),
                ),
            }
        }
    }
}

/// Resolves the unified Cloud status pill shown on the trailing edge of the local device row
/// when the signed-in account has an active CrossPaste Cloud entitlement.
pub fn resolve_local_cloud_status_presentation(
    local: &LocalDeviceViewModel,
) -> Option<DeviceStatusPresentation> {
    if !local.cloud_entitled {
        return None;
    }

    if !local.cloud_allow_send && !local.cloud_allow_receive {
        return Some(DeviceStatusPresentation {
            platform_icon_tone: DeviceStatusTone::Primary,
            tag_tone: DeviceStatusTone::Neutral,
            solid_fill: false,
            icon: DeviceStatusIcon::Pause,
            label_key: "device_channel_cloud".to_owned(),
            tooltip_status_key: "sync_status_paused".to_owned(),
            tooltip_channel_key: Some("device_channel_cloud".to_owned()),
        });
    }

    Some(match local.cloud_link_state {
        CloudLinkState::Connected => {
            let (tone, icon, status_key) = match (local.cloud_allow_send, local.cloud_allow_receive)
            {
                (true, true) => (
                    DeviceStatusTone::Success,
                    DeviceStatusIcon::SyncAlt,
                    "sync_status_synced",
                ),
                (true, false) => (
                    DeviceStatusTone::Info,
                    DeviceStatusIcon::ArrowForward,
                    "sync_status_outgoing_only",
                ),
                (false, true) => (
                    DeviceStatusTone::Info,
                    DeviceStatusIcon::ArrowBack,
                    "sync_status_incoming_only",
                ),
                (false, false) => (
                    DeviceStatusTone::Neutral,
                    DeviceStatusIcon::Pause,
                    "sync_status_paused",
                ),
            };
            DeviceStatusPresentation {
                platform_icon_tone: DeviceStatusTone::Primary,
                tag_tone: tone,
                solid_fill: false,
                icon,
                label_key: "device_channel_cloud".to_owned(),
                tooltip_status_key: status_key.to_owned(),
                tooltip_channel_key: Some("device_channel_cloud".to_owned()),
            }
        }
        CloudLinkState::Connecting => DeviceStatusPresentation {
            platform_icon_tone: DeviceStatusTone::Primary,
            tag_tone: DeviceStatusTone::Primary,
            solid_fill: true,
            icon: DeviceStatusIcon::Autorenew,
            label_key: "sync_status_connecting".to_owned(),
            tooltip_status_key: "sync_status_connecting".to_owned(),
            tooltip_channel_key: Some("device_channel_cloud".to_owned()),
        },
        CloudLinkState::Disconnected => DeviceStatusPresentation {
            platform_icon_tone: DeviceStatusTone::Primary,
            tag_tone: DeviceStatusTone::Error,
            solid_fill: false,
            icon: DeviceStatusIcon::Cloud,
            label_key: "sync_status_disconnected".to_owned(),
            tooltip_status_key: "sync_status_disconnected".to_owned(),
            tooltip_channel_key: Some("device_channel_cloud".to_owned()),
        },
    })
}
/// Resolves a human-readable origin device display name for `app_instance_id` across the local
/// device and unified [`DeviceUiModel`] peers (LAN, Cloud, or Dual) without querying
/// LAN-only `SyncRuntimeInfo` directly.
pub fn resolve_origin_device_display_name(
    app_instance_id: &str,
    local_device: &LocalDeviceViewModel,
    devices: &[DeviceUiModel],
) -> Option<String> {
    if app_instance_id == local_device.app_instance_id {
        return Some(local_device.device_name.clone());
    }
    devices
        .iter()
        .find(|device| device.app_instance_id == app_instance_id)
        .map(|device| device.display_name.clone())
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

/// Filters merged peer devices down to currently reachable manual "Sync to" targets.
///
/// Always keeps LAN-online devices (including dual-channel peers reachable over LAN) and only
/// includes peers reachable solely over CrossPaste Cloud when local cloud sending is enabled.
pub fn filter_connected_sync_targets(
    devices: Vec<DeviceUiModel>,
    cloud_allow_send: bool,
) -> Vec<ConnectedDeviceViewModel> {
    devices
        .into_iter()
        .filter(|device| device.lan_online || (device.cloud_online && cloud_allow_send))
        .map(|device| ConnectedDeviceViewModel {
            app_instance_id: device.app_instance_id,
            display_name: device.display_name,
        })
        .collect()
}

fn pin_recovery(code: PairingV3ErrorCode) -> PairingV3Recovery {
    match code {
        PairingV3ErrorCode::PairingPinExpired
        | PairingV3ErrorCode::PairingProofInvalid
        | PairingV3ErrorCode::PairingRateLimited => PairingV3Recovery::RefreshOffer,
        _ => PairingV3Recovery::None,
    }
}
