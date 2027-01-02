use std::sync::Arc;

use crosspaste_ui_core as ui;

// MARK: - Devices & Pairing v3 FFI

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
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

impl From<ui::DevicePlatformKind> for DevicePlatformKind {
    fn from(kind: ui::DevicePlatformKind) -> Self {
        match kind {
            ui::DevicePlatformKind::Windows => Self::Windows,
            ui::DevicePlatformKind::Macos => Self::Macos,
            ui::DevicePlatformKind::Linux => Self::Linux,
            ui::DevicePlatformKind::Iphone => Self::Iphone,
            ui::DevicePlatformKind::IphoneDuo => Self::IphoneDuo,
            ui::DevicePlatformKind::Ipad => Self::Ipad,
            ui::DevicePlatformKind::Android => Self::Android,
            ui::DevicePlatformKind::Harmony => Self::Harmony,
            ui::DevicePlatformKind::ChromeExtension => Self::ChromeExtension,
            ui::DevicePlatformKind::Unknown => Self::Unknown,
        }
    }
}

impl From<DevicePlatformKind> for ui::DevicePlatformKind {
    fn from(kind: DevicePlatformKind) -> Self {
        match kind {
            DevicePlatformKind::Windows => Self::Windows,
            DevicePlatformKind::Macos => Self::Macos,
            DevicePlatformKind::Linux => Self::Linux,
            DevicePlatformKind::Iphone => Self::Iphone,
            DevicePlatformKind::IphoneDuo => Self::IphoneDuo,
            DevicePlatformKind::Ipad => Self::Ipad,
            DevicePlatformKind::Android => Self::Android,
            DevicePlatformKind::Harmony => Self::Harmony,
            DevicePlatformKind::ChromeExtension => Self::ChromeExtension,
            DevicePlatformKind::Unknown => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum DeviceConnectState {
    Connecting,
    Connected,
    Disconnected,
    Unmatched,
    Unverified,
    Incompatible,
}

impl From<ui::DeviceConnectState> for DeviceConnectState {
    fn from(state: ui::DeviceConnectState) -> Self {
        match state {
            ui::DeviceConnectState::Connecting => Self::Connecting,
            ui::DeviceConnectState::Connected => Self::Connected,
            ui::DeviceConnectState::Disconnected => Self::Disconnected,
            ui::DeviceConnectState::Unmatched => Self::Unmatched,
            ui::DeviceConnectState::Unverified => Self::Unverified,
            ui::DeviceConnectState::Incompatible => Self::Incompatible,
        }
    }
}

impl From<DeviceConnectState> for ui::DeviceConnectState {
    fn from(state: DeviceConnectState) -> Self {
        match state {
            DeviceConnectState::Connecting => Self::Connecting,
            DeviceConnectState::Connected => Self::Connected,
            DeviceConnectState::Disconnected => Self::Disconnected,
            DeviceConnectState::Unmatched => Self::Unmatched,
            DeviceConnectState::Unverified => Self::Unverified,
            DeviceConnectState::Incompatible => Self::Incompatible,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum DeviceVersionRelation {
    EqualTo,
    LowerThan,
    HigherThan,
}

impl From<ui::DeviceVersionRelation> for DeviceVersionRelation {
    fn from(rel: ui::DeviceVersionRelation) -> Self {
        match rel {
            ui::DeviceVersionRelation::EqualTo => Self::EqualTo,
            ui::DeviceVersionRelation::LowerThan => Self::LowerThan,
            ui::DeviceVersionRelation::HigherThan => Self::HigherThan,
        }
    }
}

impl From<DeviceVersionRelation> for ui::DeviceVersionRelation {
    fn from(rel: DeviceVersionRelation) -> Self {
        match rel {
            DeviceVersionRelation::EqualTo => Self::EqualTo,
            DeviceVersionRelation::LowerThan => Self::LowerThan,
            DeviceVersionRelation::HigherThan => Self::HigherThan,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CloudLinkState {
    Disconnected,
    Connecting,
    Connected,
}

impl From<ui::CloudLinkState> for CloudLinkState {
    fn from(state: ui::CloudLinkState) -> Self {
        match state {
            ui::CloudLinkState::Disconnected => Self::Disconnected,
            ui::CloudLinkState::Connecting => Self::Connecting,
            ui::CloudLinkState::Connected => Self::Connected,
        }
    }
}

impl From<CloudLinkState> for ui::CloudLinkState {
    fn from(state: CloudLinkState) -> Self {
        match state {
            CloudLinkState::Disconnected => Self::Disconnected,
            CloudLinkState::Connecting => Self::Connecting,
            CloudLinkState::Connected => Self::Connected,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum DeviceStatusTone {
    Success,
    Info,
    Primary,
    Warning,
    Error,
    Neutral,
}

impl From<ui::DeviceStatusTone> for DeviceStatusTone {
    fn from(tone: ui::DeviceStatusTone) -> Self {
        match tone {
            ui::DeviceStatusTone::Success => Self::Success,
            ui::DeviceStatusTone::Info => Self::Info,
            ui::DeviceStatusTone::Primary => Self::Primary,
            ui::DeviceStatusTone::Warning => Self::Warning,
            ui::DeviceStatusTone::Error => Self::Error,
            ui::DeviceStatusTone::Neutral => Self::Neutral,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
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

impl From<ui::DeviceStatusIcon> for DeviceStatusIcon {
    fn from(icon: ui::DeviceStatusIcon) -> Self {
        match icon {
            ui::DeviceStatusIcon::SyncAlt => Self::SyncAlt,
            ui::DeviceStatusIcon::ArrowForward => Self::ArrowForward,
            ui::DeviceStatusIcon::ArrowBack => Self::ArrowBack,
            ui::DeviceStatusIcon::Pause => Self::Pause,
            ui::DeviceStatusIcon::Autorenew => Self::Autorenew,
            ui::DeviceStatusIcon::LinkOff => Self::LinkOff,
            ui::DeviceStatusIcon::Cloud => Self::Cloud,
            ui::DeviceStatusIcon::Warning => Self::Warning,
            ui::DeviceStatusIcon::Shield => Self::Shield,
            ui::DeviceStatusIcon::Close => Self::Close,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DeviceStatusPresentation {
    pub platform_icon_tone: DeviceStatusTone,
    pub tag_tone: DeviceStatusTone,
    pub solid_fill: bool,
    pub icon: DeviceStatusIcon,
    pub label_key: String,
    pub tooltip_status_key: String,
    pub tooltip_channel_key: Option<String>,
}

impl From<ui::DeviceStatusPresentation> for DeviceStatusPresentation {
    fn from(p: ui::DeviceStatusPresentation) -> Self {
        Self {
            platform_icon_tone: p.platform_icon_tone.into(),
            tag_tone: p.tag_tone.into(),
            solid_fill: p.solid_fill,
            icon: p.icon.into(),
            label_key: p.label_key,
            tooltip_status_key: p.tooltip_status_key,
            tooltip_channel_key: p.tooltip_channel_key,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PairingRole {
    Initiator,
    Acceptor,
}

impl From<ui::PairingRole> for PairingRole {
    fn from(role: ui::PairingRole) -> Self {
        match role {
            ui::PairingRole::Initiator => Self::Initiator,
            ui::PairingRole::Acceptor => Self::Acceptor,
        }
    }
}

impl From<PairingRole> for ui::PairingRole {
    fn from(role: PairingRole) -> Self {
        match role {
            PairingRole::Initiator => Self::Initiator,
            PairingRole::Acceptor => Self::Acceptor,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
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

impl From<ui::PairingSessionState> for PairingSessionState {
    fn from(state: ui::PairingSessionState) -> Self {
        match state {
            ui::PairingSessionState::IntentReceived => Self::IntentReceived,
            ui::PairingSessionState::PinAvailable => Self::PinAvailable,
            ui::PairingSessionState::PakeNegotiating => Self::PakeNegotiating,
            ui::PairingSessionState::PeerConfirmed => Self::PeerConfirmed,
            ui::PairingSessionState::Committing => Self::Committing,
            ui::PairingSessionState::Trusted => Self::Trusted,
            ui::PairingSessionState::Rejected => Self::Rejected,
            ui::PairingSessionState::Cancelled => Self::Cancelled,
            ui::PairingSessionState::Expired => Self::Expired,
            ui::PairingSessionState::Failed => Self::Failed,
        }
    }
}

impl From<PairingSessionState> for ui::PairingSessionState {
    fn from(state: PairingSessionState) -> Self {
        match state {
            PairingSessionState::IntentReceived => Self::IntentReceived,
            PairingSessionState::PinAvailable => Self::PinAvailable,
            PairingSessionState::PakeNegotiating => Self::PakeNegotiating,
            PairingSessionState::PeerConfirmed => Self::PeerConfirmed,
            PairingSessionState::Committing => Self::Committing,
            PairingSessionState::Trusted => Self::Trusted,
            PairingSessionState::Rejected => Self::Rejected,
            PairingSessionState::Cancelled => Self::Cancelled,
            PairingSessionState::Expired => Self::Expired,
            PairingSessionState::Failed => Self::Failed,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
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
    pub cloud_entitled: bool,
    pub cloud_link_state: CloudLinkState,
    pub cloud_allow_send: bool,
    pub cloud_allow_receive: bool,
}

impl From<ui::LocalDeviceViewModel> for LocalDeviceViewModel {
    fn from(d: ui::LocalDeviceViewModel) -> Self {
        Self {
            app_instance_id: d.app_instance_id,
            device_name: d.device_name,
            user_name: d.user_name,
            app_version: d.app_version,
            device_id: d.device_id,
            platform_kind: d.platform_kind.into(),
            platform_display_name: d.platform_display_name,
            platform_version: d.platform_version,
            arch: d.arch,
            port: d.port,
            cloud_entitled: d.cloud_entitled,
            cloud_link_state: d.cloud_link_state.into(),
            cloud_allow_send: d.cloud_allow_send,
            cloud_allow_receive: d.cloud_allow_receive,
        }
    }
}

impl From<LocalDeviceViewModel> for ui::LocalDeviceViewModel {
    fn from(d: LocalDeviceViewModel) -> Self {
        Self {
            app_instance_id: d.app_instance_id,
            device_name: d.device_name,
            user_name: d.user_name,
            app_version: d.app_version,
            device_id: d.device_id,
            platform_kind: d.platform_kind.into(),
            platform_display_name: d.platform_display_name,
            platform_version: d.platform_version,
            arch: d.arch,
            port: d.port,
            cloud_entitled: d.cloud_entitled,
            cloud_link_state: d.cloud_link_state.into(),
            cloud_allow_send: d.cloud_allow_send,
            cloud_allow_receive: d.cloud_allow_receive,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum DeviceTransportChannel {
    Lan,
    Cloud,
    Dual,
}

impl From<ui::DeviceTransportChannel> for DeviceTransportChannel {
    fn from(channel: ui::DeviceTransportChannel) -> Self {
        match channel {
            ui::DeviceTransportChannel::Lan => Self::Lan,
            ui::DeviceTransportChannel::Cloud => Self::Cloud,
            ui::DeviceTransportChannel::Dual => Self::Dual,
        }
    }
}

impl From<DeviceTransportChannel> for ui::DeviceTransportChannel {
    fn from(channel: DeviceTransportChannel) -> Self {
        match channel {
            DeviceTransportChannel::Lan => Self::Lan,
            DeviceTransportChannel::Cloud => Self::Cloud,
            DeviceTransportChannel::Dual => Self::Dual,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum DeviceChannelBadgeKind {
    LanDirect,
    CloudOnline,
    CloudOffline,
    DualChannel,
}

impl From<ui::DeviceChannelBadgeKind> for DeviceChannelBadgeKind {
    fn from(badge: ui::DeviceChannelBadgeKind) -> Self {
        match badge {
            ui::DeviceChannelBadgeKind::LanDirect => Self::LanDirect,
            ui::DeviceChannelBadgeKind::CloudOnline => Self::CloudOnline,
            ui::DeviceChannelBadgeKind::CloudOffline => Self::CloudOffline,
            ui::DeviceChannelBadgeKind::DualChannel => Self::DualChannel,
        }
    }
}

impl From<DeviceChannelBadgeKind> for ui::DeviceChannelBadgeKind {
    fn from(badge: DeviceChannelBadgeKind) -> Self {
        match badge {
            DeviceChannelBadgeKind::LanDirect => Self::LanDirect,
            DeviceChannelBadgeKind::CloudOnline => Self::CloudOnline,
            DeviceChannelBadgeKind::CloudOffline => Self::CloudOffline,
            DeviceChannelBadgeKind::DualChannel => Self::DualChannel,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DeviceLanInfo {
    pub user_name: String,
    pub app_version: String,
    pub connect_host_address: Option<String>,
    pub port: u16,
    pub connect_state: DeviceConnectState,
    pub allow_send: bool,
    pub allow_receive: bool,
    pub version_relation: DeviceVersionRelation,
    pub is_legacy_transport: bool,
}

impl From<ui::DeviceLanInfo> for DeviceLanInfo {
    fn from(lan: ui::DeviceLanInfo) -> Self {
        Self {
            user_name: lan.user_name,
            app_version: lan.app_version,
            connect_host_address: lan.connect_host_address,
            port: lan.port,
            connect_state: lan.connect_state.into(),
            allow_send: lan.allow_send,
            allow_receive: lan.allow_receive,
            version_relation: lan.version_relation.into(),
            is_legacy_transport: lan.is_legacy_transport,
        }
    }
}

impl From<DeviceLanInfo> for ui::DeviceLanInfo {
    fn from(lan: DeviceLanInfo) -> Self {
        Self {
            user_name: lan.user_name,
            app_version: lan.app_version,
            connect_host_address: lan.connect_host_address,
            port: lan.port,
            connect_state: lan.connect_state.into(),
            allow_send: lan.allow_send,
            allow_receive: lan.allow_receive,
            version_relation: lan.version_relation.into(),
            is_legacy_transport: lan.is_legacy_transport,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DeviceCloudInfo {
    pub cloud_device_id: String,
    pub last_seen_at: i64,
    pub is_owner: bool,
    pub allow_receive: bool,
}

impl From<ui::DeviceCloudInfo> for DeviceCloudInfo {
    fn from(cloud: ui::DeviceCloudInfo) -> Self {
        Self {
            cloud_device_id: cloud.cloud_device_id,
            last_seen_at: cloud.last_seen_at,
            is_owner: cloud.is_owner,
            allow_receive: cloud.allow_receive,
        }
    }
}

impl From<DeviceCloudInfo> for ui::DeviceCloudInfo {
    fn from(cloud: DeviceCloudInfo) -> Self {
        Self {
            cloud_device_id: cloud.cloud_device_id,
            last_seen_at: cloud.last_seen_at,
            is_owner: cloud.is_owner,
            allow_receive: cloud.allow_receive,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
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
    pub allow_send: bool,
    pub allow_receive: bool,
    pub lan: Option<DeviceLanInfo>,
    pub cloud: Option<DeviceCloudInfo>,
}

impl From<ui::DeviceUiModel> for DeviceUiModel {
    fn from(d: ui::DeviceUiModel) -> Self {
        Self {
            app_instance_id: d.app_instance_id,
            device_id: d.device_id,
            device_name: d.device_name,
            note_name: d.note_name,
            display_name: d.display_name,
            platform_kind: d.platform_kind.into(),
            platform_display_name: d.platform_display_name,
            platform_version: d.platform_version,
            arch: d.arch,
            channel: d.channel.into(),
            online: d.online,
            lan_online: d.lan_online,
            cloud_online: d.cloud_online,
            allow_send: d.allow_send,
            allow_receive: d.allow_receive,
            lan: d.lan.map(Into::into),
            cloud: d.cloud.map(Into::into),
        }
    }
}

impl From<DeviceUiModel> for ui::DeviceUiModel {
    fn from(d: DeviceUiModel) -> Self {
        Self {
            app_instance_id: d.app_instance_id,
            device_id: d.device_id,
            device_name: d.device_name,
            note_name: d.note_name,
            display_name: d.display_name,
            platform_kind: d.platform_kind.into(),
            platform_display_name: d.platform_display_name,
            platform_version: d.platform_version,
            arch: d.arch,
            channel: d.channel.into(),
            online: d.online,
            lan_online: d.lan_online,
            cloud_online: d.cloud_online,
            allow_send: d.allow_send,
            allow_receive: d.allow_receive,
            lan: d.lan.map(Into::into),
            cloud: d.cloud.map(Into::into),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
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

impl From<ui::NearbyDeviceViewModel> for NearbyDeviceViewModel {
    fn from(d: ui::NearbyDeviceViewModel) -> Self {
        Self {
            app_instance_id: d.app_instance_id,
            device_id: d.device_id,
            device_name: d.device_name,
            user_name: d.user_name,
            app_version: d.app_version,
            platform_kind: d.platform_kind.into(),
            platform_display_name: d.platform_display_name,
            platform_version: d.platform_version,
            arch: d.arch,
            host_addresses: d.host_addresses,
            port: d.port,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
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

impl From<ui::PairingSessionViewModel> for PairingSessionViewModel {
    fn from(s: ui::PairingSessionViewModel) -> Self {
        Self {
            session_id: s.session_id,
            role: s.role.into(),
            peer_display_name: s.peer_display_name,
            peer_app_instance_id: s.peer_app_instance_id,
            peer_key_fingerprint_display: s.peer_key_fingerprint_display,
            pin: s.pin,
            pin_expires_at: s.pin_expires_at,
            token_generation: s.token_generation,
            state: s.state.into(),
            created_at: s.created_at,
        }
    }
}

impl From<PairingSessionViewModel> for ui::PairingSessionViewModel {
    fn from(s: PairingSessionViewModel) -> Self {
        Self {
            session_id: s.session_id,
            role: s.role.into(),
            peer_display_name: s.peer_display_name,
            peer_app_instance_id: s.peer_app_instance_id,
            peer_key_fingerprint_display: s.peer_key_fingerprint_display,
            pin: s.pin,
            pin_expires_at: s.pin_expires_at,
            token_generation: s.token_generation,
            state: s.state.into(),
            created_at: s.created_at,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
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
    pub acceptance_open_until: i64,
    pub acceptance_locked: bool,
    pub show_pairing_code_seq: u64,
    pub qr_code_payload: Option<String>,
    pub qr_code_expires_at: i64,
}

impl From<ui::DevicesSnapshot> for DevicesSnapshot {
    fn from(s: ui::DevicesSnapshot) -> Self {
        Self {
            revision: s.revision,
            local_device: s.local_device.into(),
            online_devices: s.online_devices.into_iter().map(Into::into).collect(),
            offline_devices: s.offline_devices.into_iter().map(Into::into).collect(),
            nearby_devices: s.nearby_devices.into_iter().map(Into::into).collect(),
            blocked_devices: s.blocked_devices.into_iter().map(Into::into).collect(),
            searching_nearby: s.searching_nearby,
            unverified_device: s.unverified_device.map(Into::into),
            pairing_sessions: s.pairing_sessions.into_iter().map(Into::into).collect(),
            acceptance_open_until: s.acceptance_open_until,
            acceptance_locked: s.acceptance_locked,
            show_pairing_code_seq: s.show_pairing_code_seq,
            qr_code_payload: s.qr_code_payload,
            qr_code_expires_at: s.qr_code_expires_at,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum AddDeviceOutcome {
    Added,
    NotDiscoverable,
    Unreachable,
}

impl From<ui::AddDeviceOutcome> for AddDeviceOutcome {
    fn from(outcome: ui::AddDeviceOutcome) -> Self {
        match outcome {
            ui::AddDeviceOutcome::Added => Self::Added,
            ui::AddDeviceOutcome::NotDiscoverable => Self::NotDiscoverable,
            ui::AddDeviceOutcome::Unreachable => Self::Unreachable,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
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

impl From<ui::PairingV3UiError> for PairingV3UiError {
    fn from(err: ui::PairingV3UiError) -> Self {
        match err {
            ui::PairingV3UiError::PinExpired => Self::PinExpired,
            ui::PairingV3UiError::IncorrectPin => Self::IncorrectPin,
            ui::PairingV3UiError::NetworkFailure => Self::NetworkFailure,
            ui::PairingV3UiError::NotAccepting => Self::NotAccepting,
            ui::PairingV3UiError::Rejected => Self::Rejected,
            ui::PairingV3UiError::Cancelled => Self::Cancelled,
            ui::PairingV3UiError::SessionExpired => Self::SessionExpired,
            ui::PairingV3UiError::RateLimited => Self::RateLimited,
            ui::PairingV3UiError::CapacityExceeded => Self::CapacityExceeded,
            ui::PairingV3UiError::Unsupported => Self::Unsupported,
            ui::PairingV3UiError::IdentityInvalid => Self::IdentityInvalid,
            ui::PairingV3UiError::Failed => Self::Failed,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PairingV3Recovery {
    None,
    RetryStart,
    RefreshOffer,
    RetryCommit,
    Restart,
}

impl From<ui::PairingV3Recovery> for PairingV3Recovery {
    fn from(r: ui::PairingV3Recovery) -> Self {
        match r {
            ui::PairingV3Recovery::None => Self::None,
            ui::PairingV3Recovery::RetryStart => Self::RetryStart,
            ui::PairingV3Recovery::RefreshOffer => Self::RefreshOffer,
            ui::PairingV3Recovery::RetryCommit => Self::RetryCommit,
            ui::PairingV3Recovery::Restart => Self::Restart,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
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

impl From<ui::PairingV3UiResult> for PairingV3UiResult {
    fn from(r: ui::PairingV3UiResult) -> Self {
        match r {
            ui::PairingV3UiResult::SessionReady {
                session_id,
                token_generation,
                pin_expires_at,
                peer_key_fingerprint_display,
            } => Self::SessionReady {
                session_id,
                token_generation,
                pin_expires_at,
                peer_key_fingerprint_display,
            },
            ui::PairingV3UiResult::Paired => Self::Paired,
            ui::PairingV3UiResult::Error { reason, recovery } => Self::Error {
                reason: reason.into(),
                recovery: recovery.into(),
            },
        }
    }
}

#[uniffi::export(with_foreign)]
pub trait DevicesListener: Send + Sync {
    fn on_devices_changed(&self, snapshot: DevicesSnapshot);
}

pub(crate) struct DevicesListenerBridge {
    pub(crate) foreign: Arc<dyn DevicesListener>,
}

impl ui::DevicesListener for DevicesListenerBridge {
    fn on_devices_changed(&self, snapshot: ui::DevicesSnapshot) {
        self.foreign.on_devices_changed(snapshot.into());
    }
}

#[derive(uniffi::Object)]
pub struct DevicesSubscriptionHandle {
    pub(crate) inner: ui::DevicesSubscriptionHandle,
}

#[uniffi::export]
impl DevicesSubscriptionHandle {
    pub fn cancel(&self) {
        self.inner.cancel();
    }
}

// MARK: - Pairing Token Card Logic, QR Metrics & Device Input Validation

#[uniffi::export]
pub fn is_pairing_session_self_dismissing(state: PairingSessionState) -> bool {
    ui::is_pairing_session_self_dismissing(state.into())
}

#[uniffi::export]
pub fn acceptor_pairing_sessions(
    sessions: Vec<PairingSessionViewModel>,
) -> Vec<PairingSessionViewModel> {
    let core_sessions: Vec<ui::PairingSessionViewModel> =
        sessions.into_iter().map(Into::into).collect();
    ui::acceptor_pairing_sessions(&core_sessions)
        .into_iter()
        .map(Into::into)
        .collect()
}

#[uniffi::export]
pub fn visible_token_card_sessions(
    sessions: Vec<PairingSessionViewModel>,
) -> Vec<PairingSessionViewModel> {
    let core_sessions: Vec<ui::PairingSessionViewModel> =
        sessions.into_iter().map(Into::into).collect();
    ui::visible_token_card_sessions(&core_sessions)
        .into_iter()
        .map(Into::into)
        .collect()
}

#[uniffi::export]
pub fn self_dismissing_session_ids(sessions: Vec<PairingSessionViewModel>) -> Vec<String> {
    let core_sessions: Vec<ui::PairingSessionViewModel> =
        sessions.into_iter().map(Into::into).collect();
    ui::self_dismissing_session_ids(&core_sessions)
}

#[uniffi::export]
pub fn latest_initiator_session(
    sessions: Vec<PairingSessionViewModel>,
    peer_app_instance_id: String,
) -> Option<PairingSessionViewModel> {
    let core_sessions: Vec<ui::PairingSessionViewModel> =
        sessions.into_iter().map(Into::into).collect();
    ui::latest_initiator_session(&core_sessions, &peer_app_instance_id).map(Into::into)
}

#[uniffi::export]
pub fn latest_active_initiator_session(
    sessions: Vec<PairingSessionViewModel>,
    peer_app_instance_id: String,
) -> Option<PairingSessionViewModel> {
    let core_sessions: Vec<ui::PairingSessionViewModel> =
        sessions.into_iter().map(Into::into).collect();
    ui::latest_active_initiator_session(&core_sessions, &peer_app_instance_id).map(Into::into)
}

#[uniffi::export]
pub fn pairing_seconds_until(expires_at_ms: i64, now_epoch_ms: i64) -> i64 {
    ui::pairing_seconds_until(expires_at_ms, now_epoch_ms)
}

#[uniffi::export]
pub fn pairing_pin_progress(seconds_remaining: i64, lifetime_seconds: f64) -> f64 {
    ui::pairing_pin_progress(seconds_remaining, lifetime_seconds)
}

#[uniffi::export]
pub fn pairing_qr_display_size(available_width: f64) -> f64 {
    ui::pairing_qr_display_size(available_width)
}

#[uniffi::export]
pub fn pairing_qr_seconds_remaining(expires_at_ms: i64, now_epoch_ms: i64) -> i64 {
    ui::pairing_qr_seconds_remaining(expires_at_ms, now_epoch_ms)
}

#[uniffi::export]
pub fn format_ip_input(raw: String) -> String {
    ui::format_ip_input(&raw)
}

#[uniffi::export]
pub fn sanitize_host_input(raw: String) -> String {
    ui::sanitize_host_input(&raw)
}

#[uniffi::export]
pub fn sanitize_port_input(raw: String) -> String {
    ui::sanitize_port_input(&raw)
}

#[uniffi::export]
pub fn sanitize_pin_input(raw: String) -> String {
    ui::sanitize_pin_input(&raw)
}

#[uniffi::export]
pub fn parse_valid_port(raw: String) -> Option<u16> {
    ui::parse_valid_port(&raw)
}

#[uniffi::export]
pub fn is_valid_ipv4(raw: String) -> bool {
    ui::is_valid_ipv4(&raw)
}

#[uniffi::export]
pub fn is_valid_hostname(raw: String) -> bool {
    ui::is_valid_hostname(&raw)
}

#[uniffi::export]
pub fn is_valid_host(raw: String) -> bool {
    ui::is_valid_host(&raw)
}

#[uniffi::export]
pub fn normalize_host(raw: String) -> String {
    ui::normalize_host(&raw)
}

#[uniffi::export]
pub fn is_valid_port(raw: String) -> bool {
    ui::is_valid_port(&raw)
}

#[uniffi::export]
pub fn is_valid_add_device_input(ip: String, port: String) -> bool {
    ui::is_valid_add_device_input(&ip, &port)
}

#[uniffi::export]
pub fn resolve_device_channel_badge(
    channel: DeviceTransportChannel,
    cloud_online: bool,
) -> DeviceChannelBadgeKind {
    ui::resolve_device_channel_badge(channel.into(), cloud_online).into()
}

#[uniffi::export]
pub fn device_channel_badge_i18n_key(badge: DeviceChannelBadgeKind) -> String {
    ui::device_channel_badge_i18n_key(badge.into()).to_owned()
}

#[uniffi::export]
pub fn resolve_device_preferred_channel_detail_i18n_key(device: DeviceUiModel) -> String {
    ui::resolve_device_preferred_channel_detail_i18n_key(&device.into()).to_owned()
}

#[uniffi::export]
pub fn resolve_peer_status_presentation(
    device: DeviceUiModel,
    connecting: bool,
    local_cloud_allow_send: bool,
    local_cloud_allow_receive: bool,
) -> DeviceStatusPresentation {
    ui::resolve_peer_status_presentation(
        &device.into(),
        connecting,
        local_cloud_allow_send,
        local_cloud_allow_receive,
    )
    .into()
}

#[uniffi::export]
pub fn resolve_local_cloud_status_presentation(
    local: LocalDeviceViewModel,
) -> Option<DeviceStatusPresentation> {
    ui::resolve_local_cloud_status_presentation(&local.into()).map(Into::into)
}
