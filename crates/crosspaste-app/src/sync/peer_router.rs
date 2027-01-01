//! Pure Sans-I/O dual-channel smart router implementing the **LAN-first + Cloud-fallback**
//! truth table aligned with `crosspaste-mobile` `PeerRouter` (PR 8–9).
//!
//! No async runtime, network I/O, storage DAO, or wall-clock calls belong here. Callers pass
//! live LAN peer snapshots, active cloud account peers, [`TargetSelection`], [`PasteSyncConfig`],
//! and [`CloudRoutingPolicy`]; [`PeerRouter`] delegates LAN planning to [`SyncTargetPlanner`]
//! and produces an exact [`CloudRouteDecision`] carrying [`CloudTargetScope`].

use std::collections::{BTreeSet, HashSet};

use crosspaste_core::cloud::CloudTargetScope;
use crosspaste_core::paste::{PasteData, PasteType};
use crosspaste_core::platform::Platform;
use crosspaste_storage::sync::SyncRuntimeInfo;
use indexmap::IndexSet;

use crate::account::{CloudAccountDevice, CloudSessionSnapshot, CloudSessionState};
use crate::config::{
    DEFAULT_CLOUD_AUTO_UPLOAD_MAX_SIZE_MIB, MAX_CLOUD_AUTO_UPLOAD_MAX_SIZE_MIB,
    MIN_CLOUD_AUTO_UPLOAD_MAX_SIZE_MIB, PasteSyncConfig,
};
use crate::sync::target_planner::{
    LanPeerCandidate, PlannedLanSync, SyncTargetPlanner, TargetSelection,
};

pub const DEFAULT_MAX_NON_FILE_BYTES: i64 = 2 * 1024 * 1024;
pub const DEFAULT_MAX_IMAGE_BYTES: i64 = 25 * 1024 * 1024;
pub const DEFAULT_MAX_FILE_BYTES: i64 = 100 * 1024 * 1024;
pub const DEFAULT_AUTO_UPLOAD_MAX_BYTES: i64 = DEFAULT_CLOUD_AUTO_UPLOAD_MAX_SIZE_MIB * 1024 * 1024;

/// Policy inputs controlling whether a locally originated clipboard item is eligible for cloud
/// upload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudRoutingPolicy {
    pub account_id: Option<String>,
    pub has_cloud_entitlement: bool,
    pub cloud_sync_enabled: bool,
    pub always_backup_to_cloud_history: bool,
    pub max_non_file_bytes: i64,
    pub max_image_bytes: i64,
    pub max_file_bytes: i64,
    pub auto_upload_max_bytes: i64,
    pub quota_max_item_bytes: i64,
    pub bypass_auto_size_threshold: bool,
}

impl Default for CloudRoutingPolicy {
    fn default() -> Self {
        Self {
            account_id: None,
            has_cloud_entitlement: false,
            cloud_sync_enabled: true,
            always_backup_to_cloud_history: false,
            max_non_file_bytes: DEFAULT_MAX_NON_FILE_BYTES,
            max_image_bytes: DEFAULT_MAX_IMAGE_BYTES,
            max_file_bytes: DEFAULT_MAX_FILE_BYTES,
            auto_upload_max_bytes: DEFAULT_AUTO_UPLOAD_MAX_BYTES,
            quota_max_item_bytes: 0,
            bypass_auto_size_threshold: false,
        }
    }
}

impl CloudRoutingPolicy {
    pub fn is_signed_in(&self) -> bool {
        self.account_id
            .as_deref()
            .is_some_and(|id| !id.trim().is_empty())
    }

    pub fn from_session_snapshot(
        snapshot: &CloudSessionSnapshot,
        cloud_sync_enabled: bool,
        always_backup_to_cloud_history: bool,
        auto_upload_max_size_mib: i64,
        bypass_auto_size_threshold: bool,
    ) -> Self {
        let account_id = match &snapshot.state {
            CloudSessionState::SignedIn { account_id, .. } => Some(account_id.clone()),
            CloudSessionState::SignedOut => None,
        };
        let clamped_mib = auto_upload_max_size_mib.clamp(
            MIN_CLOUD_AUTO_UPLOAD_MAX_SIZE_MIB,
            MAX_CLOUD_AUTO_UPLOAD_MAX_SIZE_MIB,
        );
        Self {
            account_id,
            has_cloud_entitlement: snapshot.entitlement.has_cloud(),
            cloud_sync_enabled,
            always_backup_to_cloud_history,
            auto_upload_max_bytes: clamped_mib * 1024 * 1024,
            quota_max_item_bytes: snapshot.entitlement.quota.max_item_bytes,
            bypass_auto_size_threshold,
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloudUploadReason {
    /// At least one eligible same-account peer is not covered by LAN delivery.
    OffLanPeersPresent,
    /// All eligible same-account peers are on LAN, but cloud history backup is enabled.
    CloudHistoryBackup,
    /// An explicitly selected same-account peer is not reachable over LAN.
    ExplicitCloudTarget,
    /// One or more same-account peers failed LAN delivery and require cloud fallback.
    LanFailureFallback,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloudSkipReason {
    /// Remote origin (`remote == true`) is never re-uploaded to prevent sync loops.
    RemoteOrigin,
    /// No signed-in cloud account.
    NotSignedIn,
    /// Signed-in account has no active CrossPaste Cloud entitlement (`plan == none`).
    NoCloudEntitlement,
    /// Cloud clipboard sync switch is disabled in user settings.
    CloudSyncDisabled,
    /// Sender-side per-type sync switch is disabled.
    TypeSyncDisabled,
    /// Selection cannot dispatch (`TargetSelection::None` or empty `Explicit`).
    SelectionNone,
    /// Every eligible same-account peer is already covered by LAN delivery.
    AllPeersCoveredByLan,
    /// No same-account peer matches the selection.
    NoEligibleAccountPeers,
    /// None of the failed LAN peers belong to the active cloud account / selection.
    NoFailedAccountPeers,
    /// Payload exceeds the hard cloud item ceiling (2 MiB non-file / 25 MiB image / 100 MiB file / quota).
    ExceedsHardLimit,
    /// Automatic image/file upload exceeds the user-configured auto-upload size threshold.
    ExceedsAutoUploadThreshold,
}

/// Concrete cloud upload plan handed to `CloudOutbox` with its canonical recipient
/// [`CloudTargetScope`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudUploadPlan {
    pub account_id: String,
    pub target_scope: CloudTargetScope,
    pub reason: CloudUploadReason,
    pub uncovered_account_peer_ids: IndexSet<String>,
    pub lan_account_peer_ids: IndexSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloudRouteDecision {
    Upload(Box<CloudUploadPlan>),
    Skip(CloudSkipReason),
}

impl CloudRouteDecision {
    pub fn upload(plan: CloudUploadPlan) -> Self {
        Self::Upload(Box::new(plan))
    }

    pub fn upload_plan(&self) -> Option<&CloudUploadPlan> {
        match self {
            Self::Upload(plan) => Some(plan.as_ref()),
            Self::Skip(_) => None,
        }
    }
}

/// Combined LAN-first + Cloud-fallback route output for automatic local sync.
#[derive(Debug, Clone, PartialEq)]
pub struct PeerRoutePlan {
    pub lan_plan: PlannedLanSync,
    pub cloud_decision: CloudRouteDecision,
}

/// Combined LAN-first + Cloud-fallback route output for direct pushes from persisted snapshots.
#[derive(Debug, Clone, PartialEq)]
pub struct SnapshotPeerRoutePlan {
    pub lan_targets: Vec<SyncRuntimeInfo>,
    pub cloud_decision: CloudRouteDecision,
}

/// Stateless, pure functional router combining [`SyncTargetPlanner`] (LAN) with same-account
/// cloud peer membership (`AccountDeviceRegistry`) for LAN-first + Cloud-fallback delivery.
pub struct PeerRouter;

impl PeerRouter {
    /// Routes a locally originated clipboard item across live LAN candidates and Cloud.
    ///
    /// Remote-origin items (`paste.remote == true` or `paste.app_instance_id != local_id`) NEVER
    /// upload to Cloud.
    #[allow(clippy::too_many_arguments)]
    pub fn route_local_sync(
        local_id: &str,
        paste: &PasteData,
        sync_config: &PasteSyncConfig,
        selection: &TargetSelection,
        retry_target_ids: Option<&HashSet<String>>,
        lan_candidates: &[LanPeerCandidate<'_>],
        account_devices: &[CloudAccountDevice],
        cloud_policy: &CloudRoutingPolicy,
        max_relay_ids: usize,
        explicit_manual_sync: bool,
    ) -> PeerRoutePlan {
        if paste.remote || paste.app_instance_id != local_id {
            return PeerRoutePlan {
                lan_plan: PlannedLanSync::empty(),
                cloud_decision: CloudRouteDecision::Skip(CloudSkipReason::RemoteOrigin),
            };
        }

        let lan_plan = SyncTargetPlanner::plan_local_sync(
            local_id,
            paste,
            sync_config,
            selection,
            retry_target_ids,
            lan_candidates,
            max_relay_ids,
        );

        let disallowed_send_peer_ids: HashSet<String> = lan_candidates
            .iter()
            .filter(|c| !c.info.allow_send)
            .map(|c| c.info.app_instance_id.clone())
            .collect();

        let cloud_decision = Self::plan_cloud_upload(
            local_id,
            paste.remote,
            paste.paste_type(),
            selection,
            &lan_plan.all_eligible_target_ids,
            sync_config,
            account_devices,
            cloud_policy,
            Some(paste.size),
            explicit_manual_sync,
            &disallowed_send_peer_ids,
        );

        PeerRoutePlan {
            lan_plan,
            cloud_decision,
        }
    }

    /// Evaluates the cloud-channel upload decision given an already-computed set of
    /// `covered_lan_peer_ids` (`PlannedLanSync::all_eligible_target_ids`).
    #[allow(clippy::too_many_arguments)]
    pub fn plan_cloud_upload(
        local_id: &str,
        remote: bool,
        paste_type: PasteType,
        selection: &TargetSelection,
        covered_lan_peer_ids: &HashSet<String>,
        sync_config: &PasteSyncConfig,
        account_devices: &[CloudAccountDevice],
        cloud_policy: &CloudRoutingPolicy,
        payload_size_bytes: Option<i64>,
        explicit_manual_sync: bool,
        disallowed_send_peer_ids: &HashSet<String>,
    ) -> CloudRouteDecision {
        if remote {
            return CloudRouteDecision::Skip(CloudSkipReason::RemoteOrigin);
        }
        if let Some(skip) = check_cloud_prerequisites(
            paste_type,
            selection,
            sync_config,
            cloud_policy,
            payload_size_bytes,
            explicit_manual_sync,
        ) {
            return CloudRouteDecision::Skip(skip);
        }

        let Some(account_id) = cloud_policy
            .account_id
            .as_deref()
            .filter(|id| !id.trim().is_empty())
        else {
            return CloudRouteDecision::Skip(CloudSkipReason::NotSignedIn);
        };

        let account_peers = active_account_peers(account_devices, local_id);
        let disallowed_account_peer_ids: HashSet<&str> = account_peers
            .iter()
            .filter(|d| disallowed_send_peer_ids.contains(&d.app_instance_id))
            .map(|d| d.app_instance_id.as_str())
            .collect();
        let eligible_account_peers: Vec<&CloudAccountDevice> = account_peers
            .iter()
            .copied()
            .filter(|d| !disallowed_account_peer_ids.contains(d.app_instance_id.as_str()))
            .collect();

        match selection {
            TargetSelection::None => CloudRouteDecision::Skip(CloudSkipReason::SelectionNone),

            TargetSelection::AllEligible => {
                let lan_account_ids: IndexSet<String> = eligible_account_peers
                    .iter()
                    .filter(|d| covered_lan_peer_ids.contains(&d.app_instance_id))
                    .map(|d| d.app_instance_id.clone())
                    .collect();
                let uncovered_ids: IndexSet<String> = eligible_account_peers
                    .iter()
                    .filter(|d| !covered_lan_peer_ids.contains(&d.app_instance_id))
                    .map(|d| d.app_instance_id.clone())
                    .collect();
                let target_scope = if disallowed_account_peer_ids.is_empty() {
                    CloudTargetScope::All
                } else {
                    CloudTargetScope::IncludeDevices {
                        app_instance_ids: eligible_account_peers
                            .iter()
                            .map(|d| d.app_instance_id.clone())
                            .collect(),
                    }
                };
                if !uncovered_ids.is_empty() {
                    CloudRouteDecision::upload(CloudUploadPlan {
                        account_id: account_id.to_owned(),
                        target_scope,
                        reason: CloudUploadReason::OffLanPeersPresent,
                        uncovered_account_peer_ids: uncovered_ids,
                        lan_account_peer_ids: lan_account_ids,
                    })
                } else if cloud_policy.always_backup_to_cloud_history
                    && (disallowed_account_peer_ids.is_empty()
                        || !eligible_account_peers.is_empty())
                {
                    CloudRouteDecision::upload(CloudUploadPlan {
                        account_id: account_id.to_owned(),
                        target_scope,
                        reason: CloudUploadReason::CloudHistoryBackup,
                        uncovered_account_peer_ids: IndexSet::new(),
                        lan_account_peer_ids: lan_account_ids,
                    })
                } else if eligible_account_peers.is_empty() {
                    CloudRouteDecision::Skip(CloudSkipReason::NoEligibleAccountPeers)
                } else {
                    CloudRouteDecision::Skip(CloudSkipReason::AllPeersCoveredByLan)
                }
            }

            TargetSelection::ExcludePlatforms(excluded) => {
                let matching_account_peers: Vec<&CloudAccountDevice> = eligible_account_peers
                    .iter()
                    .copied()
                    .filter(|d| selection.matches_platform_name(&d.app_instance_id, &d.platform))
                    .collect();
                let matching_disallowed_present = account_peers.iter().any(|d| {
                    disallowed_account_peer_ids.contains(d.app_instance_id.as_str())
                        && selection.matches_platform_name(&d.app_instance_id, &d.platform)
                });
                let lan_account_ids: IndexSet<String> = matching_account_peers
                    .iter()
                    .filter(|d| covered_lan_peer_ids.contains(&d.app_instance_id))
                    .map(|d| d.app_instance_id.clone())
                    .collect();
                let uncovered_ids: IndexSet<String> = matching_account_peers
                    .iter()
                    .filter(|d| !covered_lan_peer_ids.contains(&d.app_instance_id))
                    .map(|d| d.app_instance_id.clone())
                    .collect();
                let scope = if matching_disallowed_present {
                    CloudTargetScope::IncludeDevices {
                        app_instance_ids: matching_account_peers
                            .iter()
                            .map(|d| d.app_instance_id.clone())
                            .collect(),
                    }
                } else {
                    exclude_platforms_scope(excluded)
                };
                if !uncovered_ids.is_empty() {
                    CloudRouteDecision::upload(CloudUploadPlan {
                        account_id: account_id.to_owned(),
                        target_scope: scope,
                        reason: CloudUploadReason::OffLanPeersPresent,
                        uncovered_account_peer_ids: uncovered_ids,
                        lan_account_peer_ids: lan_account_ids,
                    })
                } else if cloud_policy.always_backup_to_cloud_history
                    && (!matching_disallowed_present || !matching_account_peers.is_empty())
                {
                    CloudRouteDecision::upload(CloudUploadPlan {
                        account_id: account_id.to_owned(),
                        target_scope: scope,
                        reason: CloudUploadReason::CloudHistoryBackup,
                        uncovered_account_peer_ids: IndexSet::new(),
                        lan_account_peer_ids: lan_account_ids,
                    })
                } else if matching_account_peers.is_empty() {
                    CloudRouteDecision::Skip(CloudSkipReason::NoEligibleAccountPeers)
                } else {
                    CloudRouteDecision::Skip(CloudSkipReason::AllPeersCoveredByLan)
                }
            }

            TargetSelection::Explicit(ids) => {
                let eligible_ids: HashSet<&str> = eligible_account_peers
                    .iter()
                    .map(|d| d.app_instance_id.as_str())
                    .collect();
                // Deterministic order via BTreeSet over matching eligible account peers.
                let selected_sorted: BTreeSet<&str> = ids
                    .iter()
                    .map(String::as_str)
                    .filter(|id| eligible_ids.contains(*id))
                    .collect();
                let selected_account_ids: IndexSet<String> =
                    selected_sorted.into_iter().map(str::to_owned).collect();
                if selected_account_ids.is_empty() {
                    return CloudRouteDecision::Skip(CloudSkipReason::NoEligibleAccountPeers);
                }
                let lan_account_ids: IndexSet<String> = selected_account_ids
                    .iter()
                    .filter(|id| covered_lan_peer_ids.contains(*id))
                    .cloned()
                    .collect();
                let uncovered_selected: IndexSet<String> = selected_account_ids
                    .iter()
                    .filter(|id| !covered_lan_peer_ids.contains(*id))
                    .cloned()
                    .collect();
                if uncovered_selected.is_empty() {
                    CloudRouteDecision::Skip(CloudSkipReason::AllPeersCoveredByLan)
                } else {
                    CloudRouteDecision::upload(CloudUploadPlan {
                        account_id: account_id.to_owned(),
                        target_scope: CloudTargetScope::IncludeDevices {
                            app_instance_ids: selected_account_ids,
                        },
                        reason: CloudUploadReason::ExplicitCloudTarget,
                        uncovered_account_peer_ids: uncovered_selected,
                        lan_account_peer_ids: lan_account_ids,
                    })
                }
            }
        }
    }

    /// Evaluates the **LAN failure fallback** branch: when one or more LAN deliveries fail for a
    /// locally originated item, produces the [`CloudUploadPlan`] to enqueue into `CloudOutbox`
    /// (or [`CloudRouteDecision::Skip`] when no failed peer belongs to the active cloud account /
    /// selection).
    #[allow(clippy::too_many_arguments)]
    pub fn plan_lan_failure_fallback(
        local_id: &str,
        remote: bool,
        paste_type: PasteType,
        selection: &TargetSelection,
        failed_lan_peer_ids: &HashSet<String>,
        sync_config: &PasteSyncConfig,
        account_devices: &[CloudAccountDevice],
        cloud_policy: &CloudRoutingPolicy,
        payload_size_bytes: Option<i64>,
        explicit_manual_sync: bool,
        disallowed_send_peer_ids: &HashSet<String>,
    ) -> CloudRouteDecision {
        if remote {
            return CloudRouteDecision::Skip(CloudSkipReason::RemoteOrigin);
        }
        if let Some(skip) = check_cloud_prerequisites(
            paste_type,
            selection,
            sync_config,
            cloud_policy,
            payload_size_bytes,
            explicit_manual_sync,
        ) {
            return CloudRouteDecision::Skip(skip);
        }
        if failed_lan_peer_ids.is_empty() {
            return CloudRouteDecision::Skip(CloudSkipReason::NoFailedAccountPeers);
        }

        let Some(account_id) = cloud_policy
            .account_id
            .as_deref()
            .filter(|id| !id.trim().is_empty())
        else {
            return CloudRouteDecision::Skip(CloudSkipReason::NotSignedIn);
        };

        let account_peers = active_account_peers(account_devices, local_id);
        let disallowed_account_peer_ids: HashSet<&str> = account_peers
            .iter()
            .filter(|d| disallowed_send_peer_ids.contains(&d.app_instance_id))
            .map(|d| d.app_instance_id.as_str())
            .collect();
        let eligible_account_peers: Vec<&CloudAccountDevice> = account_peers
            .iter()
            .copied()
            .filter(|d| !disallowed_account_peer_ids.contains(d.app_instance_id.as_str()))
            .collect();
        let failed_account_peers: Vec<&CloudAccountDevice> = eligible_account_peers
            .iter()
            .copied()
            .filter(|d| failed_lan_peer_ids.contains(&d.app_instance_id))
            .collect();
        if failed_account_peers.is_empty() {
            return CloudRouteDecision::Skip(CloudSkipReason::NoFailedAccountPeers);
        }

        match selection {
            TargetSelection::None => CloudRouteDecision::Skip(CloudSkipReason::SelectionNone),

            TargetSelection::AllEligible => {
                let failed_ids: IndexSet<String> = failed_account_peers
                    .iter()
                    .map(|d| d.app_instance_id.clone())
                    .collect();
                let target_scope = if disallowed_account_peer_ids.is_empty() {
                    CloudTargetScope::All
                } else {
                    CloudTargetScope::IncludeDevices {
                        app_instance_ids: eligible_account_peers
                            .iter()
                            .map(|d| d.app_instance_id.clone())
                            .collect(),
                    }
                };
                CloudRouteDecision::upload(CloudUploadPlan {
                    account_id: account_id.to_owned(),
                    target_scope,
                    reason: CloudUploadReason::LanFailureFallback,
                    uncovered_account_peer_ids: failed_ids,
                    lan_account_peer_ids: IndexSet::new(),
                })
            }

            TargetSelection::ExcludePlatforms(excluded) => {
                let matching_eligible: Vec<&CloudAccountDevice> = eligible_account_peers
                    .iter()
                    .copied()
                    .filter(|d| selection.matches_platform_name(&d.app_instance_id, &d.platform))
                    .collect();
                let matching_disallowed_present = account_peers.iter().any(|d| {
                    disallowed_account_peer_ids.contains(d.app_instance_id.as_str())
                        && selection.matches_platform_name(&d.app_instance_id, &d.platform)
                });
                let matching_failed_ids: IndexSet<String> = failed_account_peers
                    .iter()
                    .filter(|d| selection.matches_platform_name(&d.app_instance_id, &d.platform))
                    .map(|d| d.app_instance_id.clone())
                    .collect();
                if matching_failed_ids.is_empty() {
                    return CloudRouteDecision::Skip(CloudSkipReason::NoFailedAccountPeers);
                }
                let target_scope = if matching_disallowed_present {
                    CloudTargetScope::IncludeDevices {
                        app_instance_ids: matching_eligible
                            .iter()
                            .map(|d| d.app_instance_id.clone())
                            .collect(),
                    }
                } else {
                    exclude_platforms_scope(excluded)
                };
                CloudRouteDecision::upload(CloudUploadPlan {
                    account_id: account_id.to_owned(),
                    target_scope,
                    reason: CloudUploadReason::LanFailureFallback,
                    uncovered_account_peer_ids: matching_failed_ids,
                    lan_account_peer_ids: IndexSet::new(),
                })
            }

            TargetSelection::Explicit(ids) => {
                let matching_failed_ids: IndexSet<String> = failed_account_peers
                    .iter()
                    .filter(|d| ids.contains(&d.app_instance_id))
                    .map(|d| d.app_instance_id.clone())
                    .collect();
                if matching_failed_ids.is_empty() {
                    return CloudRouteDecision::Skip(CloudSkipReason::NoFailedAccountPeers);
                }
                CloudRouteDecision::upload(CloudUploadPlan {
                    account_id: account_id.to_owned(),
                    target_scope: CloudTargetScope::IncludeDevices {
                        app_instance_ids: matching_failed_ids.clone(),
                    },
                    reason: CloudUploadReason::LanFailureFallback,
                    uncovered_account_peer_ids: matching_failed_ids,
                    lan_account_peer_ids: IndexSet::new(),
                })
            }
        }
    }

    /// Routes a direct push from persisted [`SyncRuntimeInfo`] snapshots + cloud peers.
    #[allow(clippy::too_many_arguments)]
    pub fn route_direct_push(
        local_id: &str,
        remote: bool,
        paste_type: PasteType,
        peers: &[SyncRuntimeInfo],
        selection: &TargetSelection,
        sync_config: &PasteSyncConfig,
        account_devices: &[CloudAccountDevice],
        cloud_policy: &CloudRoutingPolicy,
        payload_size_bytes: Option<i64>,
    ) -> SnapshotPeerRoutePlan {
        if remote {
            return SnapshotPeerRoutePlan {
                lan_targets: Vec::new(),
                cloud_decision: CloudRouteDecision::Skip(CloudSkipReason::RemoteOrigin),
            };
        }
        let lan_targets = if is_sync_enabled_for_type(sync_config, paste_type) {
            SyncTargetPlanner::plan_direct_push_targets(peers, selection)
        } else {
            Vec::new()
        };
        let covered_lan_peer_ids: HashSet<String> = lan_targets
            .iter()
            .map(|p| p.app_instance_id.clone())
            .collect();
        let disallowed_send_peer_ids: HashSet<String> = peers
            .iter()
            .filter(|p| !p.allow_send)
            .map(|p| p.app_instance_id.clone())
            .collect();
        let cloud_decision = Self::plan_cloud_upload(
            local_id,
            remote,
            paste_type,
            selection,
            &covered_lan_peer_ids,
            sync_config,
            account_devices,
            cloud_policy,
            payload_size_bytes,
            false,
            &disallowed_send_peer_ids,
        );
        SnapshotPeerRoutePlan {
            lan_targets,
            cloud_decision,
        }
    }
}

fn check_cloud_prerequisites(
    paste_type: PasteType,
    selection: &TargetSelection,
    sync_config: &PasteSyncConfig,
    cloud_policy: &CloudRoutingPolicy,
    payload_size_bytes: Option<i64>,
    explicit_manual_sync: bool,
) -> Option<CloudSkipReason> {
    if !cloud_policy.is_signed_in() {
        return Some(CloudSkipReason::NotSignedIn);
    }
    if !cloud_policy.has_cloud_entitlement {
        return Some(CloudSkipReason::NoCloudEntitlement);
    }
    if !cloud_policy.cloud_sync_enabled {
        return Some(CloudSkipReason::CloudSyncDisabled);
    }
    if !selection.can_dispatch() {
        return Some(CloudSkipReason::SelectionNone);
    }
    if !explicit_manual_sync && !is_sync_enabled_for_type(sync_config, paste_type) {
        return Some(CloudSkipReason::TypeSyncDisabled);
    }
    if let Some(size) = payload_size_bytes {
        return check_payload_size_limit(paste_type, size, cloud_policy);
    }
    None
}

fn is_sync_enabled_for_type(sync_config: &PasteSyncConfig, paste_type: PasteType) -> bool {
    match paste_type {
        PasteType::TEXT => sync_config.enable_sync_text,
        PasteType::URL => sync_config.enable_sync_url,
        PasteType::HTML => sync_config.enable_sync_html,
        PasteType::RTF => sync_config.enable_sync_rtf,
        PasteType::IMAGE => sync_config.enable_sync_image,
        PasteType::FILE => sync_config.enable_sync_file,
        PasteType::COLOR => sync_config.enable_sync_color,
        _ => true,
    }
}

fn check_payload_size_limit(
    paste_type: PasteType,
    payload_size_bytes: i64,
    cloud_policy: &CloudRoutingPolicy,
) -> Option<CloudSkipReason> {
    if payload_size_bytes < 0 {
        return None;
    }
    let type_hard_limit = match paste_type {
        PasteType::IMAGE => cloud_policy.max_image_bytes,
        PasteType::FILE => cloud_policy.max_file_bytes,
        _ => cloud_policy.max_non_file_bytes,
    };
    let effective_hard_limit = if cloud_policy.quota_max_item_bytes > 0 {
        type_hard_limit.min(cloud_policy.quota_max_item_bytes)
    } else {
        type_hard_limit
    };
    if payload_size_bytes > effective_hard_limit {
        return Some(CloudSkipReason::ExceedsHardLimit);
    }
    if matches!(paste_type, PasteType::IMAGE | PasteType::FILE)
        && !cloud_policy.bypass_auto_size_threshold
        && cloud_policy.auto_upload_max_bytes > 0
        && payload_size_bytes > cloud_policy.auto_upload_max_bytes
    {
        return Some(CloudSkipReason::ExceedsAutoUploadThreshold);
    }
    None
}

fn active_account_peers<'a>(
    account_devices: &'a [CloudAccountDevice],
    local_id: &str,
) -> Vec<&'a CloudAccountDevice> {
    account_devices
        .iter()
        .filter(|d| !d.is_current && d.app_instance_id != local_id)
        .collect()
}

fn canonical_cloud_platform_token(platform: &Platform) -> String {
    match Platform::normalize_token(&platform.name).as_str() {
        "macos" => "macos".to_owned(),
        "iphone" => "ios".to_owned(),
        "ipad" => "ipados".to_owned(),
        "windows" => "windows".to_owned(),
        "linux" => "linux".to_owned(),
        "android" => "android".to_owned(),
        "harmonyos" => "harmonyos".to_owned(),
        "chromeextension" => "extension".to_owned(),
        other => other.to_owned(),
    }
}

fn exclude_platforms_scope(excluded: &HashSet<Platform>) -> CloudTargetScope {
    if excluded.is_empty() {
        return CloudTargetScope::All;
    }
    let ordered: BTreeSet<String> = excluded
        .iter()
        .map(canonical_cloud_platform_token)
        .collect();
    CloudTargetScope::ExcludePlatforms {
        platforms: ordered.into_iter().collect(),
        include_device_ids: IndexSet::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy(always_backup: bool) -> CloudRoutingPolicy {
        CloudRoutingPolicy {
            account_id: Some("acc-1".to_owned()),
            has_cloud_entitlement: true,
            cloud_sync_enabled: true,
            always_backup_to_cloud_history: always_backup,
            ..CloudRoutingPolicy::default()
        }
    }

    fn cloud_peer(app_id: &str, platform: &str, is_current: bool) -> CloudAccountDevice {
        CloudAccountDevice {
            account_id: "acc-1".to_owned(),
            app_instance_id: app_id.to_owned(),
            device_id: format!("dev-{app_id}"),
            device_name: format!("Device {app_id}"),
            platform: platform.to_owned(),
            last_seen_at: 0,
            is_current,
            is_owner: false,
            allow_receive: true,
        }
    }

    #[test]
    fn lan_first_skips_cloud_when_all_account_peers_are_on_lan_unless_history_backup_enabled() {
        let devices = vec![
            cloud_peer("self-mac", "macos", true),
            cloud_peer("lan-win", "windows", false),
        ];
        let covered = HashSet::from(["lan-win".to_owned()]);
        let empty = HashSet::new();

        let without_backup = PeerRouter::plan_cloud_upload(
            "self-mac",
            false,
            PasteType::TEXT,
            &TargetSelection::AllEligible,
            &covered,
            &PasteSyncConfig::default(),
            &devices,
            &policy(false),
            Some(64),
            false,
            &empty,
        );
        assert_eq!(
            without_backup,
            CloudRouteDecision::Skip(CloudSkipReason::AllPeersCoveredByLan)
        );

        let with_backup = PeerRouter::plan_cloud_upload(
            "self-mac",
            false,
            PasteType::TEXT,
            &TargetSelection::AllEligible,
            &covered,
            &PasteSyncConfig::default(),
            &devices,
            &policy(true),
            Some(64),
            false,
            &empty,
        );
        assert_eq!(
            with_backup,
            CloudRouteDecision::upload(CloudUploadPlan {
                account_id: "acc-1".to_owned(),
                target_scope: CloudTargetScope::All,
                reason: CloudUploadReason::CloudHistoryBackup,
                uncovered_account_peer_ids: IndexSet::new(),
                lan_account_peer_ids: IndexSet::from(["lan-win".to_owned()]),
            })
        );
    }

    #[test]
    fn apple_universal_clipboard_excludes_apple_cloud_devices_and_keeps_non_apple_peers() {
        let apple_only = vec![
            cloud_peer("self-mac", "macos", true),
            cloud_peer("other-mac", "macos", false),
            cloud_peer("my-iphone", "ios", false),
            cloud_peer("my-ipad", "ipados", false),
        ];
        let empty = HashSet::new();
        let skip = PeerRouter::plan_cloud_upload(
            "self-mac",
            false,
            PasteType::TEXT,
            &TargetSelection::exclude_apple_platforms(),
            &empty,
            &PasteSyncConfig::default(),
            &apple_only,
            &policy(false),
            Some(64),
            false,
            &empty,
        );
        assert_eq!(
            skip,
            CloudRouteDecision::Skip(CloudSkipReason::NoEligibleAccountPeers)
        );

        let mut mixed = apple_only;
        mixed.push(cloud_peer("remote-win", "windows", false));
        let upload = PeerRouter::plan_cloud_upload(
            "self-mac",
            false,
            PasteType::TEXT,
            &TargetSelection::exclude_apple_platforms(),
            &empty,
            &PasteSyncConfig::default(),
            &mixed,
            &policy(false),
            Some(64),
            false,
            &empty,
        );
        let plan = upload.upload_plan().expect("must upload for Windows peer");
        assert_eq!(plan.reason, CloudUploadReason::OffLanPeersPresent);
        assert_eq!(
            plan.uncovered_account_peer_ids,
            IndexSet::from(["remote-win".to_owned()])
        );
        assert!(
            !plan
                .target_scope
                .matches_platform_name("other-mac", "macos")
        );
        assert!(!plan.target_scope.matches_platform_name("my-iphone", "ios"));
        assert!(!plan.target_scope.matches_platform_name("my-ipad", "ipados"));
        assert!(
            plan.target_scope
                .matches_platform_name("remote-win", "windows")
        );
    }

    #[test]
    fn remote_origin_never_uploads_and_explicit_target_uses_include_devices_scope() {
        let devices = vec![
            cloud_peer("self-mac", "macos", true),
            cloud_peer("peer-a", "windows", false),
            cloud_peer("peer-b", "linux", false),
        ];
        let empty = HashSet::new();

        assert_eq!(
            PeerRouter::plan_cloud_upload(
                "self-mac",
                true,
                PasteType::TEXT,
                &TargetSelection::AllEligible,
                &empty,
                &PasteSyncConfig::default(),
                &devices,
                &policy(true),
                Some(64),
                false,
                &empty,
            ),
            CloudRouteDecision::Skip(CloudSkipReason::RemoteOrigin)
        );

        let explicit = PeerRouter::plan_cloud_upload(
            "self-mac",
            false,
            PasteType::TEXT,
            &TargetSelection::explicit_or_none(["peer-a".to_owned()]),
            &empty,
            &PasteSyncConfig::default(),
            &devices,
            &policy(false),
            Some(64),
            true,
            &empty,
        );
        assert_eq!(
            explicit.upload_plan().unwrap().target_scope,
            CloudTargetScope::include_devices(["peer-a"])
        );
    }

    #[test]
    fn lan_failure_fallback_plans_only_for_failed_account_peers_respecting_allow_send() {
        let devices = vec![
            cloud_peer("self-mac", "macos", true),
            cloud_peer("acc-win", "windows", false),
            cloud_peer("acc-linux-muted", "linux", false),
        ];
        let disallowed = HashSet::from(["acc-linux-muted".to_owned()]);
        let failed = HashSet::from(["acc-win".to_owned(), "non-account-ext".to_owned()]);

        let decision = PeerRouter::plan_lan_failure_fallback(
            "self-mac",
            false,
            PasteType::TEXT,
            &TargetSelection::AllEligible,
            &failed,
            &PasteSyncConfig::default(),
            &devices,
            &policy(false),
            Some(128),
            false,
            &disallowed,
        );
        let plan = decision.upload_plan().expect("fallback should upload");
        assert_eq!(plan.reason, CloudUploadReason::LanFailureFallback);
        // Because acc-linux-muted has allow_send=false, scope narrows to IncludeDevices([acc-win]).
        assert_eq!(
            plan.target_scope,
            CloudTargetScope::include_devices(["acc-win"])
        );
    }

    #[test]
    fn auto_upload_threshold_skips_large_auto_media_unless_explicitly_bypassed() {
        let devices = vec![
            cloud_peer("self-mac", "macos", true),
            cloud_peer("remote-win", "windows", false),
        ];
        let empty = HashSet::new();
        let mut auto_policy = policy(false);
        auto_policy.auto_upload_max_bytes = 10 * 1024 * 1024;

        let skipped = PeerRouter::plan_cloud_upload(
            "self-mac",
            false,
            PasteType::FILE,
            &TargetSelection::AllEligible,
            &empty,
            &PasteSyncConfig::default(),
            &devices,
            &auto_policy,
            Some(12 * 1024 * 1024),
            false,
            &empty,
        );
        assert_eq!(
            skipped,
            CloudRouteDecision::Skip(CloudSkipReason::ExceedsAutoUploadThreshold)
        );

        // Text/non-media items are governed by max_non_file_bytes, not the media threshold.
        auto_policy.auto_upload_max_bytes = 1024;
        let text_upload = PeerRouter::plan_cloud_upload(
            "self-mac",
            false,
            PasteType::TEXT,
            &TargetSelection::AllEligible,
            &empty,
            &PasteSyncConfig::default(),
            &devices,
            &auto_policy,
            Some(2048),
            false,
            &empty,
        );
        assert!(text_upload.upload_plan().is_some());

        // Manual send bypasses the auto-upload threshold while still enforcing hard limits.
        let mut manual_policy = policy(false);
        manual_policy.auto_upload_max_bytes = 10 * 1024 * 1024;
        manual_policy.bypass_auto_size_threshold = true;
        let manual_upload = PeerRouter::plan_cloud_upload(
            "self-mac",
            false,
            PasteType::FILE,
            &TargetSelection::AllEligible,
            &empty,
            &PasteSyncConfig::default(),
            &devices,
            &manual_policy,
            Some(12 * 1024 * 1024),
            true,
            &empty,
        );
        assert!(manual_upload.upload_plan().is_some());

        let hard_limit_skip = PeerRouter::plan_cloud_upload(
            "self-mac",
            false,
            PasteType::FILE,
            &TargetSelection::AllEligible,
            &empty,
            &PasteSyncConfig::default(),
            &devices,
            &manual_policy,
            Some(101 * 1024 * 1024),
            true,
            &empty,
        );
        assert_eq!(
            hard_limit_skip,
            CloudRouteDecision::Skip(CloudSkipReason::ExceedsHardLimit)
        );
    }

    #[test]
    fn cloud_extension_device_receives_text_and_media_without_lan_extension_file_block() {
        let devices = vec![
            cloud_peer("self-mac", "macos", true),
            cloud_peer("ext-chrome-1", "extension", false),
        ];
        let empty = HashSet::new();

        // Pure-cloud extension peer is off-LAN and eligible for text, image, and file cloud sync.
        for paste_type in [PasteType::TEXT, PasteType::IMAGE, PasteType::FILE] {
            let decision = PeerRouter::plan_cloud_upload(
                "self-mac",
                false,
                paste_type,
                &TargetSelection::AllEligible,
                &empty,
                &PasteSyncConfig::default(),
                &devices,
                &policy(false),
                Some(2048),
                false,
                &empty,
            );
            let plan = decision
                .upload_plan()
                .unwrap_or_else(|| panic!("expected upload for {paste_type:?}"));
            assert_eq!(plan.reason, CloudUploadReason::OffLanPeersPresent);
            assert_eq!(
                plan.uncovered_account_peer_ids,
                IndexSet::from(["ext-chrome-1".to_owned()])
            );
            assert_eq!(plan.target_scope, CloudTargetScope::All);
        }

        // Apple Universal Clipboard exclusion keeps `platform: "extension"` eligible.
        let non_apple = PeerRouter::plan_cloud_upload(
            "self-mac",
            false,
            PasteType::TEXT,
            &TargetSelection::exclude_apple_platforms(),
            &empty,
            &PasteSyncConfig::default(),
            &devices,
            &policy(false),
            Some(128),
            false,
            &empty,
        );
        let plan = non_apple
            .upload_plan()
            .expect("extension peer must remain eligible for non-Apple cloud upload");
        assert!(
            plan.target_scope
                .matches_platform_name("ext-chrome-1", "extension")
        );

        // Excluding ChromeExtension emits canonical `"extension"` wire token and filters the peer.
        let exclude_ext_selection =
            TargetSelection::ExcludePlatforms(HashSet::from([Platform::named(
                Platform::CHROME_EXTENSION,
            )]));
        let skipped = PeerRouter::plan_cloud_upload(
            "self-mac",
            false,
            PasteType::TEXT,
            &exclude_ext_selection,
            &empty,
            &PasteSyncConfig::default(),
            &devices,
            &policy(false),
            Some(128),
            false,
            &empty,
        );
        assert_eq!(
            skipped,
            CloudRouteDecision::Skip(CloudSkipReason::NoEligibleAccountPeers)
        );
        assert_eq!(
            exclude_platforms_scope(&HashSet::from([Platform::named(
                Platform::CHROME_EXTENSION,
            )])),
            CloudTargetScope::exclude_platforms(["extension"])
        );
    }
}
