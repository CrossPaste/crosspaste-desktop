//! Pure Sans-I/O outbound sync target selection ([`TargetSelection`]) and unified target
//! planning ([`SyncTargetPlanner`]) shared across local auto-sync, explicit manual sends,
//! and cross-subnet clipboard relay.
//!
//! No async runtime, network I/O, storage DAO, or wall-clock calls belong here; all I/O shells
//! resolve peer snapshots and hostnames first and delegate every routing/eligibility decision
//! to [`SyncTargetPlanner`].

use std::collections::{BTreeSet, HashSet};

use crosspaste_core::dto::sync::HostInfo;
use crosspaste_core::exception::StandardErrorCode as Code;
use crosspaste_core::paste::{PasteData, PasteItem};
use crosspaste_core::platform::Platform;
use crosspaste_storage::sync::{SyncRuntimeInfo, sync_state};

use crate::config::PasteSyncConfig;
use crate::net::HostAndPort;
use crate::net::sync_api::VersionRelation;

/// Strongly typed representation of which peers a local paste should be synced to.
///
/// Replaces the ambiguous `Option<HashSet<String>>` where `None` meant "all eligible peers"
/// and `Some(empty)` conflated "explicitly suppress sync" (e.g. RustDesk `LocalOnly`) with
/// "LAN-only platform filtering eliminated every currently paired peer" (e.g. Apple Universal
/// Clipboard when only Apple LAN peers are paired, which must NOT suppress future non-Apple
/// cloud peers).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum TargetSelection {
    /// Sync to every eligible peer.
    #[default]
    AllEligible,
    /// Sync to every eligible peer whose platform family is NOT in this set.
    ///
    /// Matching normalizes platform tokens so LAN wire values (`Macos`, `iPhone`, `iPad`) and
    /// cloud tokens (`macos`, `ios`, `ipados`) behave identically regardless of `arch`/`version`.
    ExcludePlatforms(HashSet<Platform>),
    /// Sync only to the explicitly chosen `app_instance_id`s.
    Explicit(HashSet<String>),
    /// Do not enqueue or dispatch any outbound sync (persist locally only).
    None,
}

impl TargetSelection {
    /// Apple platform set matching [`Platform::is_apple`] (`Macos`, `iPhone`, `iPad`).
    pub fn apple_platforms() -> HashSet<Platform> {
        HashSet::from([
            Platform::named(Platform::MACOS),
            Platform::named(Platform::IPHONE),
            Platform::named(Platform::IPAD),
        ])
    }

    /// Selection used for Apple Universal Clipboard and Xcode Device Sync items so we do not
    /// echo back to Apple peers while keeping non-Apple LAN and future cloud peers eligible.
    pub fn exclude_apple_platforms() -> Self {
        Self::ExcludePlatforms(Self::apple_platforms())
    }

    /// Converts explicit target IDs into [`Self::Explicit`], or [`Self::None`] when empty.
    pub fn explicit_or_none(app_instance_ids: impl IntoIterator<Item = String>) -> Self {
        let ids: HashSet<String> = app_instance_ids.into_iter().collect();
        if ids.is_empty() {
            Self::None
        } else {
            Self::Explicit(ids)
        }
    }

    /// Converts legacy `Option<HashSet<String>>` (`None` = all eligible, `Some(empty)` = none,
    /// `Some(non_empty)` = explicit) into a strongly typed [`TargetSelection`].
    pub fn from_legacy_target_ids(target_ids: Option<HashSet<String>>) -> Self {
        match target_ids {
            Option::None => Self::AllEligible,
            Some(ids) => Self::explicit_or_none(ids),
        }
    }

    /// Whether this selection may produce at least one target on any transport channel
    /// (LAN or future cloud).
    ///
    /// [`Self::ExcludePlatforms`] always returns `true` even when no currently paired LAN peer
    /// survives the platform filter, avoiding the legacy `emptySet()` trap.
    pub fn can_dispatch(&self) -> bool {
        match self {
            Self::AllEligible | Self::ExcludePlatforms(_) => true,
            Self::Explicit(ids) => !ids.is_empty(),
            Self::None => false,
        }
    }

    /// Returns whether a peer identified by `app_instance_id` and `platform` matches this
    /// selection.
    pub fn matches(&self, app_instance_id: &str, platform: &Platform) -> bool {
        self.matches_platform_name(app_instance_id, &platform.name)
    }

    /// Returns whether a peer identified by `app_instance_id` and wire/cloud `platform_name`
    /// matches this selection.
    pub fn matches_platform_name(&self, app_instance_id: &str, platform_name: &str) -> bool {
        match self {
            Self::AllEligible => true,
            Self::ExcludePlatforms(excluded) => {
                if excluded.is_empty() {
                    return true;
                }
                let candidate = Platform::normalize_token(platform_name);
                !excluded
                    .iter()
                    .any(|plat| Platform::normalize_token(&plat.name) == candidate)
            }
            Self::Explicit(ids) => ids.contains(app_instance_id),
            Self::None => false,
        }
    }
}

/// Snapshot of a paired LAN peer evaluated by [`SyncTargetPlanner`].
#[derive(Debug, Clone, Copy)]
pub struct LanPeerCandidate<'a> {
    pub info: &'a SyncRuntimeInfo,
    pub version_relation: VersionRelation,
}

/// Snapshot of a candidate downstream relay peer with its optional resolved numeric [`HostInfo`].
#[derive(Debug, Clone, Copy)]
pub struct RelayPeerCandidate<'a> {
    pub info: &'a SyncRuntimeInfo,
    pub version_relation: Option<VersionRelation>,
    pub resolved_host: Option<&'a HostInfo>,
}

/// Subnet filtering rule derived from the origin of a relayed remote paste.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelaySubnetFilter<'a> {
    /// Non-extension LAN source: requires a resolved source [`HostInfo`] and only relays to
    /// non-extension targets on a different subnet (Chrome extension targets remain exempt).
    /// `None` means the source's host could not be resolved, so no peers are relayed to.
    LanHost(Option<&'a HostInfo>),
    /// Source has no LAN subnet boundary (Chrome extension today; cloud origin in Phase 2):
    /// relays to all eligible LAN peers regardless of subnet.
    NoSubnetFilter,
}

/// Pure output of planning a LAN sync or relay round.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlannedLanSync {
    /// Every LAN peer ID eligible in this round *before* narrowing to `retry_target_ids`.
    pub all_eligible_target_ids: HashSet<String>,
    /// Concrete LAN peers to send to in this attempt.
    pub targets: Vec<SyncRuntimeInfo>,
    /// Outgoing `X-CrossPaste-Relay-Seen` header entries (`None` when the set would exceed
    /// `max_relay_ids` and truncating would risk relay loops).
    pub outgoing_seen: Option<Vec<String>>,
}

impl PlannedLanSync {
    pub fn empty() -> Self {
        Self::default()
    }
}

/// Which manual send route is being planned (`send_local` vs `send_file_paste`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManualSendKind {
    NonFile,
    File,
}

/// Validated target and relay-seen metadata produced by [`SyncTargetPlanner::plan_manual_send`].
#[derive(Debug, Clone, PartialEq)]
pub struct PlannedManualSend<'a> {
    pub paste: &'a PasteData,
    pub peer: &'a SyncRuntimeInfo,
    pub http_address: Option<HostAndPort>,
    pub outgoing_seen: Vec<String>,
}

/// Stateless, pure functional planner consolidating all outbound LAN sync target decisions:
/// - Automatic local clipboard fan-out (`PasteSyncService::sync_local`)
/// - Explicit manual sends (`PasteSyncService::send_local`, `PasteSender::send_file_paste`),
///   preserving `#5472` explicit-override semantics over auto-sync content-type / file-size filters
/// - Cross-subnet clipboard relay (`PasteSyncService::relay`) with Chrome extension exemptions
pub struct SyncTargetPlanner;

impl SyncTargetPlanner {
    /// Whether `info` is eligible as a live LAN delivery target for a paste of type `is_file`.
    pub fn is_lan_peer_eligible(
        local_id: &str,
        info: &SyncRuntimeInfo,
        version_relation: VersionRelation,
        is_file: bool,
    ) -> bool {
        if info.app_instance_id == local_id {
            return false;
        }
        if !info.allow_send
            || info.connect_state != sync_state::CONNECTED
            || version_relation != VersionRelation::EqualTo
        {
            return false;
        }
        // Desktop-to-extension file sends are unsupported.
        if info.platform.is_extension() && is_file {
            return false;
        }
        true
    }

    /// Snapshot-only peer eligibility check (no live `SyncHandler` version relation available).
    pub fn is_snapshot_peer_eligible(info: &SyncRuntimeInfo) -> bool {
        info.allow_send && info.connect_state == sync_state::CONNECTED
    }

    /// Extracts a usable HTTP `host:port` from `peer`, if configured.
    pub fn http_address(peer: &SyncRuntimeInfo) -> Option<HostAndPort> {
        let port = u16::try_from(peer.port).ok().filter(|&port| port > 0)?;
        let host = peer
            .connect_host_address
            .as_deref()
            .filter(|host| !host.is_empty())?;
        Some(HostAndPort::new(host, port))
    }

    /// Fast content/selection pre-check for automatic local sync before enumerating per-peer
    /// runtime snapshots.
    pub fn allows_local_sync(
        paste: &PasteData,
        sync_config: &PasteSyncConfig,
        selection: &TargetSelection,
    ) -> bool {
        !paste.remote && sync_config.allows_paste(paste) && selection.can_dispatch()
    }

    /// Plans LAN targets and `X-CrossPaste-Relay-Seen` entries for an automatic local sync round.
    ///
    /// Enforces:
    /// 1. Local ownership (`!paste.remote`).
    /// 2. Live auto-sync config (`sync_config.allows_paste(paste)`).
    /// 3. [`TargetSelection::can_dispatch`] and per-peer [`TargetSelection::matches`].
    /// 4. Per-peer `allow_send`, `CONNECTED`, `VersionRelation::EqualTo`, and Chrome extension
    ///    non-file restriction.
    /// 5. Computes `all_eligible_target_ids` and `outgoing_seen` over ALL eligible candidates
    ///    before narrowing `targets` to `retry_target_ids` (when `Some`).
    pub fn plan_local_sync(
        local_id: &str,
        paste: &PasteData,
        sync_config: &PasteSyncConfig,
        selection: &TargetSelection,
        retry_target_ids: Option<&HashSet<String>>,
        candidates: &[LanPeerCandidate<'_>],
        max_relay_ids: usize,
    ) -> PlannedLanSync {
        if !Self::allows_local_sync(paste, sync_config, selection) {
            return PlannedLanSync::empty();
        }
        let is_file = paste.is_file_type();
        let eligible: Vec<SyncRuntimeInfo> = candidates
            .iter()
            .filter(|candidate| {
                Self::is_lan_peer_eligible(
                    local_id,
                    candidate.info,
                    candidate.version_relation,
                    is_file,
                ) && selection.matches(&candidate.info.app_instance_id, &candidate.info.platform)
            })
            .map(|candidate| candidate.info.clone())
            .collect();
        if eligible.is_empty() {
            return PlannedLanSync::empty();
        }

        let all_eligible_target_ids: HashSet<String> = eligible
            .iter()
            .map(|peer| peer.app_instance_id.clone())
            .collect();
        let outgoing_seen = build_local_seen_set(
            local_id,
            eligible.iter().map(|peer| peer.app_instance_id.as_str()),
            max_relay_ids,
        );
        let targets = match retry_target_ids {
            Some(retry_ids) => eligible
                .into_iter()
                .filter(|peer| retry_ids.contains(&peer.app_instance_id))
                .collect(),
            Option::None => eligible,
        };

        PlannedLanSync {
            all_eligible_target_ids,
            targets,
            outgoing_seen,
        }
    }

    /// Pre-filters relay candidates before running bounded async hostname resolution so DNS is
    /// never queried for disconnected, disallowed, already-seen, or version-mismatched peers.
    pub fn filter_relay_candidates<'a>(
        local_id: &str,
        source_id: &str,
        paste: &PasteData,
        sync_config: &PasteSyncConfig,
        relay_seen: &BTreeSet<String>,
        candidates: &[RelayPeerCandidate<'a>],
    ) -> Vec<&'a SyncRuntimeInfo> {
        if !sync_config.allows_paste(paste) {
            return Vec::new();
        }
        let paste_is_file = paste.is_file_type();
        candidates
            .iter()
            .filter(|candidate| {
                is_eligible_relay_candidate(
                    local_id,
                    source_id,
                    candidate.info,
                    relay_seen,
                    paste_is_file,
                    candidate.version_relation,
                )
            })
            .map(|candidate| candidate.info)
            .collect()
    }

    /// Plans downstream LAN relay targets and `X-CrossPaste-Relay-Seen` entries for a landed
    /// remote paste.
    ///
    /// Enforces:
    /// 1. Live auto-sync config (`sync_config.allows_paste(paste)`).
    /// 2. Loop avoidance (`peer != local_id && peer != source_id && !seen.contains(peer)`).
    /// 3. Per-peer `allow_send`, `CONNECTED`, `VersionRelation::EqualTo`, and Chrome extension
    ///    non-file restriction.
    /// 4. Cross-subnet filtering via [`RelaySubnetFilter`] with Chrome extension exemption
    ///    (either source or target being an extension bypasses subnet comparison).
    /// 5. Loop-safe `outgoing_seen` bounding (`None` if adding hops exceeds `max_relay_ids`).
    #[allow(clippy::too_many_arguments)]
    pub fn plan_relay_sync(
        local_id: &str,
        source_id: &str,
        paste: &PasteData,
        sync_config: &PasteSyncConfig,
        relay_seen: &BTreeSet<String>,
        subnet_filter: RelaySubnetFilter<'_>,
        candidates: &[RelayPeerCandidate<'_>],
        max_relay_ids: usize,
    ) -> PlannedLanSync {
        if !sync_config.allows_paste(paste) {
            return PlannedLanSync::empty();
        }
        let (source_is_unconstrained, source_host) = match subnet_filter {
            RelaySubnetFilter::NoSubnetFilter => (true, Option::None),
            RelaySubnetFilter::LanHost(Some(host)) => (false, Some(host)),
            RelaySubnetFilter::LanHost(Option::None) => return PlannedLanSync::empty(),
        };
        let paste_is_file = paste.is_file_type();
        let targets: Vec<SyncRuntimeInfo> = candidates
            .iter()
            .filter(|candidate| {
                is_eligible_relay_candidate(
                    local_id,
                    source_id,
                    candidate.info,
                    relay_seen,
                    paste_is_file,
                    candidate.version_relation,
                ) && should_relay_to_peer(
                    source_is_unconstrained,
                    candidate.info.platform.is_extension(),
                    source_host,
                    candidate.resolved_host,
                )
            })
            .map(|candidate| candidate.info.clone())
            .collect();
        let all_eligible_target_ids: HashSet<String> = targets
            .iter()
            .map(|peer| peer.app_instance_id.clone())
            .collect();
        let outgoing_seen = build_relay_seen_set(
            relay_seen.clone(),
            local_id,
            source_id,
            targets.iter().map(|peer| peer.app_instance_id.clone()),
            max_relay_ids,
        );
        PlannedLanSync {
            all_eligible_target_ids,
            targets,
            outgoing_seen,
        }
    }

    /// Plans an explicit manual send ("Sync to", CLI `send-file`).
    ///
    /// Intentionally **overrides** auto-sync `PasteSyncConfig` (`sync.contentTypes` and
    /// `sync.fileSizeLimit`, `#5472`) while preserving local ownership (`!paste.remote`),
    /// per-device `allow_send`, `CONNECTED` state, and file/non-file transport constraints.
    pub fn plan_manual_send<'a>(
        local_id: &str,
        paste: Option<&'a PasteData>,
        peer: Option<&'a SyncRuntimeInfo>,
        selection: &TargetSelection,
        kind: ManualSendKind,
    ) -> Result<PlannedManualSend<'a>, Code> {
        Self::plan_manual_send_with_policy(local_id, paste, peer, selection, kind, Option::None)
    }

    /// Plans a targeted send with an optional live [`PasteSyncConfig`] policy check.
    ///
    /// Explicit human manual sends ("Sync to" / CLI `send-file`) pass `sync_policy = None` to
    /// override auto-sync content-type and file-size filters (`#5472`) while enforcing per-device
    /// `allow_send` and `CONNECTED` state; unauthenticated MCP callers (`#5505`) pass
    /// `sync_policy = Some(&config)` to enforce live sync policy.
    pub fn plan_manual_send_with_policy<'a>(
        local_id: &str,
        paste: Option<&'a PasteData>,
        peer: Option<&'a SyncRuntimeInfo>,
        selection: &TargetSelection,
        kind: ManualSendKind,
        sync_policy: Option<&PasteSyncConfig>,
    ) -> Result<PlannedManualSend<'a>, Code> {
        let peer = peer.ok_or(Code::NOT_FOUND_APP_INSTANCE_ID)?;
        if !selection.can_dispatch() || !selection.matches(&peer.app_instance_id, &peer.platform) {
            return Err(Code::NOT_FOUND_APP_INSTANCE_ID);
        }

        match kind {
            ManualSendKind::NonFile => {
                let paste = paste
                    .filter(|paste| !paste.remote)
                    .ok_or(Code::SYNC_PASTE_NOT_FOUND_DATA)?;
                if paste.is_file_type()
                    || paste.paste_appear_item.as_ref().is_some_and(|item| {
                        matches!(item, PasteItem::Files(_) | PasteItem::Images(_))
                    })
                {
                    return Err(Code::SYNC_PASTE_NOT_FOUND_RESOURCE);
                }
                if let Some(config) = sync_policy
                    && !config.allows_paste(paste)
                {
                    return Err(Code::SYNC_NOT_ALLOW_SEND_BY_APP);
                }
                if !peer.allow_send {
                    return Err(Code::SYNC_NOT_ALLOW_SEND_BY_USER);
                }
                if peer.connect_state != sync_state::CONNECTED {
                    return Err(Code::CANT_GET_SYNC_ADDRESS);
                }
                Ok(PlannedManualSend {
                    paste,
                    peer,
                    http_address: Self::http_address(peer),
                    outgoing_seen: vec![local_id.to_owned(), peer.app_instance_id.clone()],
                })
            }
            ManualSendKind::File => {
                if !peer.allow_send {
                    return Err(Code::SYNC_NOT_ALLOW_SEND_BY_USER);
                }
                if peer.connect_state != sync_state::CONNECTED {
                    return Err(Code::CANT_GET_SYNC_ADDRESS);
                }
                let address = Self::http_address(peer).ok_or(Code::CANT_GET_SYNC_ADDRESS)?;
                let paste = paste
                    .filter(|paste| !paste.remote)
                    .ok_or(Code::SYNC_PASTE_NOT_FOUND_DATA)?;
                if !paste.is_file_type() {
                    return Err(Code::PUSH_NOT_FILE_TYPE);
                }
                if let Some(config) = sync_policy
                    && !config.allows_paste(paste)
                {
                    return Err(Code::SYNC_NOT_ALLOW_SEND_BY_APP);
                }
                Ok(PlannedManualSend {
                    paste,
                    peer,
                    http_address: Some(address),
                    outgoing_seen: vec![local_id.to_owned(), peer.app_instance_id.clone()],
                })
            }
        }
    }

    /// Plans direct-push LAN targets from persisted [`SyncRuntimeInfo`] snapshots.
    pub fn plan_direct_push_targets(
        peers: &[SyncRuntimeInfo],
        selection: &TargetSelection,
    ) -> Vec<SyncRuntimeInfo> {
        if !selection.can_dispatch() {
            return Vec::new();
        }
        peers
            .iter()
            .filter(|peer| {
                Self::is_snapshot_peer_eligible(peer)
                    && selection.matches(&peer.app_instance_id, &peer.platform)
            })
            .cloned()
            .collect()
    }
}

pub(crate) fn is_eligible_relay_candidate(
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
/// the source has no subnet constraint or target is a Chrome extension; otherwise only across
/// different subnets).
pub(crate) fn should_relay_to_peer(
    source_is_unconstrained: bool,
    target_is_extension: bool,
    source_host: Option<&HostInfo>,
    target_host: Option<&HostInfo>,
) -> bool {
    if source_is_unconstrained || target_is_extension {
        return true;
    }
    match (source_host, target_host) {
        (Some(src), Some(dst)) => !src.filter(&dst.host_address),
        _ => false,
    }
}

/// Builds the `X-CrossPaste-Relay-Seen` peer list for a local fan-out round, returning `None`
/// if it exceeds `max_relay_ids`.
pub(crate) fn build_local_seen_set<'a>(
    local_id: &str,
    pending_peer_ids: impl Iterator<Item = &'a str>,
    max_relay_ids: usize,
) -> Option<Vec<String>> {
    let mut seen = BTreeSet::new();
    seen.insert(local_id.to_owned());
    seen.extend(pending_peer_ids.map(str::to_owned));
    (seen.len() <= max_relay_ids).then(|| seen.into_iter().collect())
}

/// Builds the outgoing relay-seen hop list, returning `None` if adding this hop or its targets
/// would exceed `max_relay_ids` (truncating would forget earlier hops and risk loops).
pub(crate) fn build_relay_seen_set(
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

#[cfg(test)]
mod tests {
    use crosspaste_core::paste::{FileInfoTree, PasteType, create};
    use indexmap::IndexMap;

    use super::*;

    fn platform(name: &str) -> Platform {
        Platform {
            name: name.into(),
            arch: "arm64".into(),
            bit_mode: 64,
            version: "15.0".into(),
        }
    }

    fn peer(id: &str, host: Option<&str>, platform_name: &str) -> SyncRuntimeInfo {
        SyncRuntimeInfo {
            app_instance_id: id.into(),
            app_version: "3.0.0".into(),
            user_name: "user".into(),
            device_id: format!("dev-{id}"),
            device_name: format!("Device {id}"),
            platform: platform(platform_name),
            host_info_list: Vec::new(),
            port: 13129,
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

    fn text_paste(remote: bool) -> PasteData {
        let item = PasteItem::Text(create::text(vec!["text".into()], "hello".into(), None));
        PasteData {
            id: 10,
            app_instance_id: if remote { "peer-src" } else { "local" }.into(),
            remote,
            paste_type: PasteType::TEXT.code,
            hash: item.hash().to_owned(),
            size: item.size(),
            paste_appear_item: Some(item),
            ..PasteData::default()
        }
    }

    fn file_paste(remote: bool, size: i64) -> PasteData {
        let files = create::files(
            vec!["files".into()],
            None,
            vec!["a.bin".into()],
            IndexMap::from([(
                "a.bin".into(),
                FileInfoTree::File {
                    size,
                    hash: "h".into(),
                },
            )]),
            None,
        );
        PasteData {
            id: 11,
            app_instance_id: if remote { "peer-src" } else { "local" }.into(),
            remote,
            paste_type: PasteType::FILE.code,
            hash: files.hash.clone(),
            size,
            paste_appear_item: Some(PasteItem::Files(files)),
            ..PasteData::default()
        }
    }

    fn host_info(ip: &str, prefix: i16) -> HostInfo {
        HostInfo {
            network_prefix_length: prefix,
            host_address: ip.into(),
            last_seen: 0,
        }
    }

    #[test]
    fn apple_universal_clipboard_exclude_platforms_stays_dispatchable_and_matches_cross_channel_tokens()
     {
        let selection = TargetSelection::exclude_apple_platforms();
        assert!(
            selection.can_dispatch(),
            "ExcludePlatforms must remain dispatchable even when zero LAN peers survive"
        );
        assert!(!selection.matches("mac-1", &platform(Platform::MACOS)));
        assert!(!selection.matches("iphone-1", &platform(Platform::IPHONE)));
        assert!(!selection.matches("ipad-1", &platform(Platform::IPAD)));
        // Cloud wire tokens normalize identically to LAN platform names.
        assert!(!selection.matches_platform_name("ios-cloud", "ios"));
        assert!(!selection.matches_platform_name("ipados-cloud", "ipados"));
        assert!(!selection.matches_platform_name("mac-cloud", "macos"));
        assert!(selection.matches("win-1", &platform(Platform::WINDOWS)));
        assert!(selection.matches("linux-1", &platform(Platform::LINUX)));
        assert!(selection.matches("android-1", &platform(Platform::ANDROID)));
        assert!(selection.matches("ext-1", &platform(Platform::CHROME_EXTENSION)));

        // When only Apple LAN peers are paired, LAN targets are empty without suppressing dispatch.
        let iphone = peer("iphone", Some("10.0.0.2"), Platform::IPHONE);
        let mac = peer("mac", Some("10.0.0.3"), Platform::MACOS);
        let only_apple_plan = SyncTargetPlanner::plan_local_sync(
            "local",
            &text_paste(false),
            &PasteSyncConfig::default(),
            &selection,
            Option::None,
            &[
                LanPeerCandidate {
                    info: &iphone,
                    version_relation: VersionRelation::EqualTo,
                },
                LanPeerCandidate {
                    info: &mac,
                    version_relation: VersionRelation::EqualTo,
                },
            ],
            256,
        );
        assert!(only_apple_plan.targets.is_empty());

        // When a non-Apple peer is also present, only the non-Apple peer is selected.
        let win = peer("win", Some("10.0.0.4"), Platform::WINDOWS);
        let mixed_plan = SyncTargetPlanner::plan_local_sync(
            "local",
            &text_paste(false),
            &PasteSyncConfig::default(),
            &selection,
            Option::None,
            &[
                LanPeerCandidate {
                    info: &iphone,
                    version_relation: VersionRelation::EqualTo,
                },
                LanPeerCandidate {
                    info: &win,
                    version_relation: VersionRelation::EqualTo,
                },
            ],
            256,
        );
        assert_eq!(
            mixed_plan
                .targets
                .iter()
                .map(|p| p.app_instance_id.as_str())
                .collect::<Vec<_>>(),
            vec!["win"]
        );
        assert_eq!(
            mixed_plan.outgoing_seen,
            Some(vec!["local".to_owned(), "win".to_owned()])
        );
    }

    #[test]
    fn retry_subset_narrows_targets_while_preserving_full_outgoing_seen() {
        let p1 = peer("p1", Some("10.0.0.2"), Platform::WINDOWS);
        let p2 = peer("p2", Some("10.0.0.3"), Platform::LINUX);
        let retry = HashSet::from(["p2".to_owned()]);
        let plan = SyncTargetPlanner::plan_local_sync(
            "local",
            &text_paste(false),
            &PasteSyncConfig::default(),
            &TargetSelection::AllEligible,
            Some(&retry),
            &[
                LanPeerCandidate {
                    info: &p1,
                    version_relation: VersionRelation::EqualTo,
                },
                LanPeerCandidate {
                    info: &p2,
                    version_relation: VersionRelation::EqualTo,
                },
            ],
            256,
        );
        assert_eq!(
            plan.all_eligible_target_ids,
            HashSet::from(["p1".to_owned(), "p2".to_owned()])
        );
        assert_eq!(
            plan.targets
                .iter()
                .map(|p| p.app_instance_id.as_str())
                .collect::<Vec<_>>(),
            vec!["p2"]
        );
        assert_eq!(
            plan.outgoing_seen,
            Some(vec!["local".to_owned(), "p1".to_owned(), "p2".to_owned()])
        );
    }

    #[test]
    fn manual_send_overrides_auto_sync_filters_while_enforcing_allow_send_and_connected() {
        let mut win = peer("win", Some("10.0.0.2"), Platform::WINDOWS);
        let text = text_paste(false);
        let big_file = file_paste(false, 500 * 1024 * 1024);

        // Auto-sync blocks text & oversized files when config disables them.
        let restrictive = PasteSyncConfig {
            enable_sync_text: false,
            enable_sync_file: false,
            enabled_sync_file_size_limit: true,
            max_sync_file_size: 1,
            ..PasteSyncConfig::default()
        };
        assert!(
            SyncTargetPlanner::plan_local_sync(
                "local",
                &text,
                &restrictive,
                &TargetSelection::AllEligible,
                Option::None,
                &[LanPeerCandidate {
                    info: &win,
                    version_relation: VersionRelation::EqualTo,
                }],
                256,
            )
            .targets
            .is_empty()
        );
        assert!(
            SyncTargetPlanner::plan_local_sync(
                "local",
                &big_file,
                &restrictive,
                &TargetSelection::AllEligible,
                Option::None,
                &[LanPeerCandidate {
                    info: &win,
                    version_relation: VersionRelation::EqualTo,
                }],
                256,
            )
            .targets
            .is_empty()
        );

        // Explicit manual send succeeds regardless of restrictive auto-sync config (#5472).
        let explicit = TargetSelection::explicit_or_none(["win".to_owned()]);
        let manual_text = SyncTargetPlanner::plan_manual_send(
            "local",
            Some(&text),
            Some(&win),
            &explicit,
            ManualSendKind::NonFile,
        )
        .unwrap();
        assert_eq!(manual_text.peer.app_instance_id, "win");
        assert_eq!(manual_text.outgoing_seen, vec!["local", "win"]);

        let manual_file = SyncTargetPlanner::plan_manual_send(
            "local",
            Some(&big_file),
            Some(&win),
            &explicit,
            ManualSendKind::File,
        )
        .unwrap();
        assert_eq!(
            manual_file.http_address,
            Some(HostAndPort::new("10.0.0.2", 13129))
        );

        // Policy-bound targeted sends (e.g. MCP callers) enforce restrictive auto-sync config (#5505).
        assert_eq!(
            SyncTargetPlanner::plan_manual_send_with_policy(
                "local",
                Some(&text),
                Some(&win),
                &explicit,
                ManualSendKind::NonFile,
                Some(&restrictive),
            ),
            Err(Code::SYNC_NOT_ALLOW_SEND_BY_APP)
        );
        assert_eq!(
            SyncTargetPlanner::plan_manual_send_with_policy(
                "local",
                Some(&big_file),
                Some(&win),
                &explicit,
                ManualSendKind::File,
                Some(&restrictive),
            ),
            Err(Code::SYNC_NOT_ALLOW_SEND_BY_APP)
        );

        // Per-device `allow_send = false` still blocks explicit manual sends.
        win.allow_send = false;
        assert_eq!(
            SyncTargetPlanner::plan_manual_send(
                "local",
                Some(&text),
                Some(&win),
                &explicit,
                ManualSendKind::NonFile,
            ),
            Err(Code::SYNC_NOT_ALLOW_SEND_BY_USER)
        );
        assert_eq!(
            SyncTargetPlanner::plan_manual_send(
                "local",
                Some(&big_file),
                Some(&win),
                &explicit,
                ManualSendKind::File,
            ),
            Err(Code::SYNC_NOT_ALLOW_SEND_BY_USER)
        );

        // Disconnected peer is still rejected.
        win.allow_send = true;
        win.connect_state = sync_state::DISCONNECTED;
        assert_eq!(
            SyncTargetPlanner::plan_manual_send(
                "local",
                Some(&text),
                Some(&win),
                &explicit,
                ManualSendKind::NonFile,
            ),
            Err(Code::CANT_GET_SYNC_ADDRESS)
        );
        assert_eq!(
            SyncTargetPlanner::plan_manual_send(
                "local",
                Some(&big_file),
                Some(&win),
                &explicit,
                ManualSendKind::File,
            ),
            Err(Code::CANT_GET_SYNC_ADDRESS)
        );
    }

    #[test]
    fn manual_non_file_send_allows_mixed_html_paste_with_companion_image() {
        let companion_image = PasteItem::Images(create::files(
            vec![],
            None,
            vec!["app/1/preview.png".into()],
            IndexMap::from([(
                "preview.png".into(),
                FileInfoTree::File {
                    size: 128,
                    hash: "img".into(),
                },
            )]),
            None,
        ));
        let mixed_html = PasteData {
            id: 1,
            paste_type: PasteType::HTML.code,
            paste_appear_item: Some(PasteItem::Html(create::html(
                vec![],
                "<table></table>".into(),
                None,
            ))),
            paste_collection: crosspaste_core::paste::PasteCollection {
                paste_items: vec![companion_image.clone()],
            },
            ..PasteData::default()
        };
        let target = peer("peer-1", Some("10.0.0.2"), Platform::MACOS);
        let explicit = TargetSelection::explicit_or_none(["peer-1".to_owned()]);

        assert!(
            SyncTargetPlanner::plan_manual_send(
                "local",
                Some(&mixed_html),
                Some(&target),
                &explicit,
                ManualSendKind::NonFile,
            )
            .is_ok()
        );

        // True file/image primary paste still routes through file push, not non-file send_local.
        let image_primary = PasteData {
            id: 2,
            paste_type: PasteType::IMAGE.code,
            paste_appear_item: Some(companion_image),
            ..PasteData::default()
        };
        assert_eq!(
            SyncTargetPlanner::plan_manual_send(
                "local",
                Some(&image_primary),
                Some(&target),
                &explicit,
                ManualSendKind::NonFile,
            ),
            Err(Code::SYNC_PASTE_NOT_FOUND_RESOURCE)
        );
    }

    #[test]
    fn relay_planner_enforces_subnet_filter_and_chrome_extension_exemption() {
        let same_subnet_peer = peer("same-sub", Some("192.168.1.9"), Platform::WINDOWS);
        let other_subnet_peer = peer("other-sub", Some("10.0.0.9"), Platform::LINUX);
        let seen_peer = peer("already-seen", Some("172.16.0.9"), Platform::MACOS);
        let ext_peer = peer("chrome-ext", Option::None, Platform::CHROME_EXTENSION);

        let src_host = host_info("192.168.1.5", 24);
        let same_host = host_info("192.168.1.9", 24);
        let other_host = host_info("10.0.0.9", 24);
        let seen_host = host_info("172.16.0.9", 24);

        let seen = BTreeSet::from(["already-seen".to_owned()]);
        let candidates = [
            RelayPeerCandidate {
                info: &same_subnet_peer,
                version_relation: Some(VersionRelation::EqualTo),
                resolved_host: Some(&same_host),
            },
            RelayPeerCandidate {
                info: &other_subnet_peer,
                version_relation: Some(VersionRelation::EqualTo),
                resolved_host: Some(&other_host),
            },
            RelayPeerCandidate {
                info: &seen_peer,
                version_relation: Some(VersionRelation::EqualTo),
                resolved_host: Some(&seen_host),
            },
            RelayPeerCandidate {
                info: &ext_peer,
                version_relation: Some(VersionRelation::EqualTo),
                resolved_host: Option::None,
            },
        ];

        // 1. LAN non-extension source relays text to cross-subnet peer AND Chrome extension,
        //    skipping same-subnet and already-seen peers.
        let lan_plan = SyncTargetPlanner::plan_relay_sync(
            "local",
            "peer-src",
            &text_paste(true),
            &PasteSyncConfig::default(),
            &seen,
            RelaySubnetFilter::LanHost(Some(&src_host)),
            &candidates,
            256,
        );
        let ids: HashSet<&str> = lan_plan
            .targets
            .iter()
            .map(|p| p.app_instance_id.as_str())
            .collect();
        assert_eq!(ids, HashSet::from(["other-sub", "chrome-ext"]));
        assert_eq!(
            lan_plan.outgoing_seen,
            Some(vec![
                "already-seen".to_owned(),
                "chrome-ext".to_owned(),
                "local".to_owned(),
                "other-sub".to_owned(),
                "peer-src".to_owned(),
            ])
        );

        // 2. File paste relay never includes Chrome extension targets.
        let file_plan = SyncTargetPlanner::plan_relay_sync(
            "local",
            "peer-src",
            &file_paste(true, 1024),
            &PasteSyncConfig::default(),
            &seen,
            RelaySubnetFilter::LanHost(Some(&src_host)),
            &candidates,
            256,
        );
        assert_eq!(
            file_plan
                .targets
                .iter()
                .map(|p| p.app_instance_id.as_str())
                .collect::<Vec<_>>(),
            vec!["other-sub"]
        );

        // 3. Chrome extension (or future cloud) source bypasses subnet filtering for all eligible peers.
        let ext_src_plan = SyncTargetPlanner::plan_relay_sync(
            "local",
            "ext-src",
            &text_paste(true),
            &PasteSyncConfig::default(),
            &seen,
            RelaySubnetFilter::NoSubnetFilter,
            &candidates,
            256,
        );
        let ext_ids: HashSet<&str> = ext_src_plan
            .targets
            .iter()
            .map(|p| p.app_instance_id.as_str())
            .collect();
        assert_eq!(
            ext_ids,
            HashSet::from(["same-sub", "other-sub", "chrome-ext"])
        );

        // 4. Unresolved LAN source host yields zero relay targets (never guesses subnet).
        let unresolved = SyncTargetPlanner::plan_relay_sync(
            "local",
            "peer-src",
            &text_paste(true),
            &PasteSyncConfig::default(),
            &seen,
            RelaySubnetFilter::LanHost(Option::None),
            &candidates,
            256,
        );
        assert!(unresolved.targets.is_empty());
    }

    #[test]
    fn target_selection_variants_and_all_seven_auto_sync_content_toggles() {
        assert!(TargetSelection::AllEligible.can_dispatch());
        assert!(TargetSelection::exclude_apple_platforms().can_dispatch());
        assert!(TargetSelection::ExcludePlatforms(HashSet::new()).can_dispatch());
        assert!(TargetSelection::Explicit(HashSet::from(["p1".to_owned()])).can_dispatch());
        assert!(!TargetSelection::Explicit(HashSet::new()).can_dispatch());
        assert!(!TargetSelection::None.can_dispatch());
        assert_eq!(
            TargetSelection::from_legacy_target_ids(Option::None),
            TargetSelection::AllEligible
        );
        assert_eq!(
            TargetSelection::from_legacy_target_ids(Some(HashSet::new())),
            TargetSelection::None
        );
        assert_eq!(
            TargetSelection::from_legacy_target_ids(Some(HashSet::from(["p1".to_owned()]))),
            TargetSelection::Explicit(HashSet::from(["p1".to_owned()]))
        );

        let win = peer("win", Some("10.0.0.2"), Platform::WINDOWS);
        let linux = peer("linux", Some("10.0.0.3"), Platform::LINUX);
        let candidates = [
            LanPeerCandidate {
                info: &win,
                version_relation: VersionRelation::EqualTo,
            },
            LanPeerCandidate {
                info: &linux,
                version_relation: VersionRelation::EqualTo,
            },
        ];

        // TargetSelection::None produces empty targets even for valid peers.
        assert!(
            SyncTargetPlanner::plan_local_sync(
                "local",
                &text_paste(false),
                &PasteSyncConfig::default(),
                &TargetSelection::None,
                Option::None,
                &candidates,
                256,
            )
            .targets
            .is_empty()
        );

        // Explicit narrows strictly to the listed peer IDs.
        let explicit_plan = SyncTargetPlanner::plan_local_sync(
            "local",
            &text_paste(false),
            &PasteSyncConfig::default(),
            &TargetSelection::Explicit(HashSet::from(["linux".to_owned()])),
            Option::None,
            &candidates,
            256,
        );
        assert_eq!(
            explicit_plan
                .targets
                .iter()
                .map(|p| p.app_instance_id.as_str())
                .collect::<Vec<_>>(),
            vec!["linux"]
        );

        // Verify all 7 per-type toggles gate auto-sync cleanly.
        type ToggleDisableFn = fn(&mut PasteSyncConfig);
        let typed_cases: [(PasteType, ToggleDisableFn); 7] = [
            (PasteType::TEXT, |c| c.enable_sync_text = false),
            (PasteType::URL, |c| c.enable_sync_url = false),
            (PasteType::HTML, |c| c.enable_sync_html = false),
            (PasteType::RTF, |c| c.enable_sync_rtf = false),
            (PasteType::IMAGE, |c| c.enable_sync_image = false),
            (PasteType::FILE, |c| c.enable_sync_file = false),
            (PasteType::COLOR, |c| c.enable_sync_color = false),
        ];
        for (paste_type, disable_toggle) in typed_cases {
            let paste = PasteData {
                id: 99,
                app_instance_id: "local".into(),
                remote: false,
                paste_type: paste_type.code,
                size: 16,
                ..PasteData::default()
            };
            assert_eq!(
                SyncTargetPlanner::plan_local_sync(
                    "local",
                    &paste,
                    &PasteSyncConfig::default(),
                    &TargetSelection::AllEligible,
                    Option::None,
                    &candidates,
                    256,
                )
                .targets
                .len(),
                2,
                "enabled toggle for {paste_type:?} should include both peers"
            );
            let mut disabled = PasteSyncConfig::default();
            disable_toggle(&mut disabled);
            assert!(
                SyncTargetPlanner::plan_local_sync(
                    "local",
                    &paste,
                    &disabled,
                    &TargetSelection::AllEligible,
                    Option::None,
                    &candidates,
                    256,
                )
                .targets
                .is_empty(),
                "disabled toggle for {paste_type:?} must block auto-sync"
            );
        }
    }
}
