use std::collections::{BTreeMap, HashSet};
use std::net::SocketAddr;

use crosspaste_app::platform_utils::platform;
use crosspaste_core::app_info::AppInfo;
use crosspaste_core::dto::sync::{EndpointInfo, HostInfo, SyncInfo};
use crosspaste_core::platform::Platform;

use super::*;

fn make_paired(id: &str, state: DeviceConnectState) -> DeviceUiModel {
    let lan_online = state == DeviceConnectState::Connected;
    DeviceUiModel {
        app_instance_id: id.into(),
        device_id: format!("dev-{id}"),
        device_name: format!("Device {id}"),
        note_name: None,
        display_name: format!("Device {id}"),
        platform_kind: DevicePlatformKind::Macos,
        platform_display_name: "macOS".into(),
        platform_version: "15.0".into(),
        arch: "aarch64".into(),
        channel: DeviceTransportChannel::Lan,
        online: lan_online,
        lan_online,
        cloud_online: false,
        allow_send: true,
        allow_receive: true,
        lan: Some(DeviceLanInfo {
            user_name: "user".into(),
            app_version: "3.0.0".into(),
            connect_host_address: Some("192.168.1.2".into()),
            port: 13129,
            connect_state: state,
            allow_send: true,
            allow_receive: true,
            version_relation: DeviceVersionRelation::EqualTo,
            is_legacy_transport: false,
        }),
        cloud: None,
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

    let visible = filter_nearby_devices(&discovered, &paired, &blocked, "self-id", "dev-self-id");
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
    assert!((pairing_pin_progress(15, PAIRING_DEFAULT_PIN_LIFETIME_SECONDS) - 0.5).abs() < 1e-6);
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

    let prepared = prepare_manual_add_sync_info(sample.clone(), "myhost.local", 13129);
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

    let unchanged = prepare_manual_add_sync_info(sample.clone(), "192.168.1.20", 13129);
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

#[test]
fn merge_device_ui_models_handles_lan_cloud_dual_self_exclusion_and_presence() {
    use crosspaste_app::net::sync_api::VersionRelation;
    use crosspaste_app::sync::{SyncRuntimeInfo, sync_state};

    let make_lan =
        |id: &str, dev_id: &str, name: &str, note: Option<&str>, plat: &str, state: i32| {
            SyncRuntimeInfo {
                app_instance_id: id.into(),
                app_version: "3.0.0".into(),
                user_name: "alice".into(),
                device_id: dev_id.into(),
                device_name: name.into(),
                platform: Platform {
                    name: plat.into(),
                    arch: "arm64".into(),
                    bit_mode: 64,
                    version: "15.1".into(),
                },
                host_info_list: Vec::new(),
                port: 13129,
                note_name: note.map(Into::into),
                connect_network_prefix_length: Some(24),
                connect_host_address: Some("192.168.1.20".into()),
                connect_state: state,
                allow_send: false,
                allow_receive: true,
                create_time: 1,
                modify_time: 1,
            }
        };

    let lan_only = make_lan(
        "lan-peer",
        "dev-lan",
        "Office Win",
        None,
        Platform::WINDOWS,
        sync_state::CONNECTED,
    );
    let dual_lan = make_lan(
        "dual-peer",
        "dev-dual",
        "iPhone LAN",
        Some("My Phone"),
        Platform::UNKNOWN_OS,
        sync_state::DISCONNECTED,
    );
    let self_lan = make_lan(
        "local-app",
        "local-dev",
        "This Mac",
        None,
        Platform::MACOS,
        sync_state::CONNECTED,
    );

    let mut dual_cloud = CloudAccountDevice::from_wire_platform(
        "dual-peer",
        "cloud-dev-dual",
        "iPhone Cloud",
        "ios",
        "18.2",
        "arm64",
    );
    dual_cloud.last_seen_at = 1_700_000_000;
    dual_cloud.is_owner = true;

    let mut cloud_only = CloudAccountDevice::from_wire_platform(
        "cloud-peer",
        "cloud-dev-only",
        "Travel iPad",
        "ipados",
        "18.1",
        "arm64",
    );
    cloud_only.allow_receive = false;

    let mut current_cloud = CloudAccountDevice::from_wire_platform(
        "other-id",
        "cloud-self",
        "Self",
        "macos",
        "15.0",
        "arm64",
    );
    current_cloud.is_current = true;

    let cloud_state = CloudDevicesState {
        devices: vec![dual_cloud, cloud_only, current_cloud],
        link_state: CloudLinkState::Connected,
        presence: HashSet::from(["dual-peer".to_owned(), "cloud-peer".to_owned()]),
        signed_in: true,
        has_cloud_entitlement: true,
    };

    let merged = merge_device_ui_models(
        &[
            (lan_only, VersionRelation::EqualTo, Some(4)),
            (dual_lan, VersionRelation::EqualTo, Some(3)),
            (self_lan, VersionRelation::EqualTo, Some(4)),
        ],
        &cloud_state,
        "local-app",
        "local-dev",
    );

    assert_eq!(merged.len(), 3);

    // 1. Pure LAN peer
    assert_eq!(merged[0].app_instance_id, "lan-peer");
    assert_eq!(merged[0].channel, DeviceTransportChannel::Lan);
    assert!(merged[0].online);
    assert!(merged[0].lan_online);
    assert!(!merged[0].cloud_online);
    assert!(merged[0].lan.is_some());
    assert!(merged[0].cloud.is_none());
    assert!(merged[0].show_allow_send_control());

    // 2. Dual peer: preserves LAN order & note_name, falls back to Cloud platform when LAN is Unknown,
    //    stays online via cloud presence even though LAN is Disconnected.
    assert_eq!(merged[1].app_instance_id, "dual-peer");
    assert_eq!(merged[1].channel, DeviceTransportChannel::Dual);
    assert_eq!(merged[1].display_name, "My Phone");
    assert_eq!(merged[1].platform_kind, DevicePlatformKind::Iphone);
    assert!(merged[1].is_apple());
    assert!(merged[1].online);
    assert!(!merged[1].lan_online);
    assert!(merged[1].cloud_online);
    assert!(!merged[1].allow_send); // inherits LAN allow_send
    assert!(merged[1].lan.is_some());
    assert!(merged[1].cloud.is_some());

    // 3. Pure Cloud peer: `lan` is None, hides allowSend control, honors cloud allowReceive.
    assert_eq!(merged[2].app_instance_id, "cloud-peer");
    assert_eq!(merged[2].channel, DeviceTransportChannel::Cloud);
    assert_eq!(merged[2].platform_kind, DevicePlatformKind::Ipad);
    assert!(merged[2].is_apple());
    assert!(merged[2].online);
    assert!(!merged[2].lan_online);
    assert!(merged[2].cloud_online);
    assert!(merged[2].allow_send);
    assert!(!merged[2].allow_receive);
    assert!(!merged[2].show_allow_send_control());
    assert!(merged[2].lan.is_none());
    assert!(merged[2].cloud.is_some());

    // Cloud presence does NOT mark peers online when CloudLinkState is not Connected.
    let disconnected_cloud = CloudDevicesState {
        link_state: CloudLinkState::Disconnected,
        ..cloud_state
    };
    let merged_offline = merge_device_ui_models(&[], &disconnected_cloud, "local-app", "local-dev");
    assert_eq!(merged_offline.len(), 2);
    assert!(merged_offline.iter().all(|d| !d.online && !d.cloud_online));
}

#[test]
fn sticky_groups_and_origin_resolution_work_for_cloud_and_dual_models() {
    let mut groups = StickyDeviceGroups::default();

    let cloud_online = DeviceUiModel {
        app_instance_id: "cloud-on".into(),
        device_id: "dev-cloud-on".into(),
        device_name: "Cloud Phone".into(),
        note_name: None,
        display_name: "Cloud Phone".into(),
        platform_kind: DevicePlatformKind::Android,
        platform_display_name: "Android".into(),
        platform_version: "15".into(),
        arch: "arm64".into(),
        channel: DeviceTransportChannel::Cloud,
        online: true,
        lan_online: false,
        cloud_online: true,
        allow_send: true,
        allow_receive: true,
        lan: None,
        cloud: Some(DeviceCloudInfo {
            cloud_device_id: "cd-1".into(),
            last_seen_at: 100,
            is_owner: false,
            allow_receive: true,
        }),
    };
    let mut cloud_offline = cloud_online.clone();
    cloud_offline.app_instance_id = "cloud-off".into();
    cloud_offline.display_name = "Offline Cloud".into();
    cloud_offline.online = false;
    cloud_offline.cloud_online = false;

    let mut dual_cloud_up_lan_down = make_paired("dual-1", DeviceConnectState::Disconnected);
    dual_cloud_up_lan_down.channel = DeviceTransportChannel::Dual;
    dual_cloud_up_lan_down.cloud_online = true;
    dual_cloud_up_lan_down.online = true;
    dual_cloud_up_lan_down.display_name = "Work Laptop".into();

    let (online, offline) = groups.partition(vec![
        cloud_online.clone(),
        cloud_offline.clone(),
        dual_cloud_up_lan_down.clone(),
    ]);
    assert_eq!(
        online
            .iter()
            .map(|d| d.app_instance_id.as_str())
            .collect::<Vec<_>>(),
        vec!["cloud-on", "dual-1"]
    );
    assert_eq!(
        offline
            .iter()
            .map(|d| d.app_instance_id.as_str())
            .collect::<Vec<_>>(),
        vec!["cloud-off"]
    );

    let local = LocalDeviceViewModel {
        app_instance_id: "local-mac".into(),
        device_name: "Studio Mac".into(),
        user_name: "alice".into(),
        app_version: "3.0.0".into(),
        device_id: "dev-local".into(),
        platform_kind: DevicePlatformKind::Macos,
        platform_display_name: "macOS".into(),
        platform_version: "15.0".into(),
        arch: "arm64".into(),
        port: 13129,
        cloud_entitled: false,
        cloud_link_state: CloudLinkState::Disconnected,
        cloud_allow_send: true,
        cloud_allow_receive: true,
    };
    let all = vec![cloud_online, dual_cloud_up_lan_down];
    assert_eq!(
        resolve_origin_device_display_name("local-mac", &local, &all).as_deref(),
        Some("Studio Mac")
    );
    assert_eq!(
        resolve_origin_device_display_name("cloud-on", &local, &all).as_deref(),
        Some("Cloud Phone")
    );
    assert_eq!(
        resolve_origin_device_display_name("dual-1", &local, &all).as_deref(),
        Some("Work Laptop")
    );
    assert_eq!(
        resolve_origin_device_display_name("unknown", &local, &all),
        None
    );
}

#[test]
fn device_channel_badge_and_lan_controls_match_transport_channel() {
    assert_eq!(
        resolve_device_channel_badge(DeviceTransportChannel::Lan, false),
        DeviceChannelBadgeKind::LanDirect
    );
    assert_eq!(
        resolve_device_channel_badge(DeviceTransportChannel::Cloud, true),
        DeviceChannelBadgeKind::CloudOnline
    );
    assert_eq!(
        resolve_device_channel_badge(DeviceTransportChannel::Cloud, false),
        DeviceChannelBadgeKind::CloudOffline
    );
    assert_eq!(
        resolve_device_channel_badge(DeviceTransportChannel::Dual, false),
        DeviceChannelBadgeKind::DualChannel
    );
    assert_eq!(
        device_channel_badge_i18n_key(DeviceChannelBadgeKind::LanDirect),
        "device_channel_lan_direct"
    );
    assert_eq!(
        device_channel_badge_i18n_key(DeviceChannelBadgeKind::CloudOnline),
        "device_channel_cloud_online"
    );
    assert_eq!(
        device_channel_badge_i18n_key(DeviceChannelBadgeKind::CloudOffline),
        "device_channel_cloud"
    );
    assert_eq!(
        device_channel_badge_i18n_key(DeviceChannelBadgeKind::DualChannel),
        "device_channel_dual"
    );

    let cloud_only = DeviceUiModel {
        app_instance_id: "cloud-only".into(),
        device_id: "d-cloud".into(),
        device_name: "Phone".into(),
        note_name: None,
        display_name: "Phone".into(),
        platform_kind: DevicePlatformKind::Iphone,
        platform_display_name: "iPhone".into(),
        platform_version: String::new(),
        arch: String::new(),
        channel: DeviceTransportChannel::Cloud,
        online: true,
        lan_online: false,
        cloud_online: true,
        allow_send: true,
        allow_receive: true,
        lan: None,
        cloud: Some(DeviceCloudInfo {
            cloud_device_id: "d-cloud".into(),
            last_seen_at: 0,
            is_owner: false,
            allow_receive: true,
        }),
    };
    assert!(!cloud_only.show_allow_send_control());
    assert!(!cloud_only.show_lan_device_actions());
    assert!(!cloud_only.is_lan_connecting());
    assert_eq!(
        cloud_only.channel_badge(),
        DeviceChannelBadgeKind::CloudOnline
    );

    let dual_cloud_up_lan_connecting = DeviceUiModel {
        channel: DeviceTransportChannel::Dual,
        lan: Some(DeviceLanInfo {
            user_name: "u".into(),
            app_version: "3.0.0".into(),
            connect_host_address: None,
            port: 13129,
            connect_state: DeviceConnectState::Connecting,
            allow_send: true,
            allow_receive: true,
            version_relation: DeviceVersionRelation::EqualTo,
            is_legacy_transport: false,
        }),
        ..cloud_only.clone()
    };
    assert!(dual_cloud_up_lan_connecting.show_allow_send_control());
    assert!(dual_cloud_up_lan_connecting.show_lan_device_actions());
    // Must not show connecting spinner while already online via Cloud.
    assert!(!dual_cloud_up_lan_connecting.is_lan_connecting());
    assert_eq!(
        dual_cloud_up_lan_connecting.channel_badge(),
        DeviceChannelBadgeKind::DualChannel
    );

    let dual_cloud_down_lan_connecting = DeviceUiModel {
        cloud_online: false,
        online: false,
        ..dual_cloud_up_lan_connecting
    };
    assert!(dual_cloud_down_lan_connecting.is_lan_connecting());
}

#[test]
fn cloud_extension_device_maps_icon_cloud_badge_hides_allow_send_and_keeps_allow_receive() {
    let mut ext_cloud = CloudAccountDevice::from_wire_platform(
        "ext-cloud-1",
        "dev-ext-1",
        "Chrome on MacBook",
        "extension",
        "",
        "",
    );
    ext_cloud.allow_receive = true;

    assert_eq!(ext_cloud.platform_kind, DevicePlatformKind::ChromeExtension);

    let online_state = CloudDevicesState {
        devices: vec![ext_cloud.clone()],
        link_state: CloudLinkState::Connected,
        presence: HashSet::from(["ext-cloud-1".to_owned()]),
        signed_in: true,
        has_cloud_entitlement: true,
    };

    let merged_online = merge_device_ui_models(&[], &online_state, "local-mac", "local-dev");
    assert_eq!(merged_online.len(), 1);
    let dev = &merged_online[0];
    assert_eq!(dev.platform_kind, DevicePlatformKind::ChromeExtension);
    assert_eq!(dev.channel, DeviceTransportChannel::Cloud);
    assert_eq!(dev.channel_badge(), DeviceChannelBadgeKind::CloudOnline);
    assert!(dev.online);
    assert!(dev.cloud_online);
    assert!(!dev.lan_online);
    assert!(dev.lan.is_none());
    assert!(dev.cloud.is_some());
    assert!(!dev.show_allow_send_control());
    assert!(!dev.show_lan_device_actions());
    assert!(dev.allow_receive);

    // Offline + allowReceive=false preserves ChromeExtension icon, CloudOffline badge, hidden allowSend.
    ext_cloud.allow_receive = false;
    let offline_state = CloudDevicesState {
        devices: vec![ext_cloud],
        link_state: CloudLinkState::Connected,
        presence: HashSet::new(),
        signed_in: true,
        has_cloud_entitlement: true,
    };
    let merged_offline = merge_device_ui_models(&[], &offline_state, "local-mac", "local-dev");
    let dev_off = &merged_offline[0];
    assert_eq!(dev_off.platform_kind, DevicePlatformKind::ChromeExtension);
    assert_eq!(
        dev_off.channel_badge(),
        DeviceChannelBadgeKind::CloudOffline
    );
    assert!(!dev_off.online);
    assert!(!dev_off.show_allow_send_control());
    assert!(!dev_off.allow_receive);
}

#[test]
fn unified_status_pill_prioritizes_lan_and_tracks_local_cloud_send_receive() {
    let dual_both_online = DeviceUiModel {
        app_instance_id: "dual-1".into(),
        device_id: "d-dual".into(),
        device_name: "iPhone".into(),
        note_name: None,
        display_name: "iPhone".into(),
        platform_kind: DevicePlatformKind::Iphone,
        platform_display_name: "iOS".into(),
        platform_version: "18.2".into(),
        arch: "arm64".into(),
        channel: DeviceTransportChannel::Dual,
        online: true,
        lan_online: true,
        cloud_online: true,
        allow_send: true,
        allow_receive: true,
        lan: Some(DeviceLanInfo {
            user_name: "u".into(),
            app_version: "3.0.2".into(),
            connect_host_address: Some("192.168.1.42".into()),
            port: 13129,
            connect_state: DeviceConnectState::Connected,
            allow_send: true,
            allow_receive: true,
            version_relation: DeviceVersionRelation::EqualTo,
            is_legacy_transport: false,
        }),
        cloud: Some(DeviceCloudInfo {
            cloud_device_id: "cd-1".into(),
            last_seen_at: 100,
            is_owner: false,
            allow_receive: true,
        }),
    };

    // Dual device with LAN online prioritizes LAN over Cloud (never shows "Dual Channel")
    // and ignores local cloud send/receive toggles while active over LAN.
    let pres_lan = resolve_peer_status_presentation(&dual_both_online, false, false, false);
    assert_eq!(pres_lan.tag_tone, DeviceStatusTone::Success);
    assert_eq!(pres_lan.icon, DeviceStatusIcon::SyncAlt);
    assert_eq!(pres_lan.label_key, "device_channel_lan");
    assert_eq!(pres_lan.tooltip_status_key, "sync_status_synced");
    assert_eq!(
        resolve_device_preferred_channel_detail_i18n_key(&dual_both_online),
        "device_channel_lan_direct"
    );

    // When LAN drops and Cloud stays online, falls back to Cloud label and respects local cloud toggles.
    let mut dual_cloud_fallback = dual_both_online.clone();
    dual_cloud_fallback.lan_online = false;
    dual_cloud_fallback.lan.as_mut().unwrap().connect_state = DeviceConnectState::Disconnected;
    let pres_cloud_recv =
        resolve_peer_status_presentation(&dual_cloud_fallback, false, false, true);
    assert_eq!(pres_cloud_recv.tag_tone, DeviceStatusTone::Info);
    assert_eq!(pres_cloud_recv.icon, DeviceStatusIcon::ArrowBack);
    assert_eq!(pres_cloud_recv.label_key, "device_channel_cloud");
    assert_eq!(
        pres_cloud_recv.tooltip_status_key,
        "sync_status_incoming_only"
    );
    assert_eq!(
        resolve_device_preferred_channel_detail_i18n_key(&dual_cloud_fallback),
        "device_channel_cloud"
    );

    // Pure cloud offline keeps explicit "Offline" status text with Cloud icon.
    let mut pure_cloud_off = dual_cloud_fallback.clone();
    pure_cloud_off.channel = DeviceTransportChannel::Cloud;
    pure_cloud_off.lan = None;
    pure_cloud_off.online = false;
    pure_cloud_off.cloud_online = false;
    let pres_off = resolve_peer_status_presentation(&pure_cloud_off, false, true, true);
    assert_eq!(pres_off.tag_tone, DeviceStatusTone::Error);
    assert_eq!(pres_off.icon, DeviceStatusIcon::Cloud);
    assert_eq!(pres_off.label_key, "sync_status_disconnected");
    assert_eq!(
        pres_off.tooltip_channel_key.as_deref(),
        Some("device_channel_cloud")
    );

    // Non-online LAN states preserve explicit status text.
    let mut unverified = dual_both_online.clone();
    unverified.online = false;
    unverified.lan_online = false;
    unverified.cloud_online = false;
    unverified.lan.as_mut().unwrap().connect_state = DeviceConnectState::Unverified;
    let pres_unverified = resolve_peer_status_presentation(&unverified, false, true, true);
    assert_eq!(pres_unverified.platform_icon_tone, DeviceStatusTone::Info);
    assert_eq!(pres_unverified.tag_tone, DeviceStatusTone::Warning);
    assert_eq!(pres_unverified.icon, DeviceStatusIcon::Shield);
    assert_eq!(pres_unverified.label_key, "sync_status_unverified");

    // Local device cloud pill mirrors the exact same grammar.
    let mut local = LocalDeviceViewModel {
        app_instance_id: "local".into(),
        device_name: "Mac".into(),
        user_name: "u".into(),
        app_version: "3.0.2".into(),
        device_id: "d-local".into(),
        platform_kind: DevicePlatformKind::Macos,
        platform_display_name: "macOS".into(),
        platform_version: "15".into(),
        arch: "aarch64".into(),
        port: 13129,
        cloud_entitled: false,
        cloud_link_state: CloudLinkState::Connected,
        cloud_allow_send: true,
        cloud_allow_receive: true,
    };
    assert!(resolve_local_cloud_status_presentation(&local).is_none());

    local.cloud_entitled = true;
    let p_both = resolve_local_cloud_status_presentation(&local).unwrap();
    assert_eq!(p_both.tag_tone, DeviceStatusTone::Success);
    assert_eq!(p_both.icon, DeviceStatusIcon::SyncAlt);
    assert_eq!(p_both.label_key, "device_channel_cloud");

    local.cloud_allow_send = false;
    let p_recv_only = resolve_local_cloud_status_presentation(&local).unwrap();
    assert_eq!(p_recv_only.tag_tone, DeviceStatusTone::Info);
    assert_eq!(p_recv_only.icon, DeviceStatusIcon::ArrowBack);
    assert_eq!(p_recv_only.label_key, "device_channel_cloud");

    local.cloud_allow_receive = false;
    let p_paused = resolve_local_cloud_status_presentation(&local).unwrap();
    assert_eq!(p_paused.tag_tone, DeviceStatusTone::Neutral);
    assert_eq!(p_paused.icon, DeviceStatusIcon::Pause);
    assert_eq!(p_paused.label_key, "device_channel_cloud");

    local.cloud_allow_send = true;
    local.cloud_link_state = CloudLinkState::Connecting;
    let p_conn = resolve_local_cloud_status_presentation(&local).unwrap();
    assert_eq!(p_conn.tag_tone, DeviceStatusTone::Primary);
    assert!(p_conn.solid_fill);
    assert_eq!(p_conn.label_key, "sync_status_connecting");
}

#[test]
fn connected_sync_targets_filter_cloud_only_peers_when_cloud_send_disabled() {
    let make_device =
        |id: &str, name: &str, channel, lan_online: bool, cloud_online: bool| DeviceUiModel {
            app_instance_id: id.into(),
            device_id: format!("dev-{id}"),
            device_name: name.into(),
            note_name: None,
            display_name: name.into(),
            platform_kind: DevicePlatformKind::Macos,
            platform_display_name: "macOS".into(),
            platform_version: "15".into(),
            arch: "arm64".into(),
            channel,
            online: lan_online || cloud_online,
            lan_online,
            cloud_online,
            allow_send: true,
            allow_receive: true,
            lan: None,
            cloud: None,
        };

    let devices = vec![
        make_device(
            "lan-on",
            "Mac LAN",
            DeviceTransportChannel::Lan,
            true,
            false,
        ),
        make_device(
            "dual-both",
            "iPhone Dual",
            DeviceTransportChannel::Dual,
            true,
            true,
        ),
        make_device(
            "dual-cloud-only",
            "iPad Cloud Fallback",
            DeviceTransportChannel::Dual,
            false,
            true,
        ),
        make_device(
            "cloud-only",
            "Work PC Cloud",
            DeviceTransportChannel::Cloud,
            false,
            true,
        ),
        make_device(
            "offline",
            "Offline Device",
            DeviceTransportChannel::Cloud,
            false,
            false,
        ),
    ];

    // Cloud send enabled: LAN, dual, and pure-cloud online devices are all valid targets.
    let ids_send_on: Vec<String> = filter_connected_sync_targets(devices.clone(), true)
        .into_iter()
        .map(|d| d.app_instance_id)
        .collect();
    assert_eq!(
        ids_send_on,
        vec!["lan-on", "dual-both", "dual-cloud-only", "cloud-only"]
    );

    // Receive-only mode (cloud send disabled): only LAN-reachable targets remain.
    let ids_send_off: Vec<String> = filter_connected_sync_targets(devices, false)
        .into_iter()
        .map(|d| d.app_instance_id)
        .collect();
    assert_eq!(ids_send_off, vec!["lan-on", "dual-both"]);
}
