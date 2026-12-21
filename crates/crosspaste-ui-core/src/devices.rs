//! Devices page state, sticky online/offline grouping, nearby discovery filtering,
//! manual device addition, and Pairing v3 UI controller.
//!
//! 1:1 port of Kotlin:
//! - `com.crosspaste.ui.devices.DeviceGroups`
//! - `com.crosspaste.sync.GeneralNearbyDeviceManager` (blacklist + filtering)
//! - `com.crosspaste.ui.devices.PairingV3UiController` (`DefaultPairingV3UiController`)
//! - Device action & notification flows from `DeviceActionButton`, `NearbyDeviceActions`,
//!   and `AddDeviceDialog`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use crosspaste_app::config::{ConfigManager, ConfigValue};
use crosspaste_app::device::{
    device_id, device_name, is_same_app_instance_id, is_self_runtime_info, is_self_sync_info,
};
use crosspaste_app::net::client_api::sync::SyncClientApi;
use crosspaste_app::net::mdns::MdnsDiscovery;
use crosspaste_app::net::sync_api::{MAX_TRANSPORT_VERSION, VersionRelation};
use crosspaste_app::net::{
    HostAndPort, MAX_HOSTNAME_LENGTH, is_valid_host as app_is_valid_host,
    is_valid_hostname as app_is_valid_hostname, is_valid_ip as app_is_valid_ip,
    normalize_host as app_normalize_host, normalize_routable_ipv4, resolve_hostname_to_ipv4s,
};
use crosspaste_app::pairing::acceptance_window::{
    DEFAULT_WINDOW_DURATION_MILLIS, WindowOpenSource,
};
use crosspaste_app::pairing::protocol_service::{
    PairingProtocolV3Service, PairingV3PinResult, PairingV3RefreshResult, PairingV3StartResult,
};
use crosspaste_app::pairing::qr_token_service::QrTokenService;
use crosspaste_app::pairing::session::PairingSessionUiState;
use crosspaste_app::pairing::session_state::PairingSessionState as AppPairingSessionState;
use crosspaste_app::platform_utils::platform;
use crosspaste_app::secure::SecureStore;
use crosspaste_app::sync::sync_manager::{SyncManager, UpsertUnpairedOutcome};
use crosspaste_app::sync::{SyncRuntimeInfo, sync_state};
use crosspaste_core::app_info::AppInfo;
use crosspaste_core::dto::pairing_v3::PairingV3ErrorCode;
use crosspaste_core::dto::sync::{HostInfo, SyncInfo};
use crosspaste_core::exception::StandardErrorCode;
use crosspaste_core::platform::Platform;
use crosspaste_crypto::pairing::PakeRole as CryptoPakeRole;
use tokio::runtime::Handle;
use tokio::sync::watch;

use crate::error::UiError;
use crate::i18n::LocalizationService;
use crate::network_profile::NetworkProfileService;
use crate::notifications::{
    DEFAULT_NOTIFICATION_DURATION_MS, NotificationMessageType, NotificationService,
};
use crate::subscription::{dispatch_listener_blocking, wait_cancelled};

/// Minimum visible execution time for a manual per-device refresh
/// (matches Kotlin `DeviceActionButton.kt` `ensureMinExecutionTimeForCallback(2000L)`).
const MIN_MANUAL_REFRESH_DURATION: Duration = Duration::from_millis(2_000);

/// Duration for the "device blocked" info toast (matches Kotlin `NearbyDeviceActions.kt`).
const DEVICE_BLOCKED_NOTIFICATION_DURATION_MS: u64 = 5_000;

/// Device platform kind for choosing platform icons in native shells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DevicePlatformKind {
    Windows,
    Macos,
    Linux,
    Iphone,
    IphoneDuo,
    Ipad,
    Android,
    Harmony,
    ChromeExtension,
    Unknown,
}

impl DevicePlatformKind {
    pub fn from_platform(platform: &Platform) -> Self {
        if platform.is_windows() {
            Self::Windows
        } else if platform.is_macos() {
            Self::Macos
        } else if platform.is_linux() {
            Self::Linux
        } else if platform.is_iphone_duo() {
            Self::IphoneDuo
        } else if platform.is_iphone() {
            Self::Iphone
        } else if platform.is_ipad() {
            Self::Ipad
        } else if platform.is_android() {
            Self::Android
        } else if platform.is_harmony() {
            Self::Harmony
        } else if platform.is_extension() {
            Self::ChromeExtension
        } else {
            Self::Unknown
        }
    }
}

/// Sync connection state mapped from `crosspaste_app::sync::sync_state`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceConnectState {
    Connecting,
    Connected,
    Disconnected,
    Unmatched,
    Unverified,
    Incompatible,
}

impl DeviceConnectState {
    pub fn from_raw(raw: i32) -> Self {
        match raw {
            sync_state::CONNECTED => Self::Connected,
            sync_state::DISCONNECTED => Self::Disconnected,
            sync_state::UNMATCHED => Self::Unmatched,
            sync_state::UNVERIFIED => Self::Unverified,
            sync_state::INCOMPATIBLE => Self::Incompatible,
            _ => Self::Connecting,
        }
    }
}

/// Protocol version compatibility relation with a peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceVersionRelation {
    EqualTo,
    LowerThan,
    HigherThan,
}

impl From<VersionRelation> for DeviceVersionRelation {
    fn from(value: VersionRelation) -> Self {
        match value {
            VersionRelation::EqualTo => Self::EqualTo,
            VersionRelation::LowerThan => Self::LowerThan,
            VersionRelation::HigherThan => Self::HigherThan,
        }
    }
}

/// Role in a Pairing v3 session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairingRole {
    Initiator,
    Acceptor,
}

impl From<CryptoPakeRole> for PairingRole {
    fn from(role: CryptoPakeRole) -> Self {
        match role {
            CryptoPakeRole::Initiator => Self::Initiator,
            CryptoPakeRole::Acceptor => Self::Acceptor,
        }
    }
}

/// Lifecycle state of a Pairing v3 session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairingSessionState {
    IntentReceived,
    PinAvailable,
    PakeNegotiating,
    PeerConfirmed,
    Committing,
    Trusted,
    Rejected,
    Cancelled,
    Expired,
    Failed,
}

impl PairingSessionState {
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Trusted | Self::Rejected | Self::Cancelled | Self::Expired | Self::Failed
        )
    }
}

impl From<AppPairingSessionState> for PairingSessionState {
    fn from(state: AppPairingSessionState) -> Self {
        match state {
            AppPairingSessionState::IntentReceived => Self::IntentReceived,
            AppPairingSessionState::PinAvailable => Self::PinAvailable,
            AppPairingSessionState::PakeNegotiating => Self::PakeNegotiating,
            AppPairingSessionState::PeerConfirmed => Self::PeerConfirmed,
            AppPairingSessionState::Committing => Self::Committing,
            AppPairingSessionState::Trusted => Self::Trusted,
            AppPairingSessionState::Rejected => Self::Rejected,
            AppPairingSessionState::Cancelled => Self::Cancelled,
            AppPairingSessionState::Expired => Self::Expired,
            AppPairingSessionState::Failed => Self::Failed,
        }
    }
}

/// Local device metadata displayed in the "My Devices" leading row and `CurrentDeviceDialog`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalDeviceViewModel {
    pub app_instance_id: String,
    pub device_name: String,
    pub user_name: String,
    pub app_version: String,
    pub device_id: String,
    pub platform_kind: DevicePlatformKind,
    pub platform_display_name: String,
    pub platform_version: String,
    pub arch: String,
    pub port: u16,
}

/// A known/paired device row in "My Devices".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairedDeviceViewModel {
    pub app_instance_id: String,
    pub device_id: String,
    pub device_name: String,
    pub note_name: Option<String>,
    pub display_name: String,
    pub user_name: String,
    pub app_version: String,
    pub platform_kind: DevicePlatformKind,
    pub platform_display_name: String,
    pub platform_version: String,
    pub arch: String,
    pub connect_host_address: Option<String>,
    pub port: u16,
    pub connect_state: DeviceConnectState,
    pub allow_send: bool,
    pub allow_receive: bool,
    pub version_relation: DeviceVersionRelation,
    /// True when the device is actively connected over the legacy Protocol v3 plaintext transport
    /// (`connect_state == Connected && min_transport_version < MAX_TRANSPORT_VERSION`).
    pub is_legacy_transport: bool,
}

/// A discovered, unpaired nearby device shown under "Nearby Devices".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NearbyDeviceViewModel {
    pub app_instance_id: String,
    pub device_id: String,
    pub device_name: String,
    pub user_name: String,
    pub app_version: String,
    pub platform_kind: DevicePlatformKind,
    pub platform_display_name: String,
    pub platform_version: String,
    pub arch: String,
    pub host_addresses: Vec<String>,
    pub port: u16,
}

/// Observable Pairing v3 session state for native UI shells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingSessionViewModel {
    pub session_id: String,
    pub role: PairingRole,
    pub peer_display_name: String,
    pub peer_app_instance_id: String,
    pub peer_key_fingerprint_display: String,
    pub pin: Option<String>,
    pub pin_expires_at: i64,
    pub token_generation: i64,
    pub state: PairingSessionState,
    pub created_at: i64,
}

impl From<&PairingSessionUiState> for PairingSessionViewModel {
    fn from(s: &PairingSessionUiState) -> Self {
        Self {
            session_id: s.session_id.clone(),
            role: s.role.into(),
            peer_display_name: s.peer_display_name.clone(),
            peer_app_instance_id: s.peer_app_instance_id.clone(),
            peer_key_fingerprint_display: s.peer_key_fingerprint_display.clone(),
            pin: s.pin.clone(),
            pin_expires_at: s.pin_expires_at,
            token_generation: s.token_generation,
            state: s.state.into(),
            created_at: s.created_at,
        }
    }
}

/// Self-contained, revisioned snapshot of the Devices page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DevicesSnapshot {
    pub revision: u64,
    pub local_device: LocalDeviceViewModel,
    pub online_devices: Vec<PairedDeviceViewModel>,
    pub offline_devices: Vec<PairedDeviceViewModel>,
    pub nearby_devices: Vec<NearbyDeviceViewModel>,
    pub blocked_devices: Vec<NearbyDeviceViewModel>,
    pub searching_nearby: bool,
    pub unverified_device: Option<PairedDeviceViewModel>,
    pub pairing_sessions: Vec<PairingSessionViewModel>,
    /// Epoch millis until which the local Pairing v3 acceptance window is open (`0` when closed).
    pub acceptance_open_until: i64,
    /// True once the acceptance window locked itself after spending its proof-failure budget.
    pub acceptance_locked: bool,
    /// Monotonic counter incremented on every accepted remote `/sync/showPairingCode` request.
    pub show_pairing_code_seq: u64,
    /// Base64-encoded Kotlin `QRCodeGenerator` payload while the Pairing Code page is active.
    pub qr_code_payload: Option<String>,
    /// Epoch millis when the current QR payload expires (`0` when inactive).
    pub qr_code_expires_at: i64,
}

/// Outcome of [`DevicesService::add_device_manually`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddDeviceOutcome {
    Added,
    NotDiscoverable,
    Unreachable,
}

/// Mapped Pairing v3 UI error reason (Kotlin `PairingV3UiError`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairingV3UiError {
    PinExpired,
    IncorrectPin,
    NetworkFailure,
    NotAccepting,
    Rejected,
    Cancelled,
    SessionExpired,
    RateLimited,
    CapacityExceeded,
    Unsupported,
    IdentityInvalid,
    Failed,
}

/// Recovery action for a failed Pairing v3 step (Kotlin `PairingV3Recovery`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairingV3Recovery {
    None,
    RetryStart,
    RefreshOffer,
    RetryCommit,
    Restart,
}

/// Result of a Pairing v3 UI controller command (Kotlin `PairingV3UiResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairingV3UiResult {
    SessionReady {
        session_id: String,
        token_generation: i64,
        pin_expires_at: i64,
        peer_key_fingerprint_display: String,
    },
    Paired,
    Error {
        reason: PairingV3UiError,
        recovery: PairingV3Recovery,
    },
}

/// Callback implemented by native UI shells to receive live [`DevicesSnapshot`] updates.
pub trait DevicesListener: Send + Sync + 'static {
    fn on_devices_changed(&self, snapshot: DevicesSnapshot);
}

/// Active devices subscription. Dropping or calling [`Self::cancel`] stops delivery.
pub struct DevicesSubscriptionHandle {
    cancelled: Arc<AtomicBool>,
    cancel_tx: Option<watch::Sender<bool>>,
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl DevicesSubscriptionHandle {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        if let Some(tx) = &self.cancel_tx {
            let _ = tx.send_replace(true);
        }
        if let Some(task) = self
            .task
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            task.abort();
        }
    }
}

impl Drop for DevicesSubscriptionHandle {
    fn drop(&mut self) {
        self.cancel();
    }
}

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

fn sync_info_to_nearby_vm(info: &SyncInfo) -> NearbyDeviceViewModel {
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

fn runtime_info_to_paired_vm(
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

/// Presentation service backing the Devices screen, detail screens, and Pairing v3 dialog.
pub struct DevicesService {
    app_info: AppInfo,
    app_version: String,
    server_port: watch::Receiver<u16>,
    show_pairing_code_rx: watch::Receiver<u64>,
    sync_manager: Arc<SyncManager>,
    secure_store: Arc<SecureStore>,
    discovery: Option<Arc<MdnsDiscovery>>,
    config_manager: Arc<ConfigManager>,
    sync_client_api: Arc<SyncClientApi>,
    pairing_service: Arc<PairingProtocolV3Service>,
    qr_token_service: Arc<QrTokenService>,
    localization: Arc<LocalizationService>,
    notifications: Arc<NotificationService>,
    network_profile: Arc<NetworkProfileService>,
    runtime: Handle,
    revision: AtomicU64,
    snapshot_tx: watch::Sender<DevicesSnapshot>,
    host_cancel_tx: watch::Sender<bool>,
    lifecycle_gate: RwLock<bool>,
    sticky_groups: Mutex<StickyDeviceGroups>,
    blacklist_lock: Mutex<()>,
    watcher_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl DevicesService {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        app_info: AppInfo,
        app_version: impl Into<String>,
        server_port: watch::Receiver<u16>,
        show_pairing_code_rx: watch::Receiver<u64>,
        sync_manager: Arc<SyncManager>,
        secure_store: Arc<SecureStore>,
        discovery: Option<Arc<MdnsDiscovery>>,
        config_manager: Arc<ConfigManager>,
        sync_client_api: Arc<SyncClientApi>,
        pairing_service: Arc<PairingProtocolV3Service>,
        qr_token_service: Arc<QrTokenService>,
        localization: Arc<LocalizationService>,
        notifications: Arc<NotificationService>,
        network_profile: Arc<NetworkProfileService>,
        runtime: Handle,
    ) -> Arc<Self> {
        let app_version = app_version.into();
        let initial_local =
            Self::build_local_device(&app_info, &app_version, *server_port.borrow());
        let initial_window = *pairing_service.acceptance_window().subscribe().borrow();
        let initial_show_seq = *show_pairing_code_rx.borrow();
        let initial_qr = qr_token_service.current_state();
        let initial_snapshot = DevicesSnapshot {
            revision: 0,
            local_device: initial_local,
            online_devices: Vec::new(),
            offline_devices: Vec::new(),
            nearby_devices: Vec::new(),
            blocked_devices: Vec::new(),
            searching_nearby: discovery.as_ref().is_some_and(|d| d.is_searching()),
            unverified_device: None,
            pairing_sessions: Vec::new(),
            acceptance_open_until: initial_window.open_until,
            acceptance_locked: initial_window.locked,
            show_pairing_code_seq: initial_show_seq,
            qr_code_payload: initial_qr.payload,
            qr_code_expires_at: initial_qr.expires_at,
        };
        let (snapshot_tx, _) = watch::channel(initial_snapshot);
        let (host_cancel_tx, _) = watch::channel(false);
        let service = Arc::new(Self {
            app_info,
            app_version,
            server_port,
            show_pairing_code_rx,
            sync_manager,
            secure_store,
            discovery,
            config_manager,
            sync_client_api,
            pairing_service,
            qr_token_service,
            localization,
            notifications,
            network_profile,
            runtime,
            revision: AtomicU64::new(0),
            snapshot_tx,
            host_cancel_tx,
            lifecycle_gate: RwLock::new(true),
            sticky_groups: Mutex::new(StickyDeviceGroups::default()),
            blacklist_lock: Mutex::new(()),
            watcher_task: Mutex::new(None),
        });
        // Subscribe to upstream channels before the initial recompute so no transition
        // between reading and watching is missed, and `send_replace` retains the snapshot
        // even before the first UI listener attaches.
        service.start_watcher();
        service.recompute_and_publish();
        service
    }

    fn build_local_device(
        app_info: &AppInfo,
        app_version: &str,
        port: u16,
    ) -> LocalDeviceViewModel {
        let plat = platform();
        LocalDeviceViewModel {
            app_instance_id: app_info.app_instance_id.clone(),
            device_name: device_name(),
            user_name: app_info.user_name.clone(),
            app_version: app_version.to_owned(),
            device_id: device_id(),
            platform_kind: DevicePlatformKind::from_platform(plat),
            platform_display_name: plat.display_name().to_owned(),
            platform_version: plat.version.clone(),
            arch: plat.arch.clone(),
            port,
        }
    }

    fn start_watcher(self: &Arc<Self>) {
        let service = Arc::downgrade(self);
        let mut runtime_infos_rx = self.sync_manager.subscribe_real_time_sync_runtime_infos();
        let mut ignore_verify_rx = self.sync_manager.subscribe_ignore_verify();
        let mut transport_rev_rx = self.secure_store.subscribe_transport_revision();
        let mut config_rx = self.config_manager.subscribe();
        let mut port_rx = self.server_port.clone();
        let mut show_pairing_code_rx = self.show_pairing_code_rx.clone();
        let mut sessions_rx = self.pairing_service.session_store().subscribe_ui_sessions();
        let mut acceptance_rx = self.pairing_service.acceptance_window().subscribe();
        let mut qr_rx = self.qr_token_service.subscribe();
        let mut nearby_rx = self.discovery.as_ref().map(|d| d.nearby_devices());
        let mut searching_rx = self.discovery.as_ref().map(|d| d.subscribe_searching());

        let task = self.runtime.spawn(async move {
            loop {
                tokio::select! {
                    res = runtime_infos_rx.changed() => {
                        if res.is_err() { break; }
                    }
                    res = ignore_verify_rx.changed() => {
                        if res.is_err() { break; }
                    }
                    res = transport_rev_rx.changed() => {
                        if res.is_err() { break; }
                    }
                    res = config_rx.changed() => {
                        if res.is_err() { break; }
                    }
                    res = port_rx.changed() => {
                        if res.is_err() { break; }
                    }
                    res = show_pairing_code_rx.changed() => {
                        if res.is_err() { break; }
                    }
                    res = sessions_rx.changed() => {
                        if res.is_err() { break; }
                    }
                    res = acceptance_rx.changed() => {
                        if res.is_err() { break; }
                    }
                    res = qr_rx.changed() => {
                        if res.is_err() { break; }
                    }
                    res = async {
                        if let Some(rx) = nearby_rx.as_mut() {
                            rx.changed().await
                        } else {
                            std::future::pending().await
                        }
                    } => {
                        if res.is_err() { nearby_rx = None; }
                    }
                    res = async {
                        if let Some(rx) = searching_rx.as_mut() {
                            rx.changed().await
                        } else {
                            std::future::pending().await
                        }
                    } => {
                        if res.is_err() { searching_rx = None; }
                    }
                }
                let Some(service) = service.upgrade() else {
                    break;
                };
                service.recompute_and_publish();
            }
        });
        *self
            .watcher_task
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(task);
    }

    pub fn stop(&self) {
        // Signal cancellation first so any in-flight `block_on` call holding `lifecycle_gate.read()`
        // exits promptly instead of stalling shutdown, and all active subscribers terminate.
        let _ = self.host_cancel_tx.send_replace(true);
        *self
            .lifecycle_gate
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = false;
        self.qr_token_service.stop();
        if let Some(task) = self
            .watcher_task
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            task.abort();
        }
    }

    fn recompute_and_publish(&self) {
        let port = *self.server_port.borrow();
        let local_device = Self::build_local_device(&self.app_info, &self.app_version, port);

        let local_device_id = self.sync_manager.local_device_id();
        let runtime_infos = self.sync_manager.current_real_time_sync_runtime_infos();
        let ignore_verify = self.sync_manager.current_ignore_verify();
        let handlers = self.sync_manager.get_sync_handlers();

        let paired_vms: Vec<PairedDeviceViewModel> = runtime_infos
            .iter()
            .filter(|info| {
                !is_self_runtime_info(&self.app_info.app_instance_id, &local_device_id, info)
            })
            .map(|info| {
                let version_relation = handlers
                    .get(&info.app_instance_id)
                    .map(|h| h.current_version_relation())
                    .unwrap_or(VersionRelation::EqualTo);
                let min_transport_version = self
                    .secure_store
                    .peer_min_transport_version(&info.app_instance_id)
                    .ok();
                runtime_info_to_paired_vm(info, version_relation, min_transport_version)
            })
            .collect();

        let unverified_device = paired_vms
            .iter()
            .find(|device| {
                device.connect_state == DeviceConnectState::Unverified
                    && !ignore_verify.contains(&device.app_instance_id)
            })
            .cloned();

        let paired_ids: HashSet<String> = paired_vms
            .iter()
            .map(|d| d.app_instance_id.clone())
            .collect();

        let (online_devices, offline_devices) = self
            .sticky_groups
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .partition(paired_vms);

        let blacklist_entries = parse_blacklist(&self.config_manager.current().blacklist);
        let blacklisted_ids: HashSet<String> = blacklist_entries
            .iter()
            .map(|info| info.app_info.app_instance_id.clone())
            .collect();
        let mut blocked_devices: Vec<NearbyDeviceViewModel> = blacklist_entries
            .iter()
            .map(sync_info_to_nearby_vm)
            .collect();
        blocked_devices.sort_by(|a, b| a.app_instance_id.cmp(&b.app_instance_id));

        let nearby_devices = if let Some(discovery) = &self.discovery {
            let discovered = discovery.current_nearby_devices();
            filter_nearby_devices(
                &discovered,
                &paired_ids,
                &blacklisted_ids,
                &self.app_info.app_instance_id,
                &local_device_id,
            )
        } else {
            Vec::new()
        };

        let searching_nearby = self.discovery.as_ref().is_some_and(|d| d.is_searching());

        let pairing_sessions: Vec<PairingSessionViewModel> = self
            .pairing_service
            .session_store()
            .subscribe_ui_sessions()
            .borrow()
            .iter()
            .map(PairingSessionViewModel::from)
            .collect();
        let window_view = *self
            .pairing_service
            .acceptance_window()
            .subscribe()
            .borrow();
        let show_pairing_code_seq = *self.show_pairing_code_rx.borrow();
        let qr_state = self.qr_token_service.current_state();

        let revision = self.revision.fetch_add(1, Ordering::SeqCst) + 1;
        let next = DevicesSnapshot {
            revision,
            local_device,
            online_devices,
            offline_devices,
            nearby_devices,
            blocked_devices,
            searching_nearby,
            unverified_device,
            pairing_sessions,
            acceptance_open_until: window_view.open_until,
            acceptance_locked: window_view.locked,
            show_pairing_code_seq,
            qr_code_payload: qr_state.payload,
            qr_code_expires_at: qr_state.expires_at,
        };
        // `send_replace` stores the latest snapshot even when no subscriber is attached yet.
        self.snapshot_tx.send_replace(next);
    }

    pub fn current_snapshot(&self) -> DevicesSnapshot {
        self.snapshot_tx.borrow().clone()
    }

    pub fn subscribe(&self, listener: Arc<dyn DevicesListener>) -> DevicesSubscriptionHandle {
        let mut rx = self.snapshot_tx.subscribe();
        let initial = rx.borrow_and_update().clone();
        let (cancel_tx, mut cancel_rx) = watch::channel(false);
        let mut host_cancel_rx = self.host_cancel_tx.subscribe();
        let cancelled = Arc::new(AtomicBool::new(*host_cancel_rx.borrow()));
        if cancelled.load(Ordering::SeqCst) {
            return DevicesSubscriptionHandle {
                cancelled,
                cancel_tx: None,
                task: Mutex::new(None),
            };
        }
        let cancelled_clone = cancelled.clone();
        let task = self.runtime.spawn(async move {
            if !dispatch_listener_blocking(
                &listener,
                &cancelled_clone,
                &mut cancel_rx,
                &mut host_cancel_rx,
                move |l| l.on_devices_changed(initial),
            )
            .await
            {
                return;
            }
            loop {
                let snapshot = tokio::select! {
                    biased;
                    _ = wait_cancelled(&mut cancel_rx) => break,
                    _ = wait_cancelled(&mut host_cancel_rx) => {
                        cancelled_clone.store(true, Ordering::SeqCst);
                        break;
                    }
                    changed = rx.changed() => {
                        if changed.is_err() || cancelled_clone.load(Ordering::SeqCst) {
                            break;
                        }
                        rx.borrow_and_update().clone()
                    }
                };
                if !dispatch_listener_blocking(
                    &listener,
                    &cancelled_clone,
                    &mut cancel_rx,
                    &mut host_cancel_rx,
                    move |l| l.on_devices_changed(snapshot),
                )
                .await
                {
                    break;
                }
            }
        });
        DevicesSubscriptionHandle {
            cancelled,
            cancel_tx: Some(cancel_tx),
            task: Mutex::new(Some(task)),
        }
    }

    /// Triggers an asynchronous refresh of all paired devices (called when opening the Devices page).
    pub fn refresh_all_devices(&self) {
        let active = self
            .lifecycle_gate
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !*active {
            return;
        }
        let sync_manager = self.sync_manager.clone();
        self.runtime.spawn(async move {
            sync_manager.refresh(&[]).await;
        });
    }

    /// Refreshes a single paired device, holding for at least 2 seconds like Kotlin
    /// `DeviceActionButton.kt`, and emitting an error notification if the refresh fails
    /// or the peer remains unreachable.
    pub fn refresh_device(&self, app_instance_id: &str) -> Result<(), UiError> {
        let active = self
            .lifecycle_gate
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !*active {
            return Err(UiError::HostStopped);
        }
        let sync_manager = self.sync_manager.clone();
        let id = app_instance_id.to_owned();
        let mut host_cancel_rx = self.host_cancel_tx.subscribe();
        let ok = self.runtime.block_on(async move {
            tokio::select! {
                biased;
                _ = wait_cancelled(&mut host_cancel_rx) => Err(UiError::HostStopped),
                resolved = async {
                    let start = tokio::time::Instant::now();
                    let resolved = sync_manager.refresh_one(&id).await;
                    let elapsed = start.elapsed();
                    if let Some(remaining) = MIN_MANUAL_REFRESH_DURATION.checked_sub(elapsed) {
                        tokio::time::sleep(remaining).await;
                    }
                    resolved
                } => Ok(resolved),
            }
        })?;
        if !ok {
            let title = self
                .localization
                .translate("refresh_connection_failed", &[]);
            self.notifications.send(
                title,
                None,
                NotificationMessageType::Error,
                Some(DEFAULT_NOTIFICATION_DURATION_MS),
            );
            return Err(UiError::SyncFailed(format!(
                "failed to refresh connection for {app_instance_id}"
            )));
        }
        Ok(())
    }

    /// Triggers a manual mDNS re-browse without clearing already-discovered devices.
    pub fn refresh_nearby_devices(&self) {
        let active = self
            .lifecycle_gate
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !*active {
            return;
        }
        if let Some(discovery) = &self.discovery {
            discovery.refresh_all();
        }
    }

    /// Pairs a discovered nearby device by inserting/replacing its unpaired `SyncInfo`
    /// without overwriting an already-paired device's endpoint.
    pub fn pair_nearby_device(&self, app_instance_id: &str) -> Result<(), UiError> {
        let active = self
            .lifecycle_gate
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !*active {
            return Err(UiError::HostStopped);
        }
        if is_same_app_instance_id(&self.app_info.app_instance_id, app_instance_id) {
            return Err(UiError::InvalidInput("cannot pair with this device".into()));
        }
        let Some(discovery) = &self.discovery else {
            return Err(UiError::InvalidInput(
                "mDNS discovery is unavailable".into(),
            ));
        };
        let discovered = discovery.current_nearby_devices();
        let Some(sync_info) = discovered.get(app_instance_id) else {
            return Err(UiError::InvalidInput(format!(
                "nearby device not found: {app_instance_id}"
            )));
        };
        let local_device_id = self.sync_manager.local_device_id();
        if is_self_sync_info(&self.app_info.app_instance_id, &local_device_id, sync_info) {
            return Err(UiError::InvalidInput("cannot pair with this device".into()));
        }
        let mut host_cancel_rx = self.host_cancel_tx.subscribe();
        let outcome = self.runtime.block_on(async {
            tokio::select! {
                biased;
                _ = wait_cancelled(&mut host_cancel_rx) => Err(UiError::HostStopped),
                outcome = self.sync_manager.upsert_unpaired_sync_info(sync_info) => Ok(outcome),
            }
        })?;
        if matches!(
            outcome,
            UpsertUnpairedOutcome::Inserted | UpsertUnpairedOutcome::UpdatedUnverified
        ) {
            self.sync_manager.to_verify(app_instance_id);
        }
        Ok(())
    }

    /// Serializes read-modify-write updates to `config.blacklist` so concurrent block /
    /// unblock calls never clobber one another's changes.
    fn mutate_blacklist(
        &self,
        mutate: impl FnOnce(&mut Vec<SyncInfo>) -> bool,
    ) -> Result<bool, UiError> {
        let _guard = self
            .blacklist_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut list = parse_blacklist(&self.config_manager.current().blacklist);
        if !mutate(&mut list) {
            return Ok(false);
        }
        let encoded = serde_json::to_string(&list)
            .map_err(|e| UiError::InvalidInput(format!("failed to encode blacklist: {e}")))?;
        self.config_manager
            .update_fields(&[("blacklist", ConfigValue::String(encoded))])
            .map_err(|e| UiError::InvalidInput(format!("failed to update blacklist: {e}")))?;
        Ok(true)
    }

    /// Blocks a discovered nearby device by adding it to `config.blacklist` and emitting
    /// the localized info toast (matching Kotlin `NearbyDeviceActions.blockNearbyDevice`).
    pub fn block_nearby_device(&self, app_instance_id: &str) -> Result<(), UiError> {
        let active = self
            .lifecycle_gate
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !*active {
            return Err(UiError::HostStopped);
        }
        if is_same_app_instance_id(&self.app_info.app_instance_id, app_instance_id) {
            return Err(UiError::InvalidInput("cannot block this device".into()));
        }
        let Some(discovery) = &self.discovery else {
            return Err(UiError::InvalidInput(
                "mDNS discovery is unavailable".into(),
            ));
        };
        let discovered = discovery.current_nearby_devices();
        let Some(sync_info) = discovered.get(app_instance_id) else {
            return Err(UiError::InvalidInput(format!(
                "nearby device not found: {app_instance_id}"
            )));
        };
        let local_device_id = self.sync_manager.local_device_id();
        if is_self_sync_info(&self.app_info.app_instance_id, &local_device_id, sync_info) {
            return Err(UiError::InvalidInput("cannot block this device".into()));
        }

        let target = sync_info.clone();
        self.mutate_blacklist(|list| {
            if list
                .iter()
                .any(|item| item.app_info.app_instance_id == app_instance_id)
            {
                return false;
            }
            list.push(target);
            true
        })?;

        let blocked_label = self.localization.translate("device_blocked", &[]);
        let blocked_desc = self.localization.translate("device_blocked_desc", &[]);
        let title = format!("{blocked_label}: {}", sync_info.endpoint_info.device_name);
        self.notifications.send(
            title,
            Some(blocked_desc),
            NotificationMessageType::Info,
            Some(DEVICE_BLOCKED_NOTIFICATION_DURATION_MS),
        );
        Ok(())
    }

    /// Removes a previously blocked device from `config.blacklist` (matching Kotlin
    /// `GeneralNearbyDeviceManager.unblockDevice`).
    pub fn unblock_device(&self, app_instance_id: &str) -> Result<bool, UiError> {
        let active = self
            .lifecycle_gate
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !*active {
            return Err(UiError::HostStopped);
        }
        self.mutate_blacklist(|list| {
            let original_len = list.len();
            list.retain(|item| item.app_info.app_instance_id != app_instance_id);
            list.len() != original_len
        })
    }

    /// Manually fetches `SyncInfo` from `host:port` (IPv4 or RFC 1123 hostname) and adds the
    /// device if reachable and discoverable, emitting localized error notifications on failure
    /// (matching Kotlin `AddDeviceDialog.kt`, `#5386`).
    ///
    /// - New peers are inserted and immediately queued for Pairing v3 verification.
    /// - Existing `UNVERIFIED` (not-yet-paired) peers have their stale endpoint replaced
    ///   with the newly fetched `SyncInfo` so a port change before first pairing recovers cleanly.
    /// - Existing paired peers merge the newly reachable endpoint via
    ///   `update_sync_info_and_reconnect` (without forcing `CONNECTED`) and immediately trigger
    ///   `fast_reconnect()` if currently `DISCONNECTED` (matching Kotlin `#5350`).
    /// - When dialed by hostname, falls back to a resolved-IPv4 query for older discoverable peers
    ///   (e.g. Kotlin `2.3.2.2845`) that only match literal IP `Host` headers, and prepends the
    ///   dialed hostname ahead of advertised IPs once discoverability is confirmed.
    pub fn add_device_manually(&self, host: &str, port: u16) -> Result<AddDeviceOutcome, UiError> {
        let active = self
            .lifecycle_gate
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !*active {
            return Err(UiError::HostStopped);
        }
        let trimmed_host = host.trim();
        if !app_is_valid_host(trimmed_host) || port == 0 {
            return Err(UiError::InvalidInput(
                "invalid IP address or port".to_owned(),
            ));
        }

        let dialed_host = app_normalize_host(trimmed_host);
        let api = self.sync_client_api.clone();
        let local_app_id = self.app_info.app_instance_id.clone();
        let local_device_id = self.sync_manager.local_device_id();
        let mut host_cancel_rx = self.host_cancel_tx.subscribe();
        let fetched = self.runtime.block_on(async {
            tokio::select! {
                biased;
                _ = wait_cancelled(&mut host_cancel_rx) => Err(UiError::HostStopped),
                fetched = fetch_manual_add_sync_info(
                    &dialed_host,
                    port,
                    &local_app_id,
                    &local_device_id,
                    move |target| {
                        let api = api.clone();
                        async move { api.sync_info_with_remote_addr(&target).await.ok() }
                    },
                    |name| async move { resolve_hostname_to_ipv4s(&name).await },
                ) => Ok(fetched),
            }
        })?;

        match fetched {
            Some(sync_info)
                if is_self_sync_info(
                    &self.app_info.app_instance_id,
                    &self.sync_manager.local_device_id(),
                    &sync_info,
                ) =>
            {
                let title = self.localization.translate("add_device_failed", &[]);
                let message = self.localization.translate("add_device_check_address", &[]);
                self.notifications.send(
                    title,
                    Some(message),
                    NotificationMessageType::Error,
                    Some(DEFAULT_NOTIFICATION_DURATION_MS),
                );
                Err(UiError::InvalidInput("cannot add this device".to_owned()))
            }
            Some(sync_info) if !sync_info.endpoint_info.host_info_list.is_empty() => {
                let effective_sync_info = prepare_manual_add_sync_info(sync_info, &dialed_host);
                let peer_id = effective_sync_info.app_info.app_instance_id.clone();
                let mut host_cancel_rx = self.host_cancel_tx.subscribe();
                let outcome = self.runtime.block_on(async {
                    tokio::select! {
                        biased;
                        _ = wait_cancelled(&mut host_cancel_rx) => Err(UiError::HostStopped),
                        outcome = self
                            .sync_manager
                            .upsert_unpaired_sync_info(&effective_sync_info) => Ok(outcome),
                    }
                })?;
                match outcome {
                    UpsertUnpairedOutcome::Inserted | UpsertUnpairedOutcome::UpdatedUnverified => {
                        self.sync_manager.to_verify(&peer_id);
                    }
                    UpsertUnpairedOutcome::AlreadyPaired => {
                        self.sync_manager
                            .update_sync_info_and_reconnect(&effective_sync_info);
                    }
                    UpsertUnpairedOutcome::Skipped => {}
                }
                Ok(AddDeviceOutcome::Added)
            }
            Some(_) => {
                let title = self.localization.translate("add_device_failed", &[]);
                let message = self
                    .localization
                    .translate("add_device_check_discoverable", &[]);
                self.notifications.send(
                    title,
                    Some(message),
                    NotificationMessageType::Error,
                    Some(DEFAULT_NOTIFICATION_DURATION_MS),
                );
                Ok(AddDeviceOutcome::NotDiscoverable)
            }
            None => {
                // Match Kotlin `AddDeviceDialog.kt`: the proactive banner already explains a
                // likely-blocking Windows network, so only fall back to the generic IP/firewall
                // toast when discovery does not look blocked.
                if !self.network_profile.is_likely_blocking() {
                    let title = self.localization.translate("add_device_failed", &[]);
                    let check_addr = self.localization.translate("add_device_check_address", &[]);
                    let check_fw = self
                        .localization
                        .translate("add_device_check_firewall", &[]);
                    let message = format!("1. {check_addr}\n2. {check_fw}");
                    self.notifications.send(
                        title,
                        Some(message),
                        NotificationMessageType::Error,
                        Some(DEFAULT_NOTIFICATION_DURATION_MS),
                    );
                }
                Ok(AddDeviceOutcome::Unreachable)
            }
        }
    }

    pub fn update_note_name(&self, app_instance_id: &str, note_name: &str) {
        self.sync_manager
            .update_note_name(app_instance_id, note_name.trim().to_owned());
    }

    pub fn update_allow_send(&self, app_instance_id: &str, allow_send: bool) {
        self.sync_manager
            .update_allow_send(app_instance_id, allow_send);
    }

    pub fn update_allow_receive(&self, app_instance_id: &str, allow_receive: bool) {
        self.sync_manager
            .update_allow_receive(app_instance_id, allow_receive);
    }

    pub fn remove_device(&self, app_instance_id: &str) {
        self.sync_manager.remove_sync_handler(app_instance_id);
    }

    pub fn to_verify_device(&self, app_instance_id: &str) {
        self.sync_manager.to_verify(app_instance_id);
    }

    pub fn ignore_verify_device(&self, app_instance_id: &str) {
        self.sync_manager.ignore_verify(app_instance_id);
    }

    // MARK: - Pairing v3 UI Controller (`DefaultPairingV3UiController`)

    async fn resolve_pairing_target(
        &self,
        peer_app_instance_id: &str,
    ) -> Option<(String, HostAndPort)> {
        let handler = self.sync_manager.get_sync_handler(peer_app_instance_id)?;
        let host = handler.get_connect_host_address().await?;
        let runtime_info = handler.current_sync_runtime_info();
        let port = u16::try_from(runtime_info.port).ok().filter(|p| *p > 0)?;
        let display_name = runtime_info
            .note_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&runtime_info.device_name)
            .to_owned();
        Some((display_name, HostAndPort::new(host, port)))
    }

    pub fn pairing_v3_start(&self, peer_app_instance_id: &str) -> PairingV3UiResult {
        let active = self
            .lifecycle_gate
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !*active {
            return PairingV3UiResult::Error {
                reason: PairingV3UiError::Cancelled,
                recovery: PairingV3Recovery::None,
            };
        }
        let peer_id = peer_app_instance_id.to_owned();
        let mut host_cancel_rx = self.host_cancel_tx.subscribe();
        self.runtime.block_on(async move {
            tokio::select! {
                biased;
                _ = wait_cancelled(&mut host_cancel_rx) => PairingV3UiResult::Error {
                    reason: PairingV3UiError::Cancelled,
                    recovery: PairingV3Recovery::None,
                },
                res = async {
                    let Some((display_name, target)) = self.resolve_pairing_target(&peer_id).await else {
                        return PairingV3UiResult::Error {
                            reason: PairingV3UiError::NetworkFailure,
                            recovery: PairingV3Recovery::RetryStart,
                        };
                    };

                    if let Err(err) = self.sync_client_api.show_pairing_code(&target).await {
                        let not_accepting = [
                            StandardErrorCode::REMOTE_SHOW_PAIRING_CODE_DISABLED.code(),
                            StandardErrorCode::REMOTE_SHOW_PAIRING_CODE_LOCKED.code(),
                        ];
                        let reason = if err
                            .error_code()
                            .is_some_and(|code| not_accepting.contains(&code))
                        {
                            PairingV3UiError::NotAccepting
                        } else {
                            PairingV3UiError::NetworkFailure
                        };
                        return PairingV3UiResult::Error {
                            reason,
                            recovery: PairingV3Recovery::RetryStart,
                        };
                    }

                    let res = self
                        .pairing_service
                        .start_pairing(&peer_id, &display_name, &target)
                        .await;
                    map_start_result(res)
                } => res,
            }
        })
    }

    pub fn pairing_v3_submit_pin(&self, session_id: &str, pin: &str) -> PairingV3UiResult {
        let active = self
            .lifecycle_gate
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !*active {
            return PairingV3UiResult::Error {
                reason: PairingV3UiError::Cancelled,
                recovery: PairingV3Recovery::None,
            };
        }
        let session_id = session_id.to_owned();
        let pin = pin.to_owned();
        let mut host_cancel_rx = self.host_cancel_tx.subscribe();
        self.runtime.block_on(async move {
            tokio::select! {
                biased;
                _ = wait_cancelled(&mut host_cancel_rx) => PairingV3UiResult::Error {
                    reason: PairingV3UiError::Cancelled,
                    recovery: PairingV3Recovery::None,
                },
                res = async {
                    let Some(session) = self.pairing_service.session_store().get(&session_id) else {
                        return PairingV3UiResult::Error {
                            reason: PairingV3UiError::Failed,
                            recovery: PairingV3Recovery::None,
                        };
                    };
                    let Some((_, target)) = self
                        .resolve_pairing_target(&session.peer_app_instance_id)
                        .await
                    else {
                        return PairingV3UiResult::Error {
                            reason: PairingV3UiError::NetworkFailure,
                            recovery: PairingV3Recovery::RefreshOffer,
                        };
                    };
                    let res = self
                        .pairing_service
                        .submit_pin(&session_id, &pin, &target)
                        .await;
                    let mapped = map_pin_result(res);
                    if matches!(mapped, PairingV3UiResult::Paired) {
                        let peer_id = session.peer_app_instance_id.clone();
                        self.sync_manager.ignore_verify(&peer_id);
                        let sync_manager = self.sync_manager.clone();
                        tokio::spawn(async move {
                            sync_manager.refresh(&[peer_id]).await;
                        });
                    }
                    mapped
                } => res,
            }
        })
    }

    pub fn pairing_v3_recover(&self, session_id: &str) -> PairingV3UiResult {
        let active = self
            .lifecycle_gate
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !*active {
            return PairingV3UiResult::Error {
                reason: PairingV3UiError::Cancelled,
                recovery: PairingV3Recovery::None,
            };
        }
        let session_id = session_id.to_owned();
        let mut host_cancel_rx = self.host_cancel_tx.subscribe();
        self.runtime.block_on(async move {
            tokio::select! {
                biased;
                _ = wait_cancelled(&mut host_cancel_rx) => PairingV3UiResult::Error {
                    reason: PairingV3UiError::Cancelled,
                    recovery: PairingV3Recovery::None,
                },
                res = async {
                    let Some(session) = self.pairing_service.session_store().get(&session_id) else {
                        return PairingV3UiResult::Error {
                            reason: PairingV3UiError::Failed,
                            recovery: PairingV3Recovery::None,
                        };
                    };
                    let Some((_, target)) = self
                        .resolve_pairing_target(&session.peer_app_instance_id)
                        .await
                    else {
                        return PairingV3UiResult::Error {
                            reason: PairingV3UiError::NetworkFailure,
                            recovery: PairingV3Recovery::RefreshOffer,
                        };
                    };
                    if session.state == AppPairingSessionState::Committing {
                        let res = self
                            .pairing_service
                            .retry_commit(&session_id, &target)
                            .await;
                        let mapped = map_pin_result(res);
                        if matches!(mapped, PairingV3UiResult::Paired) {
                            let peer_id = session.peer_app_instance_id.clone();
                            self.sync_manager.ignore_verify(&peer_id);
                            let sync_manager = self.sync_manager.clone();
                            tokio::spawn(async move {
                                sync_manager.refresh(&[peer_id]).await;
                            });
                        }
                        mapped
                    } else {
                        let res = self
                            .pairing_service
                            .refresh_offer(&session_id, &target)
                            .await;
                        map_refresh_result(&session_id, res)
                    }
                } => res,
            }
        })
    }

    pub fn pairing_v3_restart(
        &self,
        session_id: &str,
        peer_app_instance_id: &str,
    ) -> PairingV3UiResult {
        self.pairing_v3_cancel(session_id);
        self.pairing_v3_start(peer_app_instance_id)
    }

    pub fn pairing_v3_cancel(&self, session_id: &str) -> bool {
        let active = self
            .lifecycle_gate
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !*active {
            return false;
        }
        let session_id = session_id.to_owned();
        let mut host_cancel_rx = self.host_cancel_tx.subscribe();
        self.runtime.block_on(async move {
            tokio::select! {
                biased;
                _ = wait_cancelled(&mut host_cancel_rx) => false,
                cancelled = async {
                    let target = match self.pairing_service.session_store().get(&session_id) {
                        Some(session) => self
                            .resolve_pairing_target(&session.peer_app_instance_id)
                            .await
                            .map(|(_, target)| target),
                        None => None,
                    };
                    self.pairing_service
                        .cancel_session(&session_id, target.as_ref())
                        .await
                } => cancelled,
            }
        })
    }

    pub fn pairing_v3_reject(&self, session_id: &str) -> bool {
        let active = self
            .lifecycle_gate
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !*active {
            return false;
        }
        let session_id = session_id.to_owned();
        let mut host_cancel_rx = self.host_cancel_tx.subscribe();
        self.runtime.block_on(async move {
            tokio::select! {
                biased;
                _ = wait_cancelled(&mut host_cancel_rx) => false,
                rejected = self.pairing_service.reject_session(&session_id) => rejected,
            }
        })
    }

    pub fn pairing_v3_dismiss(&self, session_id: &str) -> bool {
        self.pairing_service.dismiss_session(session_id)
    }

    /// Opens the local Pairing v3 acceptance window (resets proof-failure budget and clears lock),
    /// matching Kotlin `DefaultPairingV3UiController.openAcceptanceWindow`.
    pub fn pairing_v3_open_acceptance_window(&self) {
        self.pairing_service
            .acceptance_window()
            .open(WindowOpenSource::Local, DEFAULT_WINDOW_DURATION_MILLIS);
    }

    /// Renews the acceptance window without resetting the proof-failure budget,
    /// matching Kotlin `DefaultPairingV3UiController.renewAcceptanceWindow`.
    pub fn pairing_v3_renew_acceptance_window(&self) {
        self.pairing_service
            .acceptance_window()
            .extend(DEFAULT_WINDOW_DURATION_MILLIS);
    }

    /// Closes the acceptance window, matching Kotlin `DefaultPairingV3UiController.closeAcceptanceWindow`.
    pub fn pairing_v3_close_acceptance_window(&self) {
        self.pairing_service.acceptance_window().close();
    }

    /// Starts live 30-second QR pairing token rotation (Kotlin `AppTokenApi.startRefresh(showToken = false)`).
    pub fn pairing_qr_start(&self) {
        self.qr_token_service.start(&self.runtime);
    }

    /// Stops QR pairing token rotation and invalidates the active QR token (`AppTokenApi.stopRefresh(hideToken = false)`).
    pub fn pairing_qr_stop(&self) {
        self.qr_token_service.stop();
    }
}

fn map_start_result(result: PairingV3StartResult) -> PairingV3UiResult {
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

fn map_pin_result(result: PairingV3PinResult) -> PairingV3UiResult {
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

fn map_refresh_result(session_id: &str, result: PairingV3RefreshResult) -> PairingV3UiResult {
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
async fn fetch_manual_add_sync_info<FFetch, FetchFut, FResolve, ResolveFut>(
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
fn prepare_manual_add_sync_info(mut sync_info: SyncInfo, dialed_host: &str) -> SyncInfo {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crosspaste_core::dto::sync::EndpointInfo;

    fn make_paired(id: &str, state: DeviceConnectState) -> PairedDeviceViewModel {
        PairedDeviceViewModel {
            app_instance_id: id.into(),
            device_id: format!("dev-{id}"),
            device_name: format!("Device {id}"),
            note_name: None,
            display_name: format!("Device {id}"),
            user_name: "user".into(),
            app_version: "3.0.0".into(),
            platform_kind: DevicePlatformKind::Macos,
            platform_display_name: "macOS".into(),
            platform_version: "15.0".into(),
            arch: "aarch64".into(),
            connect_host_address: Some("192.168.1.2".into()),
            port: 13129,
            connect_state: state,
            allow_send: true,
            allow_receive: true,
            version_relation: DeviceVersionRelation::EqualTo,
            is_legacy_transport: false,
        }
    }

    fn make_sync_info(id: &str, name: &str) -> SyncInfo {
        SyncInfo {
            app_info: AppInfo {
                app_instance_id: id.into(),
                app_version: "3.0.0".into(),
                app_revision: "dev".into(),
                user_name: "user".into(),
                pairing_version: Some(3),
                max_transport_version: None,
                tls_cert_spki_sha256: None,
            },
            endpoint_info: EndpointInfo {
                device_id: format!("dev-{id}"),
                device_name: name.into(),
                platform: Platform {
                    name: Platform::WINDOWS.into(),
                    arch: "x86_64".into(),
                    bit_mode: 64,
                    version: "11".into(),
                },
                host_info_list: vec![HostInfo {
                    network_prefix_length: 24,
                    host_address: "192.168.1.10".into(),
                    last_seen: 0,
                }],
                port: 13129,
            },
        }
    }

    #[test]
    fn sticky_groups_keep_connecting_devices_in_previous_bucket() {
        let mut groups = StickyDeviceGroups::default();

        // Initial: a is connected, b is disconnected, c is connecting (defaults to offline)
        let (online, offline) = groups.partition(vec![
            make_paired("a", DeviceConnectState::Connected),
            make_paired("b", DeviceConnectState::Disconnected),
            make_paired("c", DeviceConnectState::Connecting),
        ]);
        assert_eq!(
            online
                .iter()
                .map(|d| d.app_instance_id.as_str())
                .collect::<Vec<_>>(),
            vec!["a"]
        );
        assert_eq!(
            offline
                .iter()
                .map(|d| d.app_instance_id.as_str())
                .collect::<Vec<_>>(),
            vec!["b", "c"]
        );

        // Next tick: a and b both enter CONNECTING; a stays online, b stays offline
        let (online, offline) = groups.partition(vec![
            make_paired("a", DeviceConnectState::Connecting),
            make_paired("b", DeviceConnectState::Connecting),
        ]);
        assert_eq!(
            online
                .iter()
                .map(|d| d.app_instance_id.as_str())
                .collect::<Vec<_>>(),
            vec!["a"]
        );
        assert_eq!(
            offline
                .iter()
                .map(|d| d.app_instance_id.as_str())
                .collect::<Vec<_>>(),
            vec!["b"]
        );
    }

    #[test]
    fn filter_nearby_excludes_self_paired_and_blacklisted() {
        let mut discovered = BTreeMap::new();
        discovered.insert("self-id".into(), make_sync_info("self-id", "Self"));
        discovered.insert("paired-id".into(), make_sync_info("paired-id", "Paired"));
        discovered.insert("blocked-id".into(), make_sync_info("blocked-id", "Blocked"));
        discovered.insert("z-peer".into(), make_sync_info("z-peer", "Z Peer"));
        discovered.insert("a-peer".into(), make_sync_info("a-peer", "A Peer"));

        let paired: HashSet<String> = ["paired-id".into()].into_iter().collect();
        let blocked: HashSet<String> = ["blocked-id".into()].into_iter().collect();

        let visible =
            filter_nearby_devices(&discovered, &paired, &blocked, "self-id", "dev-self-id");
        assert_eq!(
            visible
                .iter()
                .map(|d| d.app_instance_id.as_str())
                .collect::<Vec<_>>(),
            vec!["a-peer", "z-peer"]
        );
    }

    #[test]
    fn filter_nearby_excludes_same_device_id_and_case_insensitive_self() {
        let mut discovered = BTreeMap::new();
        discovered.insert("SELF-ID".into(), make_sync_info("SELF-ID", "Self Upper"));

        let mut same_machine = make_sync_info("other-instance", "MacBook Pro");
        same_machine.endpoint_info.device_id = "DEV-SELF-ID".into();
        discovered.insert("other-instance".into(), same_machine);

        let mut unknown_dev = make_sync_info("unknown-peer", "Linux Peer");
        unknown_dev.endpoint_info.device_id = "Unknown".into();
        discovered.insert("unknown-peer".into(), unknown_dev);

        let mut ext = make_sync_info("ext-peer", "Chrome");
        ext.endpoint_info.device_id = "dev-self-id".into();
        ext.endpoint_info.platform.name = Platform::CHROME_EXTENSION.into();
        discovered.insert("ext-peer".into(), ext);

        let visible = filter_nearby_devices(
            &discovered,
            &HashSet::new(),
            &HashSet::new(),
            "self-id",
            "dev-self-id",
        );
        assert_eq!(
            visible
                .iter()
                .map(|d| d.app_instance_id.as_str())
                .collect::<Vec<_>>(),
            vec!["ext-peer", "unknown-peer"]
        );
    }

    #[test]
    fn ip_and_port_validation_match_kotlin_rules() {
        assert!(is_valid_ipv4("192.168.0.10"));
        assert!(is_valid_ipv4("0.0.0.0"));
        assert!(!is_valid_ipv4("192.168.001.10"));
        assert!(!is_valid_ipv4("01.2.3.4"));
        assert!(!is_valid_ipv4("999.168.0.10"));
        assert!(!is_valid_ipv4("not-an-ip"));
        assert!(is_valid_port("13129"));
        assert!(is_valid_port("65535"));
        assert!(!is_valid_port("0"));
        assert!(!is_valid_port("65536"));
        assert!(!is_valid_port("abc"));

        assert_eq!(format_ip_input("192.168.0.10abc"), "192.168.0.10");
        assert_eq!(format_ip_input("123.456.789.012345"), "123.456.789.012");
        assert_eq!(sanitize_port_input("99999x"), "99999");
        assert_eq!(sanitize_pin_input("48-29 1099"), "482910");
        assert_eq!(parse_valid_port("13129"), Some(13129));
        assert_eq!(parse_valid_port("0"), None);
        assert_eq!(parse_valid_port("99999"), None);
        assert!(is_valid_add_device_input("192.168.1.25", "13129"));
        assert!(is_valid_add_device_input("myhost.local", "13129"));
        assert!(!is_valid_add_device_input("192.168.1.25", "0"));
        assert!(!is_valid_add_device_input("-bad", "13129"));
        assert!(!is_valid_add_device_input("999.1.2.3", "13129"));
    }

    fn make_pairing_session(
        id: &str,
        role: PairingRole,
        peer_id: &str,
        state: PairingSessionState,
        created_at: i64,
    ) -> PairingSessionViewModel {
        PairingSessionViewModel {
            session_id: id.into(),
            role,
            peer_display_name: "Peer".into(),
            peer_app_instance_id: peer_id.into(),
            peer_key_fingerprint_display: "AA11".into(),
            pin: Some("123456".into()),
            pin_expires_at: 35_000,
            token_generation: 1,
            state,
            created_at,
        }
    }

    #[test]
    fn pairing_token_card_logic_filters_and_computes_countdown() {
        let sessions = vec![
            make_pairing_session(
                "acc-pin",
                PairingRole::Acceptor,
                "m1",
                PairingSessionState::PinAvailable,
                100,
            ),
            make_pairing_session(
                "acc-trusted",
                PairingRole::Acceptor,
                "m2",
                PairingSessionState::Trusted,
                101,
            ),
            make_pairing_session(
                "acc-cancelled",
                PairingRole::Acceptor,
                "m3",
                PairingSessionState::Cancelled,
                102,
            ),
            make_pairing_session(
                "acc-rejected",
                PairingRole::Acceptor,
                "m4",
                PairingSessionState::Rejected,
                103,
            ),
            make_pairing_session(
                "acc-expired",
                PairingRole::Acceptor,
                "m5",
                PairingSessionState::Expired,
                104,
            ),
            make_pairing_session(
                "init-old",
                PairingRole::Initiator,
                "peer-1",
                PairingSessionState::PinAvailable,
                105,
            ),
            make_pairing_session(
                "init-terminal",
                PairingRole::Initiator,
                "peer-1",
                PairingSessionState::Expired,
                200,
            ),
        ];

        assert_eq!(acceptor_pairing_sessions(&sessions).len(), 5);

        let visible: Vec<String> = visible_token_card_sessions(&sessions)
            .into_iter()
            .map(|s| s.session_id)
            .collect();
        assert_eq!(visible, vec!["acc-pin", "acc-expired"]);

        assert_eq!(
            self_dismissing_session_ids(&sessions),
            vec!["acc-trusted", "acc-cancelled"]
        );

        assert_eq!(
            latest_initiator_session(&sessions, "peer-1").map(|s| s.session_id),
            Some("init-terminal".into())
        );
        assert_eq!(
            latest_active_initiator_session(&sessions, "peer-1").map(|s| s.session_id),
            Some("init-old".into())
        );

        assert_eq!(pairing_seconds_until(10_000, 10_000), 0);
        assert_eq!(pairing_seconds_until(9_500, 10_000), 0);
        assert_eq!(pairing_seconds_until(10_001, 10_000), 1);
        assert_eq!(pairing_seconds_until(40_000, 10_000), 30);

        assert_eq!(
            pairing_pin_progress(0, PAIRING_DEFAULT_PIN_LIFETIME_SECONDS),
            0.0
        );
        assert!(
            (pairing_pin_progress(15, PAIRING_DEFAULT_PIN_LIFETIME_SECONDS) - 0.5).abs() < 1e-6
        );
        assert_eq!(
            pairing_pin_progress(45, PAIRING_DEFAULT_PIN_LIFETIME_SECONDS),
            1.0
        );
        assert_eq!(pairing_pin_progress(15, 0.0), 0.0);

        assert_eq!(pairing_qr_display_size(100.0), 120.0);
        assert!((pairing_qr_display_size(408.0) - 265.2).abs() < 1e-6);
        assert_eq!(pairing_qr_display_size(800.0), 320.0);
        assert_eq!(pairing_qr_seconds_remaining(0, 1_000_000), 30);
        assert_eq!(pairing_qr_seconds_remaining(-1, 1_000_000), 30);
        assert_eq!(pairing_qr_seconds_remaining(1_011_200, 1_000_000), 12);
        assert_eq!(pairing_qr_seconds_remaining(1_045_000, 1_000_000), 30);
        assert_eq!(pairing_qr_seconds_remaining(999_000, 1_000_000), 0);
    }

    #[test]
    fn platform_kind_distinguishes_iphone_duo() {
        let duo = Platform {
            name: Platform::IPHONE.into(),
            arch: Platform::IPHONE_DUO_MODEL.into(),
            bit_mode: 64,
            version: "27.2".into(),
        };
        assert!(duo.is_iphone());
        assert!(duo.is_iphone_duo());
        assert!(duo.is_apple());
        assert_eq!(
            DevicePlatformKind::from_platform(&duo),
            DevicePlatformKind::IphoneDuo
        );

        let regular_iphone = Platform {
            name: Platform::IPHONE.into(),
            arch: "iPhone19,3".into(),
            bit_mode: 64,
            version: "27.2".into(),
        };
        assert!(regular_iphone.is_iphone());
        assert!(!regular_iphone.is_iphone_duo());
        assert_eq!(
            DevicePlatformKind::from_platform(&regular_iphone),
            DevicePlatformKind::Iphone
        );

        let non_iphone = Platform {
            name: Platform::IPAD.into(),
            arch: Platform::IPHONE_DUO_MODEL.into(),
            bit_mode: 64,
            version: "27.2".into(),
        };
        assert!(!non_iphone.is_iphone_duo());
        assert_eq!(
            DevicePlatformKind::from_platform(&non_iphone),
            DevicePlatformKind::Ipad
        );
    }

    #[test]
    fn manual_add_hostname_helpers_sanitize_validate_and_prepend() {
        assert_eq!(sanitize_host_input("myhost.local\r\n"), "myhost.local");
        assert_eq!(sanitize_host_input("nas.local:13129"), "nas.local:13129");
        assert!(is_valid_host("myhost.local"));
        assert!(is_valid_host("192.168.0.10"));
        assert!(!is_valid_host("nas.local:13129"));
        assert!(is_valid_add_device_input("myhost.local", "13129"));
        assert!(!is_valid_add_device_input("nas.local:13129", "13129"));

        let advertised_ip = HostInfo {
            network_prefix_length: 24,
            host_address: "192.168.1.20".into(),
            last_seen: 0,
        };
        let existing_name = HostInfo {
            network_prefix_length: 32,
            host_address: "MYHOST.LOCAL".into(),
            last_seen: 0,
        };
        let sample = SyncInfo {
            app_info: AppInfo {
                app_instance_id: "peer-1".into(),
                app_version: "3.0.0".into(),
                app_revision: "1".into(),
                user_name: "peer".into(),
                pairing_version: Some(3),
                max_transport_version: None,
                tls_cert_spki_sha256: None,
            },
            endpoint_info: EndpointInfo {
                device_id: "dev-1".into(),
                device_name: "Peer".into(),
                platform: platform().clone(),
                host_info_list: vec![advertised_ip.clone(), existing_name],
                port: 13129,
            },
        };

        let prepared = prepare_manual_add_sync_info(sample.clone(), "myhost.local");
        assert_eq!(
            prepared.endpoint_info.host_info_list,
            vec![
                HostInfo {
                    network_prefix_length: 32,
                    host_address: "myhost.local".into(),
                    last_seen: 0,
                },
                advertised_ip.clone(),
            ]
        );

        let unchanged = prepare_manual_add_sync_info(sample.clone(), "192.168.1.20");
        assert_eq!(unchanged, sample);
    }

    #[tokio::test]
    async fn fetch_manual_add_sync_info_falls_back_to_resolved_ipv4_for_legacy_peers() {
        let make_info = |id: &str, hosts: Vec<HostInfo>| SyncInfo {
            app_info: AppInfo {
                app_instance_id: id.into(),
                app_version: "2.3.2".into(),
                app_revision: "2845".into(),
                user_name: "peer".into(),
                pairing_version: Some(3),
                max_transport_version: None,
                tls_cert_spki_sha256: None,
            },
            endpoint_info: EndpointInfo {
                device_id: format!("dev-{id}"),
                device_name: "Legacy".into(),
                platform: platform().clone(),
                host_info_list: hosts,
                port: 13129,
            },
        };
        let advertised = HostInfo {
            network_prefix_length: 24,
            host_address: "192.168.1.20".into(),
            last_seen: 0,
        };

        // 1. Legacy peer returns empty host list for hostname over the second (VPN) address while
        //    the first DNS address (LAN) is unreachable: retry uses the connected remote_addr.
        let vpn_advertised = HostInfo {
            network_prefix_length: 24,
            host_address: "100.64.0.20".into(),
            last_seen: 0,
        };
        let connected_retry = fetch_manual_add_sync_info(
            "dual-homed.local",
            13129,
            "local-id",
            "local-dev",
            |target| {
                let response = match target.host.as_str() {
                    "dual-homed.local" => Some((
                        make_info("peer-1", vec![]),
                        Some("100.64.0.20:13129".parse::<SocketAddr>().unwrap()),
                    )),
                    "192.168.1.99" => None, // Unreachable first DNS address
                    "100.64.0.20" => Some((
                        make_info("peer-1", vec![vpn_advertised.clone()]),
                        Some("100.64.0.20:13129".parse::<SocketAddr>().unwrap()),
                    )),
                    _ => None,
                };
                async move { response }
            },
            |_| async { panic!("DNS must not override connected remote_addr") },
        )
        .await
        .unwrap();
        assert_eq!(
            connected_retry.endpoint_info.host_info_list,
            vec![vpn_advertised.clone()]
        );

        // 2. When remote_addr is absent (e.g. IPv6 socket), fallback iterates all resolved IPv4s
        //    and reaches the second address when the first is unreachable.
        let dns_fallback = fetch_manual_add_sync_info(
            "legacy.local",
            13129,
            "local-id",
            "local-dev",
            |target| {
                let response = match target.host.as_str() {
                    "legacy.local" => Some((make_info("peer-1", vec![]), None)),
                    "192.168.1.99" => None,
                    "192.168.1.20" => Some((make_info("peer-1", vec![advertised.clone()]), None)),
                    _ => None,
                };
                async move { response }
            },
            |_| async { vec!["192.168.1.99".into(), "192.168.1.20".into()] },
        )
        .await
        .unwrap();
        assert_eq!(
            dns_fallback.endpoint_info.host_info_list,
            vec![advertised.clone()]
        );

        // 3. Discovery-off peer still returns empty on connected IPv4: guard preserved.
        let discovery_off = fetch_manual_add_sync_info(
            "private.local",
            13129,
            "local-id",
            "local-dev",
            |_| {
                let info = make_info("peer-2", vec![]);
                let remote = Some("192.168.1.21:13129".parse::<SocketAddr>().unwrap());
                async move { Some((info, remote)) }
            },
            |_| async { vec!["192.168.1.21".into()] },
        )
        .await
        .unwrap();
        assert!(discovery_off.endpoint_info.host_info_list.is_empty());

        // 4. Mismatched peer ID on fallback IP is ignored.
        let mismatched = fetch_manual_add_sync_info(
            "stale.local",
            13129,
            "local-id",
            "local-dev",
            |target| {
                let remote = Some("192.168.1.22:13129".parse::<SocketAddr>().unwrap());
                let info = if target.host == "stale.local" {
                    make_info("peer-1", vec![])
                } else {
                    make_info("other-peer", vec![advertised.clone()])
                };
                async move { Some((info, remote)) }
            },
            |_| async { vec!["192.168.1.22".into()] },
        )
        .await
        .unwrap();
        assert!(mismatched.endpoint_info.host_info_list.is_empty());
    }

    #[test]
    fn token_auto_confirm_gate_consumes_only_once_and_respects_manual_submission() {
        let mut gate = TokenAutoConfirmGate::new();
        assert!(!gate.try_consume(false));
        assert!(!gate.consumed());

        assert!(gate.try_consume(true));
        assert!(gate.consumed());

        // Subsequent failure/edit/retry cycles inside the same dialog must not auto-submit.
        assert!(!gate.try_consume(false));
        assert!(!gate.try_consume(true));

        let mut manual_gate = TokenAutoConfirmGate::new();
        manual_gate.mark_consumed();
        assert!(manual_gate.consumed());
        assert!(!manual_gate.try_consume(true));
    }

    #[test]
    fn is_legacy_transport_only_true_when_connected_and_below_v4() {
        assert!(is_legacy_transport_state(DeviceConnectState::Connected, 3));
        assert!(is_legacy_transport_state(DeviceConnectState::Connected, 2));
        assert!(!is_legacy_transport_state(DeviceConnectState::Connected, 4));
        assert!(!is_legacy_transport_state(DeviceConnectState::Connected, 5));

        for state in [
            DeviceConnectState::Disconnected,
            DeviceConnectState::Connecting,
            DeviceConnectState::Unverified,
            DeviceConnectState::Unmatched,
            DeviceConnectState::Incompatible,
        ] {
            assert!(
                !is_legacy_transport_state(state, 3),
                "non-connected state {state:?} must not flag legacy transport"
            );
            assert!(
                !is_legacy_transport_state(state, 4),
                "non-connected state {state:?} with v4 must not flag legacy transport"
            );
        }
    }
}
