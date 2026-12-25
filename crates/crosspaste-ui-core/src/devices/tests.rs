use std::collections::{BTreeMap, HashSet};
use std::net::SocketAddr;

use crosspaste_app::platform_utils::platform;
use crosspaste_core::app_info::AppInfo;
use crosspaste_core::dto::sync::{EndpointInfo, HostInfo, SyncInfo};
use crosspaste_core::platform::Platform;

use super::*;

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
