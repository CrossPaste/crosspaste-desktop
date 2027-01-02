//! View models, state enums, pairing results, and subscription handle types for Devices.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crosspaste_app::net::sync_api::VersionRelation;
use crosspaste_app::pairing::session::PairingSessionUiState;
use crosspaste_app::pairing::session_state::PairingSessionState as AppPairingSessionState;
use crosspaste_app::sync::sync_state;
use crosspaste_core::platform::Platform;
use crosspaste_crypto::pairing::PakeRole as CryptoPakeRole;
use tokio::sync::watch;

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

    pub fn is_apple(self) -> bool {
        matches!(
            self,
            Self::Macos | Self::Iphone | Self::IphoneDuo | Self::Ipad
        )
    }
}

/// Transport channel backing a peer entry in [`DeviceUiModel`]:
/// - `Lan`: paired on local network only (`lan.is_some() && cloud.is_none()`).
/// - `Cloud`: registered on the same cloud account only (`lan.is_none() && cloud.is_some()`).
/// - `Dual`: both paired on LAN and registered on the same cloud account
///   (`lan.is_some() && cloud.is_some()`); online state follows `lan_online || cloud_online`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeviceTransportChannel {
    Lan,
    Cloud,
    Dual,
}

/// Transport channel badge displayed on paired device rows and device detail pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeviceChannelBadgeKind {
    /// Paired on local network only (`LAN Direct`).
    LanDirect,
    /// Registered under the same cloud account and currently online over Cloud (`Cloud Online`).
    CloudOnline,
    /// Registered under the same cloud account and currently offline over Cloud (`Cloud`).
    CloudOffline,
    /// Both paired on LAN and registered under the same cloud account (`Dual Channel`).
    DualChannel,
}
/// Semantic color tone for a unified device status pill and platform icon badge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeviceStatusTone {
    Success,
    Info,
    Primary,
    Warning,
    Error,
    Neutral,
}

/// Icon rendered inside a unified device status pill (available across macOS, Windows, and Linux).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeviceStatusIcon {
    SyncAlt,
    ArrowForward,
    ArrowBack,
    Pause,
    Autorenew,
    LinkOff,
    Cloud,
    Warning,
    Shield,
    Close,
}

/// Transport- and status-unified visual model for the single pill shown on local and peer
/// device rows across macOS, Windows, and Linux shells.
///
/// - Connected states (bidirectional / outgoing-only / incoming-only / paused) use the status
///   icon and status color paired with the currently active priority transport label (`LAN` over
///   `Cloud`).
/// - Non-connected / error states (`Offline`, `Connecting`, `Pending`, `Pairing error`,
///   `Incompatible`) retain explicit status text while distinguishing pure-cloud offline rows via
///   the `Cloud` icon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceStatusPresentation {
    pub platform_icon_tone: DeviceStatusTone,
    pub tag_tone: DeviceStatusTone,
    pub solid_fill: bool,
    pub icon: DeviceStatusIcon,
    pub label_key: String,
    pub tooltip_status_key: String,
    pub tooltip_channel_key: Option<String>,
}

/// Live connection state of the CrossPaste Cloud real-time link (reserved for Phase 2).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum CloudLinkState {
    #[default]
    Disconnected,
    Connecting,
    Connected,
}

/// A device registered under the current CrossPaste Cloud account (Phase 0 contract for
/// [`DeviceUiModel`] merging before Phase 2 wires live account device persistence).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudAccountDevice {
    pub app_instance_id: String,
    pub device_id: String,
    pub device_name: String,
    pub platform_kind: DevicePlatformKind,
    pub platform_display_name: String,
    pub platform_version: String,
    pub arch: String,
    pub last_seen_at: i64,
    pub is_current: bool,
    pub is_owner: bool,
    pub allow_receive: bool,
}

impl CloudAccountDevice {
    /// Builds a [`CloudAccountDevice`] from a raw wire platform label (`"ios"`, `"macos"`,
    /// `"windows"`, `"linux"`, `"android"`, `"ipad"`, `"harmonyos"`, etc.).
    pub fn from_wire_platform(
        app_instance_id: impl Into<String>,
        device_id: impl Into<String>,
        device_name: impl Into<String>,
        raw_platform: &str,
        platform_version: impl Into<String>,
        arch: impl Into<String>,
    ) -> Self {
        let mut platform = Platform::from_wire_name(raw_platform);
        platform.version = platform_version.into();
        platform.arch = arch.into();
        Self {
            app_instance_id: app_instance_id.into(),
            device_id: device_id.into(),
            device_name: device_name.into(),
            platform_kind: DevicePlatformKind::from_platform(&platform),
            platform_display_name: platform.display_name().to_owned(),
            platform_version: platform.version,
            arch: platform.arch,
            last_seen_at: 0,
            is_current: false,
            is_owner: false,
            allow_receive: true,
        }
    }
}

/// Snapshot of cloud-account devices and live presence consumed by [`super::DevicesService`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CloudDevicesState {
    pub devices: Vec<CloudAccountDevice>,
    pub link_state: CloudLinkState,
    pub presence: HashSet<String>,
    pub signed_in: bool,
    pub has_cloud_entitlement: bool,
}

/// Read-only source of cloud-account devices and online presence.
///
/// Phase 0 binds [`EmptyCloudDeviceSource`]; Phase 2 plugs in live cloud account device
/// persistence and Durable Object presence without touching UI shells.
pub trait CloudDeviceSource: Send + Sync {
    fn current_state(&self) -> CloudDevicesState;

    fn subscribe(&self) -> Option<watch::Receiver<CloudDevicesState>> {
        None
    }
    fn set_allow_receive(&self, _app_instance_id: &str, _allow_receive: bool) {}

    fn refresh_devices(&self) {}

    fn find_device(&self, _app_instance_id: &str) -> Option<CloudAccountDevice> {
        None
    }
}

/// Phase 0 no-op cloud device source yielding an empty disconnected cloud state.
#[derive(Debug, Default)]
pub struct EmptyCloudDeviceSource;

impl CloudDeviceSource for EmptyCloudDeviceSource {
    fn current_state(&self) -> CloudDevicesState {
        CloudDevicesState::default()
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

/// Local device metadata displayed in the "My Devices" leading row and Local Device Detail page.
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
    /// True when signed in to CrossPaste Cloud with an active cloud entitlement.
    pub cloud_entitled: bool,
    /// Live CrossPaste Cloud WebSocket connection state for this device.
    pub cloud_link_state: CloudLinkState,
    /// Effective outbound cloud permission (`sync.enable_cloud_sync && sync.cloud_allow_send`).
    pub cloud_allow_send: bool,
    /// Effective inbound cloud permission (`sync.enable_cloud_sync && sync.cloud_allow_receive`).
    pub cloud_allow_receive: bool,
}

/// LAN-specific pairing and transport state attached to a [`DeviceUiModel`] when the peer
/// has a local-network pairing (`channel` is `Lan` or `Dual`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceLanInfo {
    pub user_name: String,
    pub app_version: String,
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

/// Cloud-account metadata attached to a [`DeviceUiModel`] when the peer is registered under
/// the signed-in CrossPaste Cloud account (`channel` is `Cloud` or `Dual`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceCloudInfo {
    pub cloud_device_id: String,
    pub last_seen_at: i64,
    pub is_owner: bool,
    pub allow_receive: bool,
}

/// Unified transport-agnostic presentation model for a peer device across LAN and Cloud
/// channels, merged by `app_instance_id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceUiModel {
    pub app_instance_id: String,
    pub device_id: String,
    pub device_name: String,
    pub note_name: Option<String>,
    pub display_name: String,
    pub platform_kind: DevicePlatformKind,
    pub platform_display_name: String,
    pub platform_version: String,
    pub arch: String,
    pub channel: DeviceTransportChannel,
    pub online: bool,
    pub lan_online: bool,
    pub cloud_online: bool,
    /// Effective outbound permission (`lan.allow_send` when LAN-paired; `true` for cloud-only).
    pub allow_send: bool,
    /// Effective inbound receive filter (`lan.allow_receive` if LAN-paired, else `cloud.allow_receive`).
    pub allow_receive: bool,
    /// Present only for `Lan` and `Dual` devices; `None` for pure `Cloud` devices.
    pub lan: Option<DeviceLanInfo>,
    /// Present only for `Cloud` and `Dual` devices; `None` for pure `Lan` devices.
    pub cloud: Option<DeviceCloudInfo>,
}

impl DeviceUiModel {
    pub fn can_send(&self) -> bool {
        self.online && self.allow_send
    }

    /// `allowSend` toggle on the detail page is only shown for peers with a LAN pairing.
    pub fn show_allow_send_control(&self) -> bool {
        self.lan.is_some()
    }

    /// LAN-only overflow/context actions (nickname, remove LAN pairing) are only shown when the
    /// peer has a local-network pairing; pure cloud devices are managed from the Account page.
    pub fn show_lan_device_actions(&self) -> bool {
        self.lan.is_some()
    }

    /// Returns `true` when the row should render a connecting indicator: LAN is connecting and
    /// the peer is not already online over Cloud.
    pub fn is_lan_connecting(&self) -> bool {
        !self.cloud_online
            && self
                .lan
                .as_ref()
                .is_some_and(|lan| lan.connect_state == DeviceConnectState::Connecting)
    }

    pub fn channel_badge(&self) -> DeviceChannelBadgeKind {
        super::helpers::resolve_device_channel_badge(self.channel, self.cloud_online)
    }
    pub fn lan_connect_state(&self) -> Option<DeviceConnectState> {
        self.lan.as_ref().map(|lan| lan.connect_state)
    }

    pub fn is_apple(&self) -> bool {
        self.platform_kind.is_apple()
    }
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
    pub online_devices: Vec<DeviceUiModel>,
    pub offline_devices: Vec<DeviceUiModel>,
    pub nearby_devices: Vec<NearbyDeviceViewModel>,
    pub blocked_devices: Vec<NearbyDeviceViewModel>,
    pub searching_nearby: bool,
    pub unverified_device: Option<DeviceUiModel>,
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
    pub(super) cancelled: Arc<AtomicBool>,
    pub(super) cancel_tx: Option<watch::Sender<bool>>,
    pub(super) task: Mutex<Option<tokio::task::JoinHandle<()>>>,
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
