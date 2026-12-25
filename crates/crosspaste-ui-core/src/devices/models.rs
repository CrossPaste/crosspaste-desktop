//! View models, state enums, pairing results, and subscription handle types for Devices.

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
