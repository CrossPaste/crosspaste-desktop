//! Initiator/acceptor pairing driver and nearby-device management for `/cli/pair/*` and
//! `/cli/devices/*/block` (ported from Kotlin `CliPairingService.kt`).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use crosspaste_core::dto::pairing_v3::PairingV3ErrorCode;
use crosspaste_core::dto::sync::SyncInfo;
use crosspaste_core::time::now_epoch_millis;
use crosspaste_crypto::pairing::PakeRole;
use crosspaste_storage::sync::{SyncRuntimeInfo, sync_state};
use tokio::sync::Mutex;
use tracing::{info, warn};
use uuid::Uuid;

use crate::config::ConfigManager;
use crate::device::{is_same_app_instance_id, is_self_sync_info};
use crate::net::HostAndPort;
use crate::net::client_api::sync::SyncClientApi;
use crate::net::manual_add::{
    ManualAddFetchOutcome, fetch_and_prepare_manual_add, parse_manual_address,
};
use crate::net::mdns::MdnsDiscovery;
use crate::pairing::acceptance_window::{DEFAULT_WINDOW_DURATION_MILLIS, WindowOpenSource};
use crate::pairing::protocol_service::{
    PairingProtocolV3Service, PairingV3PinResult, PairingV3RefreshResult, PairingV3StartResult,
};
use crate::pairing::session_state::PairingSessionState;
use crate::sync::sync_manager::{
    ManualPairedOutcome, ManualPairedTargetMode, SyncManager, UpsertUnpairedOutcome,
};

use super::api::{
    CliDeviceAddResultDto, CliNearbyDeviceDto, CliPairRequestDto, CliPairSessionDto,
    CliPairSubmitResultDto, CliPairTokenDto, CliTokenArm, pair_credential,
};

const SESSION_TTL_MILLIS: i64 = 10 * 60 * 1000;
const RESOLVE_TIMEOUT: Duration = Duration::from_secs(15);
const ADD_RESOLVE_TIMEOUT: Duration = Duration::from_secs(5);
const TRUST_TIMEOUT: Duration = Duration::from_secs(30);
const RECOVERY_TIMEOUT: Duration = Duration::from_secs(10);
const SCAN_START_TIMEOUT: Duration = Duration::from_secs(2);
const SCAN_FINISH_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum V3Action {
    SubmitPin,
    RefreshOffer,
    RetryCommit,
    Restart,
}

#[derive(Clone)]
struct PairSession {
    session_id: String,
    app_instance_id: String,
    device_name: String,
    v3_session_id: String,
    target: HostAndPort,
    created_at: i64,
    next_action: V3Action,
    operation_mutex: Arc<Mutex<()>>,
}

pub enum InitiateOutcome {
    Started(CliPairSessionDto),
    InvalidRequest(String),
    DeviceNotFound(String),
    AlreadyPaired(String),
    UnsupportedPeer(String),
    NotDiscoverable(String),
    Unavailable(String),
}

pub enum AddDeviceOutcome {
    Added(CliDeviceAddResultDto),
    InvalidAddress(String),
    SelfDevice(String),
    NotDiscoverable(String),
    IdentityMismatch(String),
    Unreachable(String),
    Error(String),
}

pub enum SubmitOutcome {
    Completed(CliPairSubmitResultDto),
    SessionNotFound,
    InvalidCode,
}

pub enum BlockOutcome {
    Blocked(String),
    AlreadyPaired(String),
    NotFound(String),
    Error(String),
}

pub struct CliPairingService {
    local_app_instance_id: String,
    config_manager: Arc<ConfigManager>,
    discovery: Option<Arc<MdnsDiscovery>>,
    pairing_v3: Arc<PairingProtocolV3Service>,
    sync_client_api: Arc<SyncClientApi>,
    sync_manager: Arc<SyncManager>,
    sessions: Arc<std::sync::Mutex<HashMap<String, PairSession>>>,
    initiate_lock: Arc<Mutex<()>>,
}

impl CliPairingService {
    pub fn new(
        local_app_instance_id: String,
        config_manager: Arc<ConfigManager>,
        discovery: Option<Arc<MdnsDiscovery>>,
        pairing_v3: Arc<PairingProtocolV3Service>,
        sync_client_api: Arc<SyncClientApi>,
        sync_manager: Arc<SyncManager>,
    ) -> Self {
        Self {
            local_app_instance_id,
            config_manager,
            discovery,
            pairing_v3,
            sync_client_api,
            sync_manager,
            sessions: Arc::new(std::sync::Mutex::new(HashMap::new())),
            initiate_lock: Arc::new(Mutex::new(())),
        }
    }

    pub async fn nearby_devices(&self, refresh: bool) -> Vec<CliNearbyDeviceDto> {
        if refresh && let Some(discovery) = &self.discovery {
            let mut searching = discovery.subscribe_searching();
            discovery.refresh_all();
            let _ = tokio::time::timeout(SCAN_START_TIMEOUT, searching.wait_for(|v| *v)).await;
            let _ = tokio::time::timeout(SCAN_FINISH_TIMEOUT, searching.wait_for(|v| !*v)).await;
        }
        self.visible_nearby_sync_infos()
            .into_iter()
            .map(sync_info_to_nearby_dto)
            .collect()
    }

    pub fn block_device(&self, app_instance_id: &str) -> BlockOutcome {
        if is_same_app_instance_id(&self.local_app_instance_id, app_instance_id) {
            return BlockOutcome::NotFound(format!(
                "Device {app_instance_id} is this device and cannot be blocked."
            ));
        }
        if self.find_runtime_info(app_instance_id).is_some() {
            return BlockOutcome::AlreadyPaired(format!(
                "Device {app_instance_id} is paired; remove it before blocking."
            ));
        }
        let Some(sync_info) = self
            .visible_nearby_sync_infos()
            .into_iter()
            .find(|info| info.app_info.app_instance_id == app_instance_id)
        else {
            return BlockOutcome::NotFound(format!(
                "Device {app_instance_id} is not in the nearby list."
            ));
        };
        let display_name = sync_info.endpoint_info.device_name.clone();
        let instance_id = sync_info.app_info.app_instance_id.clone();

        if let Err(error) = self.config_manager.update(|cfg| {
            if !cfg
                .sync
                .blacklist
                .iter()
                .any(|item| item.app_info.app_instance_id == app_instance_id)
            {
                cfg.sync.blacklist.push(sync_info.into());
            }
        }) {
            return BlockOutcome::Error(error.to_string());
        }
        BlockOutcome::Blocked(format!("Blocked {display_name} ({instance_id})."))
    }

    pub fn unblock_device(&self, app_instance_id: &str) -> Result<bool, String> {
        let mut removed = false;
        self.config_manager
            .update(|cfg| {
                let before = cfg.sync.blacklist.len();
                cfg.sync
                    .blacklist
                    .retain(|item| item.app_info.app_instance_id != app_instance_id);
                removed = cfg.sync.blacklist.len() != before;
            })
            .map_err(|e| e.to_string())?;
        Ok(removed)
    }

    /// Acceptor-side snapshot of active v3 pairing PINs currently awaiting entry.
    pub fn pairing_token(&self) -> CliPairTokenDto {
        let ui_sessions = self
            .pairing_v3
            .session_store()
            .subscribe_ui_sessions()
            .borrow()
            .clone();
        let requests = ui_sessions
            .into_iter()
            .filter_map(|session| {
                let pin = session.pin?;
                if session.role != PakeRole::Acceptor
                    || session.state != PairingSessionState::PinAvailable
                {
                    return None;
                }
                let device_name = if !session.peer_display_name.trim().is_empty() {
                    Some(session.peer_display_name)
                } else {
                    self.resolve_device_name(&session.peer_app_instance_id)
                };
                Some(CliPairRequestDto {
                    app_instance_id: session.peer_app_instance_id,
                    device_name,
                    token: pin,
                    credential_type: pair_credential::V3_PIN.to_owned(),
                    pin_expires_at: Some(session.pin_expires_at),
                    token_generation: Some(session.token_generation),
                })
            })
            .collect();
        CliPairTokenDto { requests }
    }

    pub fn arm_acceptance_window(&self, arm: CliTokenArm) {
        let window = self.pairing_v3.acceptance_window();
        match arm {
            CliTokenArm::Start => {
                window.open(WindowOpenSource::Local, DEFAULT_WINDOW_DURATION_MILLIS);
            }
            CliTokenArm::Renew => {
                window.extend(DEFAULT_WINDOW_DURATION_MILLIS);
            }
        }
    }

    /// Manually adds or updates a peer by `<host>[:port]` (IPv4 or hostname, defaulting to
    /// [`crate::config::DEFAULT_PORT`]) via `GET /sync/syncInfo` and persists it into
    /// `SyncManager` so it can be paired or reconnected without mDNS.
    pub async fn add_device_manually(&self, address: &str) -> AddDeviceOutcome {
        let target = match parse_manual_address(address) {
            Ok(target) => target,
            Err(err) => return AddDeviceOutcome::InvalidAddress(err),
        };
        let local_device_id = self.sync_manager.local_device_id();
        let effective_sync_info = match fetch_and_prepare_manual_add(
            &self.sync_client_api,
            &self.local_app_instance_id,
            &local_device_id,
            &target,
        )
        .await
        {
            ManualAddFetchOutcome::Ready(info) => *info,
            ManualAddFetchOutcome::SelfDevice => {
                return AddDeviceOutcome::SelfDevice("Cannot add this device itself.".into());
            }
            ManualAddFetchOutcome::NotDiscoverable => {
                return AddDeviceOutcome::NotDiscoverable(not_discoverable_message(&target));
            }
            ManualAddFetchOutcome::Unreachable => {
                return AddDeviceOutcome::Unreachable(unreachable_message(&target));
            }
        };

        let peer_id = effective_sync_info.app_info.app_instance_id.clone();
        let mut rx = self.sync_manager.subscribe_real_time_sync_runtime_infos();
        rx.borrow_and_update();

        // Suppress unsolicited GUI auto-verification modals while the user/script drives device
        // setup from the CLI; desktop users can still click Verify explicitly on the Devices page.
        self.sync_manager.ignore_verify(&peer_id);

        let upsert = self
            .sync_manager
            .upsert_unpaired_sync_info(&effective_sync_info)
            .await;

        let resolved = match upsert {
            UpsertUnpairedOutcome::Inserted | UpsertUnpairedOutcome::UpdatedUnverified => self
                .await_pairable_state_after(rx, &peer_id, Some(&target), ADD_RESOLVE_TIMEOUT)
                .await
                .or_else(|| self.find_runtime_info(&peer_id)),
            UpsertUnpairedOutcome::AlreadyPaired => {
                match self
                    .sync_manager
                    .reconcile_paired_manual_endpoint(
                        &effective_sync_info,
                        &target,
                        ManualPairedTargetMode::AddOrReconnect,
                    )
                    .await
                {
                    ManualPairedOutcome::AuthenticatedConnected
                    | ManualPairedOutcome::AlreadyConnected
                    | ManualPairedOutcome::ProvisionalRepairReady => {
                        let immediate = self
                            .sync_manager
                            .get_sync_handler(&peer_id)
                            .map(|handler| handler.current_sync_runtime_info())
                            .or_else(|| self.find_runtime_info(&peer_id));
                        match immediate {
                            Some(info) => Some(info),
                            None => await_pairable_state_on_rx(
                                rx,
                                &self.sync_manager,
                                &peer_id,
                                None,
                                false,
                                Duration::from_secs(2),
                            )
                            .await
                            .or_else(|| self.find_runtime_info(&peer_id)),
                        }
                    }
                    ManualPairedOutcome::AuthenticationFailed => {
                        return AddDeviceOutcome::IdentityMismatch(format!(
                            "Endpoint {target} did not authenticate as paired device '{peer_id}'; existing pairing was preserved. If the device was reinstalled, run 'crosspaste pair --address {target}' to re-pair."
                        ));
                    }
                    ManualPairedOutcome::Skipped => {
                        return AddDeviceOutcome::Error(
                            "Device removal is currently in progress; retry in a moment.".into(),
                        );
                    }
                }
            }
            UpsertUnpairedOutcome::Skipped => {
                return AddDeviceOutcome::Error(
                    "Device removal is currently in progress; retry in a moment.".into(),
                );
            }
        };

        let display_name = resolved
            .as_ref()
            .and_then(|info| {
                info.note_name
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .or(Some(info.device_name.as_str()))
            })
            .unwrap_or(&effective_sync_info.endpoint_info.device_name)
            .to_owned();
        let connect_state = resolved
            .as_ref()
            .map(|info| info.connect_state)
            .unwrap_or(sync_state::DISCONNECTED);
        let provisional_endpoint = (connect_state == sync_state::UNVERIFIED)
            .then(|| self.sync_manager.provisional_unverified_endpoint(&peer_id))
            .flatten();
        let host = provisional_endpoint
            .as_ref()
            .map(|ep| ep.host.clone())
            .or_else(|| {
                resolved
                    .as_ref()
                    .and_then(|info| info.connect_host_address.clone())
                    .filter(|h| !h.is_empty())
            })
            .unwrap_or_else(|| target.host.clone());
        let port = provisional_endpoint
            .as_ref()
            .map(|ep| i32::from(ep.port))
            .or_else(|| resolved.as_ref().map(|info| info.port).filter(|&p| p > 0))
            .unwrap_or_else(|| i32::from(target.port));
        let already_paired = upsert == UpsertUnpairedOutcome::AlreadyPaired
            && connect_state != sync_state::UNVERIFIED;
        let message = if already_paired {
            format!(
                "Updated address for paired device '{display_name}' ({peer_id}) at {host}:{port} ({}).",
                connect_state_name(connect_state)
            )
        } else {
            format!(
                "Added '{display_name}' ({peer_id}) at {host}:{port}. Run 'crosspaste pair --target {peer_id}' to pair."
            )
        };

        AddDeviceOutcome::Added(CliDeviceAddResultDto {
            app_instance_id: peer_id,
            device_name: display_name,
            platform: effective_sync_info.endpoint_info.platform.name,
            app_version: effective_sync_info.app_info.app_version,
            host,
            port,
            connect_state,
            already_paired,
            message,
        })
    }

    /// Initiates Pairing v3 directly against a manually supplied `<host>[:port]` address
    /// without requiring mDNS discovery.
    pub async fn initiate_by_address(&self, address: &str) -> InitiateOutcome {
        let target = match parse_manual_address(address) {
            Ok(target) => target,
            Err(err) => return InitiateOutcome::InvalidRequest(err),
        };
        let local_device_id = self.sync_manager.local_device_id();
        let effective_sync_info = match fetch_and_prepare_manual_add(
            &self.sync_client_api,
            &self.local_app_instance_id,
            &local_device_id,
            &target,
        )
        .await
        {
            ManualAddFetchOutcome::Ready(info) => *info,
            ManualAddFetchOutcome::SelfDevice => {
                return InitiateOutcome::InvalidRequest(
                    "Cannot pair with this device itself.".into(),
                );
            }
            ManualAddFetchOutcome::NotDiscoverable => {
                return InitiateOutcome::NotDiscoverable(not_discoverable_message(&target));
            }
            ManualAddFetchOutcome::Unreachable => {
                return InitiateOutcome::Unavailable(unreachable_message(&target));
            }
        };

        let advertised_pairing_version = effective_sync_info.app_info.pairing_version;
        if advertised_pairing_version.is_some_and(|v| v < 3) {
            return InitiateOutcome::UnsupportedPeer(
                "The device does not support pairing v3; update CrossPaste on it first.".into(),
            );
        }

        let peer_id = effective_sync_info.app_info.app_instance_id.clone();
        let _guard = self.initiate_lock.lock().await;
        self.evict_expired_sessions();
        self.cancel_superseded_sessions(&peer_id).await;

        if self
            .find_runtime_info(&peer_id)
            .is_some_and(|info| info.connect_state == sync_state::CONNECTED)
        {
            return InitiateOutcome::AlreadyPaired("Device is already paired.".into());
        }

        // The CLI owns this pairing flow: suppress automatic GUI Unverified modals before writing
        // the peer row so a running desktop shell never spawns a competing `start_pairing` session.
        self.sync_manager.ignore_verify(&peer_id);

        let mut rx = self.sync_manager.subscribe_real_time_sync_runtime_infos();
        rx.borrow_and_update();

        let resolved = match self
            .sync_manager
            .upsert_unpaired_sync_info(&effective_sync_info)
            .await
        {
            UpsertUnpairedOutcome::Inserted | UpsertUnpairedOutcome::UpdatedUnverified => {
                self.await_pairable_state_after(rx, &peer_id, Some(&target), RESOLVE_TIMEOUT)
                    .await
            }
            UpsertUnpairedOutcome::AlreadyPaired => {
                match self
                    .sync_manager
                    .reconcile_paired_manual_endpoint(
                        &effective_sync_info,
                        &target,
                        ManualPairedTargetMode::ExplicitRepair,
                    )
                    .await
                {
                    ManualPairedOutcome::AuthenticatedConnected
                    | ManualPairedOutcome::AlreadyConnected => {
                        return InitiateOutcome::AlreadyPaired("Device is already paired.".into());
                    }
                    ManualPairedOutcome::ProvisionalRepairReady => {
                        let immediate = self
                            .sync_manager
                            .get_sync_handler(&peer_id)
                            .map(|handler| handler.current_sync_runtime_info())
                            .filter(|info| info.connect_state == sync_state::UNVERIFIED)
                            .or_else(|| {
                                self.find_runtime_info(&peer_id)
                                    .filter(|info| info.connect_state == sync_state::UNVERIFIED)
                            });
                        match immediate {
                            Some(info) => Some(info),
                            None => self.await_pairable_state(&peer_id).await,
                        }
                    }
                    ManualPairedOutcome::AuthenticationFailed => {
                        return InitiateOutcome::Unavailable(format!(
                            "Could not verify device identity at {target}; existing pairing was preserved."
                        ));
                    }
                    ManualPairedOutcome::Skipped => {
                        return InitiateOutcome::Unavailable(
                            "Device removal is currently in progress; retry in a moment.".into(),
                        );
                    }
                }
            }
            UpsertUnpairedOutcome::Skipped => {
                return InitiateOutcome::Unavailable(
                    "Device removal is currently in progress; retry in a moment.".into(),
                );
            }
        };

        let Some(resolved) = resolved else {
            return InitiateOutcome::Unavailable(format!(
                "Device did not become reachable within {}s.",
                RESOLVE_TIMEOUT.as_secs()
            ));
        };

        self.start_v3_session_for_resolved(
            &peer_id,
            resolved,
            advertised_pairing_version,
            Some(target),
        )
        .await
    }

    pub async fn initiate(&self, app_instance_id: &str) -> InitiateOutcome {
        if is_same_app_instance_id(&self.local_app_instance_id, app_instance_id) {
            return InitiateOutcome::DeviceNotFound("Cannot pair with this device itself.".into());
        }
        let _guard = self.initiate_lock.lock().await;
        self.evict_expired_sessions();
        self.cancel_superseded_sessions(app_instance_id).await;

        let nearby = self
            .visible_nearby_sync_infos()
            .into_iter()
            .find(|info| info.app_info.app_instance_id == app_instance_id);
        let existing = self.find_runtime_info(app_instance_id);

        if let Some(info) = &existing
            && info.connect_state == sync_state::CONNECTED
        {
            return InitiateOutcome::AlreadyPaired("Device is already paired.".into());
        }

        let advertised_pairing_version = nearby.as_ref().and_then(|n| n.app_info.pairing_version);

        if nearby.is_none() && existing.is_none() {
            return InitiateOutcome::DeviceNotFound(format!(
                "Device '{app_instance_id}' was not found nearby. Make sure CrossPaste is running on it and both are on the same network."
            ));
        }

        // The CLI owns this pairing flow: suppress automatic GUI Unverified modals so a
        // running desktop shell does not spawn a competing `start_pairing` session and cancel
        // the CLI session on the remote acceptor.
        self.sync_manager.ignore_verify(app_instance_id);

        if let Some(nearby_info) = nearby {
            self.sync_manager
                .upsert_unpaired_sync_info(&nearby_info)
                .await;
        } else {
            self.sync_manager
                .refresh(&[app_instance_id.to_owned()])
                .await;
        }

        let Some(resolved) = self.await_pairable_state(app_instance_id).await else {
            return InitiateOutcome::Unavailable(format!(
                "Device did not become reachable within {}s.",
                RESOLVE_TIMEOUT.as_secs()
            ));
        };

        self.start_v3_session_for_resolved(
            app_instance_id,
            resolved,
            advertised_pairing_version,
            None,
        )
        .await
    }

    async fn cancel_superseded_sessions(&self, app_instance_id: &str) {
        let superseded: Vec<String> = {
            let map = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            map.values()
                .filter(|s| s.app_instance_id == app_instance_id)
                .map(|s| s.session_id.clone())
                .collect()
        };
        for old_id in superseded {
            self.cancel(&old_id).await;
        }
    }

    async fn start_v3_session_for_resolved(
        &self,
        app_instance_id: &str,
        resolved: SyncRuntimeInfo,
        advertised_pairing_version: Option<i32>,
        explicit_target: Option<HostAndPort>,
    ) -> InitiateOutcome {
        if resolved.connect_state == sync_state::CONNECTED {
            return InitiateOutcome::AlreadyPaired("Device is already paired.".into());
        }
        if resolved.connect_state != sync_state::UNVERIFIED {
            return InitiateOutcome::Unavailable(format!(
                "Device is in an unexpected state ({}); check it in the CrossPaste app and retry.",
                connect_state_name(resolved.connect_state)
            ));
        }

        let Some(target) = explicit_target
            .or_else(|| {
                self.sync_manager
                    .provisional_unverified_endpoint(app_instance_id)
            })
            .or_else(|| {
                let host = resolved
                    .connect_host_address
                    .as_deref()
                    .filter(|h| !h.is_empty())?;
                let port = u16::try_from(resolved.port).ok().filter(|&p| p > 0)?;
                Some(HostAndPort::new(host, port))
            })
        else {
            return InitiateOutcome::Unavailable(
                "Device did not report a reachable address; retry in a moment.".into(),
            );
        };

        if advertised_pairing_version.is_some_and(|v| v < 3) {
            return InitiateOutcome::UnsupportedPeer(
                "The device does not support pairing v3; update CrossPaste on it first.".into(),
            );
        }

        // Wake up acceptor UI / open remote acceptance window when permitted (best effort).
        let _ = self
            .sync_client_api
            .show_pairing_code_for_peer(&target, Some(app_instance_id), true)
            .await;

        let device_name = resolved
            .note_name
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&resolved.device_name)
            .to_owned();

        match self
            .pairing_v3
            .start_pairing(app_instance_id, &device_name, &target)
            .await
        {
            PairingV3StartResult::Started {
                session_id: v3_session_id,
                pin_expires_at,
                peer_key_fingerprint_display,
                ..
            } => {
                let cli_session_id = Uuid::new_v4().to_string();
                let entry = PairSession {
                    session_id: cli_session_id.clone(),
                    app_instance_id: app_instance_id.to_owned(),
                    device_name: device_name.clone(),
                    v3_session_id,
                    target,
                    created_at: now_epoch_millis(),
                    next_action: V3Action::SubmitPin,
                    operation_mutex: Arc::new(Mutex::new(())),
                };
                self.sessions
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(cli_session_id.clone(), entry);
                InitiateOutcome::Started(CliPairSessionDto {
                    session_id: cli_session_id,
                    app_instance_id: app_instance_id.to_owned(),
                    device_name,
                    credential_type: "V3_PIN".into(),
                    peer_fingerprint: Some(peer_key_fingerprint_display),
                    pin_expires_at: Some(pin_expires_at),
                })
            }
            PairingV3StartResult::Refused(code) => {
                if matches!(
                    code,
                    PairingV3ErrorCode::PairingVersionUnsupported
                        | PairingV3ErrorCode::PairingCiphersuiteUnsupported
                ) {
                    InitiateOutcome::UnsupportedPeer(describe_v3_error(code).into())
                } else {
                    InitiateOutcome::Unavailable(describe_v3_error(code).into())
                }
            }
            PairingV3StartResult::NetworkError(err) => {
                warn!(
                    ?err,
                    peer = app_instance_id,
                    "CLI pairing initiate network failure"
                );
                InitiateOutcome::Unavailable(
                    "Network failure while pairing; check the connection and try again.".into(),
                )
            }
        }
    }

    pub async fn submit(&self, session_id: &str, code: &str) -> SubmitOutcome {
        self.evict_expired_sessions();
        let Some(entry) = self
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(session_id)
            .cloned()
        else {
            return SubmitOutcome::SessionNotFound;
        };

        let _op_guard = entry.operation_mutex.lock().await;
        let Some(session) = self
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(session_id)
            .cloned()
        else {
            return SubmitOutcome::SessionNotFound;
        };

        if !is_six_digits(code) {
            return SubmitOutcome::InvalidCode;
        }

        match tokio::time::timeout(TRUST_TIMEOUT, self.submit_v3_steps(&session, code)).await {
            Ok(outcome) => outcome,
            Err(_) => {
                let current = self
                    .sessions
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(session_id)
                    .cloned();
                let Some(current) = current else {
                    return SubmitOutcome::SessionNotFound;
                };
                let recovery_action = if current.next_action == V3Action::Restart {
                    V3Action::Restart
                } else {
                    V3Action::RefreshOffer
                };
                if !self.update_session(session_id, |s| s.next_action = recovery_action) {
                    return SubmitOutcome::SessionNotFound;
                }
                let _ = tokio::time::timeout(
                    RECOVERY_TIMEOUT,
                    self.run_recovery(&current, recovery_action),
                )
                .await;
                self.retryable_failure(
                    session_id,
                    "Pairing timed out; check the connection and try again.".into(),
                )
            }
        }
    }

    pub async fn cancel(&self, session_id: &str) -> bool {
        let removed = self
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(session_id);
        let Some(session) = removed else {
            return false;
        };
        let _ = self
            .pairing_v3
            .cancel_session(&session.v3_session_id, Some(&session.target))
            .await;
        info!(peer = %session.app_instance_id, "Cancelled CLI pairing session");
        true
    }

    async fn submit_v3_steps(&self, session: &PairSession, code: &str) -> SubmitOutcome {
        let v3_session_id = session.v3_session_id.clone();

        // If a previous attempt left a recovery action pending, execute it first.
        match session.next_action {
            V3Action::SubmitPin => {}
            V3Action::RetryCommit => {
                let res = self
                    .pairing_v3
                    .retry_commit(&v3_session_id, &session.target)
                    .await;
                return self.handle_pin_result(session, res).await;
            }
            V3Action::RefreshOffer => {
                match self
                    .pairing_v3
                    .refresh_offer(&v3_session_id, &session.target)
                    .await
                {
                    PairingV3RefreshResult::Refreshed { .. } => {
                        if !self.update_session(&session.session_id, |s| {
                            s.next_action = V3Action::SubmitPin;
                        }) {
                            return SubmitOutcome::SessionNotFound;
                        }
                    }
                    PairingV3RefreshResult::Refused(err) => {
                        return self.handle_refused(session, err).await;
                    }
                    PairingV3RefreshResult::NetworkError(_) => {
                        return self.retryable_failure(
                            &session.session_id,
                            "Network failure while pairing; check the connection and try again."
                                .into(),
                        );
                    }
                }
            }
            V3Action::Restart => {
                let _ = self
                    .pairing_v3
                    .cancel_session(&v3_session_id, Some(&session.target))
                    .await;
                let _ = self
                    .sync_client_api
                    .show_pairing_code_for_peer(
                        &session.target,
                        Some(&session.app_instance_id),
                        true,
                    )
                    .await;
                match self
                    .pairing_v3
                    .start_pairing(
                        &session.app_instance_id,
                        &session.device_name,
                        &session.target,
                    )
                    .await
                {
                    PairingV3StartResult::Started {
                        session_id: new_id, ..
                    } => {
                        if !self.update_session(&session.session_id, |s| {
                            s.v3_session_id = new_id;
                            s.next_action = V3Action::SubmitPin;
                        }) {
                            return SubmitOutcome::SessionNotFound;
                        }
                        // A newly created session displays a fresh PIN on the peer; return a
                        // retryable prompt so the user enters the new PIN instead of consuming
                        // an attempt with the old session's PIN.
                        return self.retryable_failure(
                            &session.session_id,
                            "The device now shows a new PIN; enter that one.".into(),
                        );
                    }
                    PairingV3StartResult::Refused(err) => {
                        self.remove_session(&session.session_id);
                        return SubmitOutcome::Completed(CliPairSubmitResultDto {
                            paired: false,
                            retryable: false,
                            message: describe_v3_error(err).into(),
                        });
                    }
                    PairingV3StartResult::NetworkError(_) => {
                        return self.retryable_failure(
                            &session.session_id,
                            "Network failure while pairing; check the connection and try again."
                                .into(),
                        );
                    }
                }
            }
        }

        let res = self
            .pairing_v3
            .submit_pin(&v3_session_id, code, &session.target)
            .await;
        self.handle_pin_result(session, res).await
    }

    async fn handle_pin_result(
        &self,
        session: &PairSession,
        result: PairingV3PinResult,
    ) -> SubmitOutcome {
        match result {
            PairingV3PinResult::Paired { .. } => {
                self.remove_session(&session.session_id);
                self.sync_manager
                    .refresh(std::slice::from_ref(&session.app_instance_id))
                    .await;
                SubmitOutcome::Completed(CliPairSubmitResultDto {
                    paired: true,
                    retryable: false,
                    message: format!("Paired with {}.", session.device_name),
                })
            }
            PairingV3PinResult::Refused(err) => self.handle_refused(session, err).await,
            PairingV3PinResult::NetworkError { commit_pending, .. } => {
                if commit_pending {
                    if !self.update_session(&session.session_id, |s| {
                        s.next_action = V3Action::RetryCommit;
                    }) {
                        return SubmitOutcome::SessionNotFound;
                    }
                    return self.retryable_failure(
                        &session.session_id,
                        "Network failure while pairing; check the connection and try again.".into(),
                    );
                }

                // Proof response was lost so the old session cannot be proven again. Attempt an
                // immediate bounded restart so the peer already shows a fresh PIN before we ask
                // the user to enter it again.
                if !self.update_session(&session.session_id, |s| {
                    s.next_action = V3Action::Restart;
                }) {
                    return SubmitOutcome::SessionNotFound;
                }
                let restarted = tokio::time::timeout(RECOVERY_TIMEOUT, async {
                    let _ = self
                        .pairing_v3
                        .cancel_session(&session.v3_session_id, Some(&session.target))
                        .await;
                    let _ = self
                        .sync_client_api
                        .show_pairing_code_for_peer(
                            &session.target,
                            Some(&session.app_instance_id),
                            true,
                        )
                        .await;
                    self.pairing_v3
                        .start_pairing(
                            &session.app_instance_id,
                            &session.device_name,
                            &session.target,
                        )
                        .await
                })
                .await;

                match restarted {
                    Ok(PairingV3StartResult::Started {
                        session_id: new_id, ..
                    }) => {
                        if !self.update_session(&session.session_id, |s| {
                            s.v3_session_id = new_id;
                            s.next_action = V3Action::SubmitPin;
                        }) {
                            return SubmitOutcome::SessionNotFound;
                        }
                        self.retryable_failure(
                            &session.session_id,
                            "Network failure while pairing. The device now shows a new PIN; enter that one."
                                .into(),
                        )
                    }
                    Ok(PairingV3StartResult::Refused(err)) => {
                        self.remove_session(&session.session_id);
                        SubmitOutcome::Completed(CliPairSubmitResultDto {
                            paired: false,
                            retryable: false,
                            message: describe_v3_error(err).into(),
                        })
                    }
                    Ok(PairingV3StartResult::NetworkError(_)) | Err(_) => self.retryable_failure(
                        &session.session_id,
                        "Network failure while pairing; check the connection and try again.".into(),
                    ),
                }
            }
        }
    }

    async fn handle_refused(
        &self,
        session: &PairSession,
        err: PairingV3ErrorCode,
    ) -> SubmitOutcome {
        match err {
            PairingV3ErrorCode::PairingProofInvalid | PairingV3ErrorCode::PairingPinExpired => {
                // Immediately refresh offer so the acceptor rotates/exposes the next PIN for retry.
                match self
                    .pairing_v3
                    .refresh_offer(&session.v3_session_id, &session.target)
                    .await
                {
                    PairingV3RefreshResult::Refreshed { .. } => {
                        if !self.update_session(&session.session_id, |s| {
                            s.next_action = V3Action::SubmitPin;
                        }) {
                            return SubmitOutcome::SessionNotFound;
                        }
                        self.retryable_failure(&session.session_id, describe_v3_error(err).into())
                    }
                    PairingV3RefreshResult::Refused(refresh_err) => {
                        self.remove_session(&session.session_id);
                        SubmitOutcome::Completed(CliPairSubmitResultDto {
                            paired: false,
                            retryable: false,
                            message: describe_v3_error(refresh_err).into(),
                        })
                    }
                    PairingV3RefreshResult::NetworkError(_) => {
                        let _ = self.update_session(&session.session_id, |s| {
                            s.next_action = V3Action::RefreshOffer;
                        });
                        self.retryable_failure(&session.session_id, describe_v3_error(err).into())
                    }
                }
            }
            _ => {
                self.remove_session(&session.session_id);
                SubmitOutcome::Completed(CliPairSubmitResultDto {
                    paired: false,
                    retryable: false,
                    message: describe_v3_error(err).into(),
                })
            }
        }
    }

    async fn run_recovery(&self, session: &PairSession, action: V3Action) {
        match action {
            V3Action::RefreshOffer => {
                if matches!(
                    self.pairing_v3
                        .refresh_offer(&session.v3_session_id, &session.target)
                        .await,
                    PairingV3RefreshResult::Refreshed { .. }
                ) {
                    let _ = self.update_session(&session.session_id, |s| {
                        s.next_action = V3Action::SubmitPin;
                    });
                }
            }
            V3Action::Restart => {
                let _ = self
                    .pairing_v3
                    .cancel_session(&session.v3_session_id, Some(&session.target))
                    .await;
                if let PairingV3StartResult::Started { session_id, .. } = self
                    .pairing_v3
                    .start_pairing(
                        &session.app_instance_id,
                        &session.device_name,
                        &session.target,
                    )
                    .await
                {
                    let _ = self.update_session(&session.session_id, |s| {
                        s.v3_session_id = session_id;
                        s.next_action = V3Action::SubmitPin;
                    });
                }
            }
            V3Action::SubmitPin | V3Action::RetryCommit => {}
        }
    }

    fn retryable_failure(&self, session_id: &str, message: String) -> SubmitOutcome {
        let present = self
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(session_id);
        if present {
            SubmitOutcome::Completed(CliPairSubmitResultDto {
                paired: false,
                retryable: true,
                message,
            })
        } else {
            SubmitOutcome::SessionNotFound
        }
    }

    fn update_session(&self, session_id: &str, update: impl FnOnce(&mut PairSession)) -> bool {
        let mut map = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(session) = map.get_mut(session_id) {
            update(session);
            true
        } else {
            false
        }
    }

    fn remove_session(&self, session_id: &str) {
        self.sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(session_id);
    }

    fn evict_expired_sessions(&self) {
        let cutoff = now_epoch_millis() - SESSION_TTL_MILLIS;
        let mut map = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|_, session| session.created_at >= cutoff);
    }

    async fn await_pairable_state(&self, app_instance_id: &str) -> Option<SyncRuntimeInfo> {
        let rx = self.sync_manager.subscribe_real_time_sync_runtime_infos();
        await_pairable_state_on_rx(
            rx,
            &self.sync_manager,
            app_instance_id,
            None,
            false,
            RESOLVE_TIMEOUT,
        )
        .await
    }

    async fn await_pairable_state_after(
        &self,
        rx: tokio::sync::watch::Receiver<Vec<SyncRuntimeInfo>>,
        app_instance_id: &str,
        expected_target: Option<&HostAndPort>,
        timeout: Duration,
    ) -> Option<SyncRuntimeInfo> {
        await_pairable_state_on_rx(
            rx,
            &self.sync_manager,
            app_instance_id,
            expected_target,
            true,
            timeout,
        )
        .await
    }

    fn visible_nearby_sync_infos(&self) -> Vec<SyncInfo> {
        let Some(discovery) = &self.discovery else {
            return Vec::new();
        };
        let discovered = discovery.current_nearby_devices();
        let paired_ids: HashSet<String> = self
            .sync_manager
            .current_real_time_sync_runtime_infos()
            .into_iter()
            .map(|info| info.app_instance_id)
            .collect();
        let blacklisted_ids: HashSet<String> = self
            .config_manager
            .current()
            .sync
            .blacklist
            .into_iter()
            .map(|entry| entry.info.app_info.app_instance_id)
            .collect();

        let local_device_id = self.sync_manager.local_device_id();
        let mut list: Vec<SyncInfo> = discovered
            .into_values()
            .filter(|info| {
                let id = &info.app_info.app_instance_id;
                !is_self_sync_info(&self.local_app_instance_id, &local_device_id, info)
                    && !paired_ids.contains(id)
                    && !blacklisted_ids.contains(id)
            })
            .collect();
        list.sort_by(|a, b| a.app_info.app_instance_id.cmp(&b.app_info.app_instance_id));
        list
    }

    fn find_runtime_info(&self, app_instance_id: &str) -> Option<SyncRuntimeInfo> {
        self.sync_manager
            .current_real_time_sync_runtime_infos()
            .into_iter()
            .find(|info| info.app_instance_id == app_instance_id)
    }

    fn resolve_device_name(&self, app_instance_id: &str) -> Option<String> {
        if let Some(discovery) = &self.discovery
            && let Some(info) = discovery.current_nearby_devices().get(app_instance_id)
        {
            return Some(info.endpoint_info.device_name.clone());
        }
        self.find_runtime_info(app_instance_id).map(|info| {
            info.note_name
                .filter(|n| !n.is_empty())
                .unwrap_or(info.device_name)
        })
    }
}

fn is_six_digits(code: &str) -> bool {
    code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit())
}

async fn await_pairable_state_on_rx(
    mut rx: tokio::sync::watch::Receiver<Vec<SyncRuntimeInfo>>,
    sync_manager: &SyncManager,
    app_instance_id: &str,
    expected_target: Option<&HostAndPort>,
    require_change_first: bool,
    timeout: Duration,
) -> Option<SyncRuntimeInfo> {
    let target = app_instance_id.to_owned();
    let expected = expected_target.cloned();
    tokio::time::timeout(timeout, async move {
        let mut must_wait = require_change_first;
        loop {
            if must_wait {
                must_wait = false;
                if rx.changed().await.is_err() {
                    std::future::pending::<()>().await;
                }
            }
            let candidate = {
                let infos = rx.borrow();
                infos
                    .iter()
                    .find(|info| info.app_instance_id == target)
                    .cloned()
            };
            if let Some(info) = candidate {
                let ready = match info.connect_state {
                    sync_state::CONNECTED | sync_state::UNMATCHED | sync_state::INCOMPATIBLE => {
                        true
                    }
                    sync_state::UNVERIFIED => {
                        let has_host = info
                            .connect_host_address
                            .as_deref()
                            .is_some_and(|addr| !addr.is_empty())
                            || sync_manager
                                .provisional_unverified_endpoint(&target)
                                .is_some();
                        let matches_expected = match &expected {
                            Some(exp) => {
                                (info.port == i32::from(exp.port)
                                    && info
                                        .host_info_list
                                        .iter()
                                        .any(|h| h.host_address.eq_ignore_ascii_case(&exp.host)))
                                    || sync_manager
                                        .provisional_unverified_endpoint(&target)
                                        .is_some_and(|ep| {
                                            ep.port == exp.port
                                                && ep.host.eq_ignore_ascii_case(&exp.host)
                                        })
                            }
                            None => true,
                        };
                        has_host && matches_expected
                    }
                    _ => false,
                };
                if ready {
                    return info;
                }
            }
            if rx.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        }
    })
    .await
    .ok()
}

fn not_discoverable_message(target: &HostAndPort) -> String {
    format!(
        "Reached {target}, but the device is not discoverable. Enable \"Discoverable by new devices\" (sync.enableDiscovery) on the target device and retry."
    )
}

fn unreachable_message(target: &HostAndPort) -> String {
    format!(
        "Could not reach CrossPaste at {target}. Check that CrossPaste is running on the target device, the address and port are correct, and no firewall blocks TCP port {}.",
        target.port
    )
}

fn sync_info_to_nearby_dto(info: SyncInfo) -> CliNearbyDeviceDto {
    let pairing_version = info.app_info.pairing_version;
    let credential_type = match pairing_version {
        Some(v) if v >= 3 => "V3_PIN",
        Some(2) => "SAS_CODE",
        _ => "QR_BEARER_TOKEN",
    };
    CliNearbyDeviceDto {
        app_instance_id: info.app_info.app_instance_id,
        device_name: info.endpoint_info.device_name,
        platform: info.endpoint_info.platform.name,
        app_version: info.app_info.app_version,
        pairing_version,
        credential_type: credential_type.to_owned(),
    }
}

fn connect_state_name(state: i32) -> &'static str {
    match state {
        sync_state::CONNECTED => "connected",
        sync_state::CONNECTING => "connecting",
        sync_state::DISCONNECTED => "disconnected",
        sync_state::UNMATCHED => "unmatched",
        sync_state::UNVERIFIED => "unverified",
        sync_state::INCOMPATIBLE => "incompatible",
        _ => "unknown",
    }
}

fn describe_v3_error(code: PairingV3ErrorCode) -> &'static str {
    match code {
        PairingV3ErrorCode::PairingDisabled => {
            "The device is not accepting pairing right now; open CrossPaste on it and retry."
        }
        PairingV3ErrorCode::PairingProofInvalid => {
            "Incorrect PIN. The device now shows a new PIN; enter that one."
        }
        PairingV3ErrorCode::PairingPinExpired => {
            "The PIN expired. The device now shows a new PIN; enter that one."
        }
        PairingV3ErrorCode::PairingRejected => "Pairing was rejected on the device.",
        PairingV3ErrorCode::PairingCancelled => "Pairing was cancelled.",
        PairingV3ErrorCode::PairingSessionExpired
        | PairingV3ErrorCode::PairingSessionNotFound
        | PairingV3ErrorCode::PairingSessionConsumed => {
            "The pairing session expired; start pairing again."
        }
        PairingV3ErrorCode::PairingRateLimited => "Too many attempts; wait a moment and try again.",
        PairingV3ErrorCode::PairingCapacityExceeded => {
            "The device has too many pairing sessions in progress; try again shortly."
        }
        PairingV3ErrorCode::PairingVersionUnsupported
        | PairingV3ErrorCode::PairingCiphersuiteUnsupported => {
            "The device does not support this pairing protocol."
        }
        PairingV3ErrorCode::PairingIdentityInvalid => {
            "Identity verification failed; aborting pairing (possible interference)."
        }
        PairingV3ErrorCode::PairingTranscriptMismatch | PairingV3ErrorCode::PairingInvalidState => {
            "Pairing failed; start pairing again."
        }
    }
}
