use std::sync::atomic::Ordering;
use std::time::Duration;

use crosspaste_core::app_info::AppInfo;
use crosspaste_core::dto::sync::{EndpointInfo, HostInfo};
use crosspaste_storage::sync::sync_state;

use super::*;
use crate::sync::test_support::{Device, LOOPBACK, host, wait_until};

fn host_at(address: &str, prefix: i16) -> HostInfo {
    HostInfo {
        network_prefix_length: prefix,
        host_address: address.into(),
        last_seen: 0,
    }
}

fn sync_info(app_instance_id: &str, hosts: Vec<HostInfo>) -> SyncInfo {
    SyncInfo {
        app_info: AppInfo {
            app_instance_id: app_instance_id.into(),
            app_version: "1.0.0".into(),
            app_revision: "Unknown".into(),
            user_name: "user".into(),
            pairing_version: Some(3),
            max_transport_version: None,
            tls_cert_spki_sha256: None,
        },
        endpoint_info: EndpointInfo {
            device_id: "device".into(),
            device_name: "Phone".into(),
            platform: crate::platform_utils::platform().clone(),
            host_info_list: hosts,
            port: 13129,
        },
    }
}

#[test]
fn trusting_marks_the_peer_connected_on_the_dialed_subnet() {
    let desktop = Device::new("desktop");
    let manager = desktop.sync_manager();
    let peer = sync_info(
        "phone",
        vec![host_at("10.0.0.7", 8), host_at("192.168.1.20", 24)],
    );

    manager.trust_sync_info(&peer, Some("192.168.1.5"), None);
    let stored = desktop.stored("phone");
    assert_eq!(stored.connect_host_address.as_deref(), Some("192.168.1.20"));
    assert_eq!(stored.connect_network_prefix_length, Some(24));
    assert_eq!(stored.connect_state, sync_state::CONNECTED);

    // No host: the addresses are saved, the connect state is not touched.
    let other = sync_info("tablet", vec![host_at("192.168.1.30", 24)]);
    manager.trust_sync_info(&other, None, None);
    let stored = desktop.stored("tablet");
    assert_eq!(stored.connect_host_address, None);
    assert_eq!(stored.host_info_list.len(), 1);
}

#[tokio::test]
async fn upsert_unpaired_sync_info_replaces_unverified_but_protects_paired_endpoint() {
    let desktop = Device::new("desktop");
    let manager = desktop.sync_manager();

    // 1. Brand new peer -> Inserted
    let original = sync_info("phone", vec![host_at("192.168.1.20", 24)]);
    assert_eq!(
        manager.upsert_unpaired_sync_info(&original).await,
        UpsertUnpairedOutcome::Inserted
    );
    assert_eq!(desktop.stored("phone").port, 13129);

    // Customize local settings (note name, allow_send, allow_receive) and cached host
    // before the unpaired peer changes port.
    let mut customized = desktop.stored("phone");
    customized.note_name = Some("Work Phone".into());
    customized.allow_send = false;
    customized.allow_receive = false;
    customized.connect_host_address = Some("192.168.1.20".into());
    customized.connect_network_prefix_length = Some(24);
    desktop.dao.update_note_name(&customized).unwrap();
    desktop.dao.update_allow_send(&customized).unwrap();
    desktop.dao.update_allow_receive(&customized).unwrap();
    desktop.dao.update_connect_info(&customized).unwrap();

    // 2. Peer is still unpaired and changes port -> UpdatedUnverified replaces endpoint
    // in place while preserving note_name, allow_send, and allow_receive.
    let mut rotated = sync_info("phone", vec![host_at("192.168.1.25", 24)]);
    rotated.endpoint_info.port = 14444;
    assert_eq!(
        manager.upsert_unpaired_sync_info(&rotated).await,
        UpsertUnpairedOutcome::UpdatedUnverified
    );
    let stored = desktop.stored("phone");
    assert_eq!(stored.port, 14444);
    assert_eq!(stored.host_info_list.len(), 1);
    assert_eq!(stored.host_info_list[0].host_address, "192.168.1.25");
    assert_eq!(stored.connect_host_address, None);
    assert_eq!(stored.connect_network_prefix_length, None);
    assert_eq!(stored.note_name.as_deref(), Some("Work Phone"));
    assert!(!stored.allow_send);
    assert!(!stored.allow_receive);

    // 3. Once paired (trusted key stored), an unauthenticated payload must NOT overwrite its endpoint
    let tablet = Device::new("tablet");
    desktop.pair(&tablet);
    let paired_peer = sync_info("tablet", vec![host_at("192.168.1.30", 24)]);
    manager.trust_sync_info(&paired_peer, Some("192.168.1.5"), None);
    let mut spoofed = sync_info("tablet", vec![host_at("10.99.99.99", 8)]);
    spoofed.endpoint_info.port = 55555;
    assert_eq!(
        manager.upsert_unpaired_sync_info(&spoofed).await,
        UpsertUnpairedOutcome::AlreadyPaired
    );
    let stored_tablet = desktop.stored("tablet");
    assert_eq!(stored_tablet.port, 13129);
    assert_eq!(stored_tablet.host_info_list.len(), 1);
    assert_eq!(stored_tablet.host_info_list[0].host_address, "192.168.1.30");
}

#[tokio::test]
async fn refresh_one_returns_true_for_reachable_peer_and_false_for_unreachable() {
    let desktop = Device::new("desktop");
    let phone = Device::new("phone");
    desktop.pair(&phone);
    let served = phone.serve().await;
    desktop.know(
        &phone,
        served.port,
        vec![host(LOOPBACK, 1)],
        sync_state::DISCONNECTED,
        None,
    );
    desktop.know_as(
        "ghost",
        1,
        vec![host(LOOPBACK, 1)],
        sync_state::DISCONNECTED,
        None,
    );

    let manager = desktop.sync_manager();
    manager.start();
    wait_until(|| {
        manager.get_sync_handler("phone").is_some() && manager.get_sync_handler("ghost").is_some()
    })
    .await;

    assert!(
        manager.refresh_one("phone").await,
        "refresh_one must return true when the peer is reachable and connects"
    );
    assert_eq!(desktop.state_of("phone"), sync_state::CONNECTED);

    assert!(
        !manager.refresh_one("ghost").await,
        "refresh_one must return false when the peer remains unreachable/DISCONNECTED"
    );
    assert!(!manager.refresh_one("nonexistent").await);

    manager.stop();
}

#[tokio::test]
async fn unverified_peer_port_change_re_probes_immediately_and_recovers_to_unverified() {
    let desktop = Device::new("desktop");
    let phone = Device::new("phone");
    // Intentionally NOT paired: phone is listening on a fresh port while desktop still
    // holds a stale UNVERIFIED record pointing at a dead port.
    let served = phone.serve().await;
    desktop.know(
        &phone,
        1,
        vec![host(LOOPBACK, 1)],
        sync_state::UNVERIFIED,
        Some(LOOPBACK),
    );
    let mut customized = desktop.stored("phone");
    customized.note_name = Some("New Phone".into());
    customized.allow_send = false;
    desktop.dao.update_note_name(&customized).unwrap();
    desktop.dao.update_allow_send(&customized).unwrap();

    let manager = desktop.sync_manager();
    manager.start();
    wait_until(|| manager.get_sync_handler("phone").is_some()).await;

    let mut updated_info = sync_info("phone", vec![host(LOOPBACK, 1)]);
    updated_info.endpoint_info.port = i32::from(served.port);
    assert_eq!(
        manager.upsert_unpaired_sync_info(&updated_info).await,
        UpsertUnpairedOutcome::UpdatedUnverified
    );

    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        let stored = desktop.stored("phone");
        if stored.connect_state == sync_state::UNVERIFIED
            && stored.port == i32::from(served.port)
            && stored.connect_host_address.as_deref() == Some(LOOPBACK)
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let stored = desktop.stored("phone");
    assert_eq!(
        stored.connect_state,
        sync_state::UNVERIFIED,
        "stored={stored:?}"
    );
    assert_eq!(stored.port, i32::from(served.port));
    assert_eq!(stored.connect_host_address.as_deref(), Some(LOOPBACK));
    assert_eq!(stored.note_name.as_deref(), Some("New Phone"));
    assert!(!stored.allow_send);
    manager.stop();
}

#[tokio::test]
async fn handlers_follow_the_stored_devices() {
    let desktop = Device::new("desktop");
    desktop.know_as("phone", 1, Vec::new(), sync_state::UNVERIFIED, None);
    let manager = desktop.sync_manager();
    let mut devices = manager.subscribe_real_time_sync_runtime_infos();
    manager.start();
    manager.start();

    wait_until(|| manager.get_sync_handler("phone").is_some()).await;
    devices
        .wait_for(|devices| devices.len() == 1)
        .await
        .unwrap();

    desktop.know_as("tablet", 1, Vec::new(), sync_state::UNVERIFIED, None);
    wait_until(|| manager.get_sync_handlers().len() == 2).await;

    // A changed record reaches the existing handler
    let phone = manager.get_sync_handler("phone").unwrap();
    let renamed = SyncRuntimeInfo {
        note_name: Some("Mine".into()),
        ..desktop.stored("phone")
    };
    desktop.dao.update_note_name(&renamed).unwrap();
    wait_until(|| phone.current_sync_runtime_info().note_name.is_some()).await;

    desktop.dao.delete_sync_runtime_info("phone").unwrap();
    wait_until(|| manager.get_sync_handler("phone").is_none()).await;
    assert!(manager.get_sync_handler("tablet").is_some());

    manager.stop();
    assert!(manager.get_sync_handlers().is_empty());

    // A refresh already in flight can reach the handler table after stop has drained it.
    manager.apply_sync_runtime_infos(vec![desktop.stored("tablet")]);
    assert!(manager.get_sync_handlers().is_empty());

    manager.start();
    assert!(!manager.started.load(Ordering::SeqCst));
}

/// End to end: a started manager connects a paired peer it knows as disconnected, and the
/// heartbeat tells the peer where this device is.
#[tokio::test]
async fn a_started_manager_connects_a_paired_peer() {
    let desktop = Device::new("desktop");
    let phone = Device::new("phone");
    desktop.pair(&phone);
    let served = phone.serve().await;
    desktop.know(
        &phone,
        served.port,
        vec![host(LOOPBACK, 1)],
        sync_state::DISCONNECTED,
        None,
    );

    let manager = desktop.sync_manager();
    manager.start();
    wait_until(|| desktop.state_of("phone") == sync_state::CONNECTED).await;
    assert_eq!(
        desktop.stored("phone").connect_host_address.as_deref(),
        Some(LOOPBACK)
    );
    let handler = manager.get_sync_handler("phone").unwrap();
    assert_eq!(
        handler.get_connect_host_address().await.as_deref(),
        Some(LOOPBACK)
    );

    // The peer learned this device's address from the heartbeat
    assert_eq!(phone.state_of("desktop"), sync_state::CONNECTED);
    assert_eq!(
        phone.stored("desktop").connect_host_address.as_deref(),
        Some(LOOPBACK)
    );
    manager.stop();
}

mod lifecycle {
    use std::time::Duration;

    use axum::Router;
    use axum::http::StatusCode;
    use crosspaste_core::dto::sync::{
        AuthenticatedControlRequest, ControlChallenge, ControlOperation,
    };

    use super::*;
    use crate::net::HostAndPort;
    use crate::net::client_api::sync::SyncClientApi;
    use crate::net::paste_client::{DEFAULT_TIMEOUT, PasteClient, Target};
    use crate::sync::sync_device_manager::test_support::recording_peer;
    use crate::sync::test_support::{REFUSING, Served, closed_port};

    /// `local` serving its routes with a started manager that knows `peer`, which it
    /// cannot reach.
    async fn serving(local: &Device, peer: &Device) -> (Arc<SyncManager>, Served) {
        local.pair(peer);
        local.know(
            peer,
            closed_port().await,
            Vec::new(),
            sync_state::DISCONNECTED,
            Some(REFUSING),
        );
        let manager = local.sync_manager();
        let served = local.serve_routes(manager.clone(), Router::new()).await;
        manager.start();
        wait_until(|| manager.get_sync_handler(peer.id()).is_some()).await;
        (manager, served)
    }

    fn client(device: &Device) -> PasteClient {
        PasteClient::new(device.id().to_owned(), device.secure_store.clone())
    }

    fn known(device: &Device, peer: &str) -> bool {
        device.dao.get_sync_runtime_info(peer).unwrap().is_some()
    }

    #[tokio::test]
    async fn an_authenticated_removal_notice_makes_the_peer_forget_this_device() {
        let local = Device::new("local");
        let peer = Device::new("peer");
        let (manager, served) = serving(&local, &peer).await;

        SyncClientApi::new(Arc::new(client(&peer)))
            .notify_remove(local.id(), &HostAndPort::new(LOOPBACK, served.port))
            .await
            .unwrap();

        wait_until(|| !known(&local, peer.id())).await;
        assert!(!local.trusts(peer.id()));
        manager.stop();
    }

    #[tokio::test]
    async fn an_authenticated_exit_notice_disconnects_the_peer() {
        let local = Device::new("local");
        let peer = Device::new("peer");
        local.pair(&peer);
        // The peer answers heartbeats until it exits.
        let peer_served = peer.serve().await;
        local.know(
            &peer,
            peer_served.port,
            vec![host(LOOPBACK, 1)],
            sync_state::CONNECTED,
            Some(LOOPBACK),
        );
        let manager = local.sync_manager();
        let served = local.serve_routes(manager.clone(), Router::new()).await;
        manager.start();
        // The first heartbeat tells the peer this device's address: the pass is done.
        wait_until(|| known(&peer, local.id())).await;
        assert_eq!(local.state_of(peer.id()), sync_state::CONNECTED);
        drop(peer_served);

        SyncClientApi::new(Arc::new(client(&peer)))
            .notify_exit(local.id(), &HostAndPort::new(LOOPBACK, served.port))
            .await
            .unwrap();

        wait_until(|| local.state_of(peer.id()) == sync_state::DISCONNECTED).await;
        assert!(local.trusts(peer.id()));
        manager.stop();
    }

    #[tokio::test]
    async fn unauthenticated_replayed_or_mismatched_notices_change_nothing() {
        let local = Device::new("local");
        let peer = Device::new("peer");
        let (manager, served) = serving(&local, &peer).await;
        let client = client(&peer);
        let local_id = local.id();
        let url = |path: &str| HostAndPort::new(LOOPBACK, served.port).url(path);
        let challenge = || async {
            let target = Target {
                app_instance_id: local_id,
                secure: false,
            };
            let response = client
                .get(
                    Some(target),
                    &url("sync/control/challenge"),
                    DEFAULT_TIMEOUT,
                )
                .await
                .unwrap();
            serde_json::from_slice::<ControlChallenge>(&response.body).unwrap()
        };
        let send = |request: AuthenticatedControlRequest, path: &'static str, secure| {
            let client = &client;
            let url = url(path);
            async move {
                let target = Target {
                    app_instance_id: local_id,
                    secure,
                };
                client
                    .post(&request, Some(target), &url, DEFAULT_TIMEOUT)
                    .await
                    .unwrap()
            }
        };
        // As in Kotlin, every rejection is `DECRYPT_FAIL`.
        let assert_rejected = |response: crate::net::paste_client::PasteResponse| {
            assert_eq!(response.status, StatusCode::BAD_REQUEST);
            let fail: crosspaste_core::net::fail::FailResponse =
                serde_json::from_slice(&response.body).unwrap();
            assert_eq!(
                fail.error_code,
                crosspaste_core::exception::StandardErrorCode::DECRYPT_FAIL.code()
            );
        };
        let request = |challenge: ControlChallenge, operation| AuthenticatedControlRequest {
            challenge_id: challenge.id,
            challenge_nonce: challenge.nonce,
            target_app_instance_id: local_id.to_owned(),
            operation,
        };

        // The legacy notice is acknowledged and ignored.
        let legacy = client
            .get(None, &url("sync/notifyRemove"), DEFAULT_TIMEOUT)
            .await
            .unwrap();
        assert_eq!(legacy.status, StatusCode::OK);
        // Not encrypted.
        let plain = request(challenge().await, ControlOperation::NotifyRemove);
        assert_rejected(send(plain, "sync/control/notifyRemove", false).await);
        // Another operation than the route's.
        let exit = request(challenge().await, ControlOperation::NotifyExit);
        assert_rejected(send(exit, "sync/control/notifyRemove", true).await);
        // Another target.
        let mut other = request(challenge().await, ControlOperation::NotifyRemove);
        other.target_app_instance_id = "someone-else".into();
        assert_rejected(send(other, "sync/control/notifyRemove", true).await);

        // A replay. The first notice is an exit, so the device is still there to check.
        let exit = request(challenge().await, ControlOperation::NotifyExit);
        assert_eq!(
            send(exit.clone(), "sync/control/notifyExit", true)
                .await
                .status,
            StatusCode::OK
        );
        assert_rejected(send(exit.clone(), "sync/control/notifyExit", true).await);
        let replayed = AuthenticatedControlRequest {
            operation: ControlOperation::NotifyRemove,
            ..exit
        };
        assert_rejected(send(replayed, "sync/control/notifyRemove", true).await);

        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(known(&local, peer.id()));
        assert!(local.trusts(peer.id()));
        manager.stop();
    }

    #[tokio::test]
    async fn a_removal_in_flight_drops_a_racing_sync_info_write() {
        let local = Device::new("local");
        let peer = Device::new("peer");
        local.pair(&peer);
        // The peer is slow to answer the removal notice.
        let (peer_served, recorded) = recording_peer(Duration::from_millis(200)).await;
        let info = local.know(
            &peer,
            peer_served.port,
            Vec::new(),
            sync_state::DISCONNECTED,
            Some(LOOPBACK),
        );
        let manager = local.sync_manager();
        manager.start();
        wait_until(|| manager.get_sync_handler(peer.id()).is_some()).await;
        let sync_info = SyncInfo {
            app_info: AppInfo {
                app_instance_id: peer.id().into(),
                ..peer.app_info.clone()
            },
            endpoint_info: EndpointInfo {
                device_id: "device".into(),
                device_name: "Renamed".into(),
                platform: info.platform.clone(),
                host_info_list: vec![host(LOOPBACK, 1)],
                port: info.port,
            },
        };

        manager.remove_sync_handler(peer.id());
        // Arrives while the peer is being told: dropped, or it could land after the
        // delete and bring the device back.
        manager.trust_sync_info(&sync_info, Some(LOOPBACK), None);
        assert_eq!(local.stored(peer.id()).device_name, info.device_name);

        wait_until(|| !known(&local, peer.id())).await;
        assert!(
            recorded
                .lock()
                .unwrap()
                .contains(&"/sync/notifyRemove".to_owned())
        );
        // The handler is gone and the marker with it: a later write is a new pairing.
        wait_until(|| manager.get_sync_handler(peer.id()).is_none()).await;
        manager.trust_sync_info(&sync_info, Some(LOOPBACK), None);
        assert!(known(&local, peer.id()));
        manager.stop();
    }

    #[tokio::test]
    async fn delayed_async_trust_sync_info_after_removal_does_not_recreate_device() {
        let local = Device::new("local");
        let peer = Device::new("peer");
        local.pair(&peer);
        let (peer_served, _recorded) = recording_peer(Duration::from_millis(80)).await;
        let info = local.know(
            &peer,
            peer_served.port,
            Vec::new(),
            sync_state::DISCONNECTED,
            Some(LOOPBACK),
        );
        let manager = local.sync_manager();
        manager.start();
        wait_until(|| manager.get_sync_handler(peer.id()).is_some()).await;
        let sync_info = SyncInfo {
            app_info: AppInfo {
                app_instance_id: peer.id().into(),
                ..peer.app_info.clone()
            },
            endpoint_info: EndpointInfo {
                device_id: "device".into(),
                device_name: "Renamed".into(),
                platform: info.platform.clone(),
                host_info_list: vec![host(LOOPBACK, 1)],
                port: info.port,
            },
        };

        let pre_removal_gen = super::super::lock(&manager.removing_devices).generation(peer.id());
        manager.remove_sync_handler(peer.id());
        // In-flight async write is dropped immediately.
        manager
            .trust_sync_info_async(&sync_info, Some(LOOPBACK), None)
            .await;
        assert_eq!(local.stored(peer.id()).device_name, info.device_name);

        // Wait until removal finishes (DB row deleted, key removed, in_flight marker cleared).
        wait_until(|| !known(&local, peer.id())).await;
        wait_until(|| manager.get_sync_handler(peer.id()).is_none()).await;
        assert!(!local.trusts(peer.id()));

        // A delayed heartbeat arriving after removal finished and cleared `in_flight` must NOT
        // recreate the device while the pairing key is absent.
        manager
            .trust_sync_info_async(&sync_info, Some(LOOPBACK), None)
            .await;
        assert!(!known(&local, peer.id()));
        assert!(manager.get_sync_handler(peer.id()).is_none());

        // Even if the peer re-pairs afterward, a stale pre-removal blocking write carrying the
        // earlier removal generation must still be rejected.
        local.pair(&peer);
        let peer_write_gate = manager.sync_resolver.peer_write_gate();
        assert_eq!(
            super::super::devices::persist_trusted_sync_info_guarded(
                &peer_write_gate,
                &manager.removing_devices,
                &manager.sync_resolver,
                &manager.sync_runtime_info_dao,
                peer.id(),
                pre_removal_gen,
                &sync_info,
                None,
            ),
            None
        );
        assert!(!known(&local, peer.id()));

        // A fresh post-removal pairing write succeeds cleanly.
        manager
            .trust_sync_info_async(&sync_info, Some(LOOPBACK), None)
            .await;
        assert!(known(&local, peer.id()));
        manager.stop();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn concurrent_async_trust_writes_under_sqlite_contention_do_not_block_tokio_workers() {
        let local = Device::new("local");
        let peers = [Device::new("p1"), Device::new("p2"), Device::new("p3")];
        for peer in &peers {
            local.pair(peer);
            // Warm the in-memory paired-key cache so lookups don't touch SQLite.
            assert!(local.trusts(peer.id()));
        }
        let manager = local.sync_manager();

        let sync_infos: Vec<SyncInfo> = peers
            .iter()
            .enumerate()
            .map(|(i, peer)| SyncInfo {
                app_info: AppInfo {
                    app_instance_id: peer.id().into(),
                    ..peer.app_info.clone()
                },
                endpoint_info: EndpointInfo {
                    device_id: format!("dev-{i}"),
                    device_name: format!("Peer {i}"),
                    platform: crate::platform_utils::platform().clone(),
                    host_info_list: vec![host(LOOPBACK, 1)],
                    port: 14_000 + i as i32,
                },
            })
            .collect();

        // Hold SQLite's connection lock on an external thread so the blocking pool writes stall.
        let db = local.database.clone();
        let (locked_tx, locked_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let holder = std::thread::spawn(move || {
            let _conn = db.connection();
            locked_tx.send(()).unwrap();
            let _ = release_rx.recv();
        });
        locked_rx.recv().unwrap();

        // Kick off 3 concurrent heartbeats on a 2-worker Tokio runtime; none may block workers.
        let mut writes = Vec::new();
        for info in sync_infos {
            let mgr = manager.clone();
            writes.push(tokio::spawn(async move {
                mgr.trust_sync_info_async(&info, Some(LOOPBACK), None).await;
            }));
        }
        // Let all 3 tasks enter `trust_sync_info_async` and enqueue onto `spawn_blocking`.
        tokio::time::sleep(Duration::from_millis(20)).await;

        // An unrelated async task must execute promptly even while all 3 DB writes are stalled.
        let started = std::time::Instant::now();
        tokio::time::timeout(Duration::from_millis(120), tokio::spawn(async {}))
            .await
            .expect(
                "unrelated async task stalled because Tokio workers blocked on removing_devices",
            )
            .unwrap();
        assert!(
            started.elapsed() < Duration::from_millis(120),
            "unrelated async task took {:?} while SQLite lock was held",
            started.elapsed()
        );

        release_tx.send(()).unwrap();
        holder.join().unwrap();
        for handle in writes {
            handle.await.unwrap();
        }
        for peer in &peers {
            assert!(known(&local, peer.id()));
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sync_writes_waiting_on_peer_write_gate_do_not_recreate_removed_device_after_marker_clears()
     {
        let local = Device::new("local");
        let peer = Device::new("peer");
        local.pair(&peer);
        let (peer_served, _recorded) = recording_peer(Duration::ZERO).await;
        let info = local.know(
            &peer,
            peer_served.port,
            Vec::new(),
            sync_state::DISCONNECTED,
            Some(LOOPBACK),
        );
        let manager = local.sync_manager();
        manager.start();
        wait_until(|| manager.get_sync_handler(peer.id()).is_some()).await;
        let sync_info = SyncInfo {
            app_info: AppInfo {
                app_instance_id: peer.id().into(),
                ..peer.app_info.clone()
            },
            endpoint_info: EndpointInfo {
                device_id: "device".into(),
                device_name: "StaleSyncWrite".into(),
                platform: info.platform.clone(),
                host_info_list: vec![host(LOOPBACK, 1)],
                port: info.port,
            },
        };

        // Hold `peer_write_gate` so both synchronous writers snapshot the pre-removal generation
        // and block waiting for the gate.
        let gate = manager.sync_resolver.peer_write_gate();
        let (gate_locked_tx, gate_locked_rx) = std::sync::mpsc::channel();
        let (gate_release_tx, gate_release_rx) = std::sync::mpsc::channel();
        let gate_holder = std::thread::spawn(move || {
            let _guard = super::super::lock(&gate);
            gate_locked_tx.send(()).unwrap();
            let _ = gate_release_rx.recv();
        });
        gate_locked_rx.recv().unwrap();

        let mgr_trust = manager.clone();
        let info_trust = sync_info.clone();
        let trust_thread = std::thread::spawn(move || {
            mgr_trust.trust_sync_info(&info_trust, Some(LOOPBACK), None);
        });

        // Give the sync writer time to snapshot `observed_removal_gen` and park on `peer_write_gate`.
        tokio::time::sleep(Duration::from_millis(40)).await;

        // Mark removal and clear the in-flight marker via `apply_sync_runtime_infos(vec![])`
        // BEFORE releasing `peer_write_gate` (simulating watcher cleanup finishing while blocked).
        local
            .secure_store
            .delete_crypt_public_key(peer.id())
            .unwrap();
        local.dao.delete_sync_runtime_info(peer.id()).unwrap();
        manager.remove_sync_handler(peer.id());
        manager.apply_sync_runtime_infos(Vec::new());
        assert!(!known(&local, peer.id()));
        assert!(
            !super::super::lock(&manager.removing_devices)
                .in_flight
                .contains(peer.id())
        );

        // Release `peer_write_gate`: parked sync write must observe the bumped generation
        // and refuse to recreate the deleted device.
        gate_release_tx.send(()).unwrap();
        gate_holder.join().unwrap();
        trust_thread.join().unwrap();

        assert!(!known(&local, peer.id()));
        assert!(manager.get_sync_handler(peer.id()).is_none());
        assert!(!local.trusts(peer.id()));
        manager.stop();
    }

    #[tokio::test]
    async fn shutdown_tells_connected_peers_and_stops_their_handlers() {
        let local = Device::new("local");
        let peer = Device::new("peer");
        local.pair(&peer);
        let peer_manager = peer.sync_manager();
        let peer_served = peer.serve_routes(peer_manager.clone(), Router::new()).await;
        local.know(
            &peer,
            peer_served.port,
            vec![host(LOOPBACK, 1)],
            sync_state::CONNECTED,
            Some(LOOPBACK),
        );
        let manager = local.sync_manager();
        let local_served = local.serve_routes(manager.clone(), Router::new()).await;
        manager.start();
        // The first heartbeat tells the peer this device's address.
        wait_until(|| known(&peer, local.id())).await;
        peer_manager.start();
        wait_until(|| peer_manager.get_sync_handler(local.id()).is_some()).await;
        // Let the peer's first pass verify this device.
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(peer.state_of(local.id()), sync_state::CONNECTED);
        // Shutting down: nothing serves this device any more, but the peer has not
        // noticed yet.
        drop(local_served);

        manager.notify_exit().await;

        wait_until(|| peer.state_of(local.id()) == sync_state::DISCONNECTED).await;
        assert!(
            manager
                .get_sync_handler(peer.id())
                .is_some_and(|handler| { handler.tasks_finished() })
        );
        manager.stop();
        peer_manager.stop();
    }

    #[tokio::test]
    async fn settings_reach_the_device_through_its_handler() {
        let local = Device::new("local");
        let peer = Device::new("peer");
        let (manager, _served) = serving(&local, &peer).await;

        manager.update_allow_send(peer.id(), false);
        manager.update_allow_receive(peer.id(), false);
        manager.update_note_name(peer.id(), "Desk".into());

        wait_until(|| {
            let stored = local.stored(peer.id());
            !stored.allow_send
                && !stored.allow_receive
                && stored.note_name.as_deref() == Some("Desk")
        })
        .await;
        // A device with no handler is ignored.
        manager.update_allow_send("unknown", false);
        manager.stop();
    }

    #[tokio::test]
    async fn rapid_permission_toggles_preserve_fifo_order_in_database() {
        let local = Device::new("local");
        let peer = Device::new("peer");
        let (manager, _served) = serving(&local, &peer).await;

        // Start from disabled so toggling enable -> disable tests whether the last
        // operation always wins in SQLite across many rapid iterations.
        manager.update_allow_send(peer.id(), false);
        manager.update_allow_receive(peer.id(), false);
        wait_until(|| {
            let stored = local.stored(peer.id());
            !stored.allow_send && !stored.allow_receive
        })
        .await;

        for round in 0..32 {
            let sentinel = format!("round-{round}");
            manager.update_allow_send(peer.id(), true);
            manager.update_allow_send(peer.id(), false);
            manager.update_allow_receive(peer.id(), true);
            manager.update_allow_receive(peer.id(), false);
            // Trailing note update acts as a per-device FIFO barrier so we assert the
            // database only after every preceding permission write has committed.
            manager.update_note_name(peer.id(), sentinel.clone());

            wait_until(|| local.stored(peer.id()).note_name.as_deref() == Some(&sentinel)).await;

            let stored = local.stored(peer.id());
            assert!(
                !stored.allow_send,
                "round {round}: final allow_send must remain false"
            );
            assert!(
                !stored.allow_receive,
                "round {round}: final allow_receive must remain false"
            );
        }

        manager.stop();
    }

    #[tokio::test]
    async fn websocket_notices_disconnect_then_remove_the_peer() {
        use crate::net::ws::{PeerNotice, ws_routing};
        use crate::sync::test_support::serve;
        use crosspaste_core::net::ws::message_type;

        // The lower ID dials: the peer connects to this device's WebSocket.
        let local = Device::new("b-local");
        let peer = Device::new("a-peer");
        local.pair(&peer);
        let (manager, local_ws) = local.sync_manager_with_websocket();
        let local_ws_server = serve(ws_routing(local_ws.clone())).await;
        // The peer's HTTP server answers heartbeats until it exits.
        let peer_http = peer.serve().await;
        local.know(
            &peer,
            peer_http.port,
            vec![host(LOOPBACK, 1)],
            sync_state::CONNECTED,
            Some(LOOPBACK),
        );
        manager.start();
        wait_until(|| known(&peer, local.id())).await;
        let peer_ws = crate::net::ws::WsClientConnector::new(
            peer.app_info.clone(),
            peer.secure_store.clone(),
            Arc::default(),
        );
        let mut peer_notices = peer_ws.sessions().take_notices().unwrap();
        peer_ws.connect_after_heartbeat(
            local.id(),
            crate::platform_utils::platform(),
            HostAndPort::new(LOOPBACK, local_ws_server.port),
        );
        wait_until(|| {
            peer_ws.sessions().is_connected(local.id())
                && local_ws.sessions().is_connected(peer.id())
        })
        .await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(local.state_of(peer.id()), sync_state::CONNECTED);
        // Without its notice, nothing would tell this device before the next poll.
        drop(peer_http);

        let exit = peer_ws.sessions().send_control(
            local.id(),
            message_type::NOTIFY_EXIT,
            Duration::from_secs(5),
        );
        assert!(exit.await);
        wait_until(|| local.state_of(peer.id()) == sync_state::DISCONNECTED).await;
        assert!(local.trusts(peer.id()));

        let remove = peer_ws.sessions().send_control(
            local.id(),
            message_type::NOTIFY_REMOVE,
            Duration::from_secs(5),
        );
        assert!(remove.await);
        wait_until(|| !known(&local, peer.id()) && !local.trusts(peer.id())).await;
        // Removal tells the peer back over the same session before closing it.
        let notice = tokio::time::timeout(Duration::from_secs(5), peer_notices.recv())
            .await
            .unwrap();
        assert_eq!(notice, Some(PeerNotice::Remove(local.id().into())));
        manager.stop();
        peer_ws.sessions().stop().await;
        local_ws.sessions().stop().await;
    }

    #[tokio::test]
    async fn recover_after_wake_probes_existing_websocket_immediately() {
        use crate::net::ws::test_support::ExtensionSession;
        use crate::net::ws::ws_routing;
        use crate::sync::test_support::serve;
        use tokio_tungstenite::tungstenite::Message as Wire;

        let local = Device::new("b-local-wake");
        let peer = Device::new("a-peer-wake");
        local.pair(&peer);
        let (manager, local_ws) = local.sync_manager_with_websocket();
        let local_ws_server = serve(ws_routing(local_ws.clone())).await;
        local.know(
            &peer,
            1,
            vec![host(LOOPBACK, 1)],
            sync_state::CONNECTED,
            Some(LOOPBACK),
        );
        // Establish the WebSocket session before starting SyncManager so its initial poll
        // sees an active WebSocket (simulating a peer already connected before sleep).
        let mut session = ExtensionSession::connect(local_ws_server.port, &peer, local.id()).await;
        wait_until(|| local_ws.sessions().is_connected(peer.id())).await;
        manager.start();
        wait_until(|| manager.get_sync_handler(peer.id()).is_some()).await;
        assert_eq!(local.state_of(peer.id()), sync_state::CONNECTED);

        // Wake recovery must immediately probe the existing WebSocket with a Ping frame
        // rather than waiting 30 s for the idle keepalive interval.
        manager.recover_after_wake();
        let frame = tokio::time::timeout(Duration::from_millis(500), session.next_raw())
            .await
            .expect("expected immediate wake ping within 500ms")
            .unwrap()
            .unwrap();
        assert!(
            matches!(frame, Wire::Ping(_)),
            "expected Ping frame on wake, got {frame:?}"
        );

        // Once the unresponsive/broken socket closes, SyncManager resolves and marks DISCONNECTED.
        drop(session);
        wait_until(|| local.state_of(peer.id()) == sync_state::DISCONNECTED).await;

        manager.stop();
        local_ws.sessions().stop().await;
    }

    #[tokio::test]
    async fn trust_sync_info_records_observed_remote_ip_and_updates_without_forcing_connected() {
        let desktop = Device::new("desktop");
        let peer = sync_info("vpn-peer", vec![host_at("192.168.1.20", 24)]);
        let manager = desktop.sync_manager();

        // Cross-subnet/VPN peer: host doesn't match LAN list, observed source IP is added as /32
        // candidate at the front without forcing CONNECTED.
        manager.trust_sync_info(&peer, None, Some("::ffff:100.64.0.5"));
        let stored = desktop.stored("vpn-peer");
        assert_eq!(stored.connect_state, sync_state::DISCONNECTED);
        assert_eq!(stored.connect_host_address, None);
        assert_eq!(stored.host_info_list[0].host_address, "100.64.0.5");
        assert_eq!(stored.host_info_list[0].network_prefix_length, 32);
        assert!(
            stored
                .host_info_list
                .iter()
                .any(|h| h.host_address == "192.168.1.20")
        );

        // Loopback observed remote IP is ignored.
        let peer2 = sync_info("loopback-peer", vec![host_at("192.168.1.30", 24)]);
        manager.trust_sync_info(&peer2, None, Some("127.0.0.1"));
        let stored2 = desktop.stored("loopback-peer");
        assert_eq!(stored2.host_info_list.len(), 1);
        assert_eq!(stored2.host_info_list[0].host_address, "192.168.1.30");
    }

    #[tokio::test]
    async fn reconcile_paired_manual_endpoint_authenticates_and_reconnects_disconnected_peer() {
        let desktop = Device::new("desktop");
        let phone = Device::new("phone");
        desktop.pair(&phone);
        let served = phone.serve().await;
        desktop.know(
            &phone,
            1,
            vec![host(REFUSING, 1)],
            sync_state::DISCONNECTED,
            None,
        );
        let manager = desktop.sync_manager();
        manager.start();
        wait_until(|| manager.get_sync_handler("phone").is_some()).await;
        assert_eq!(desktop.state_of("phone"), sync_state::DISCONNECTED);

        let mut updated = sync_info("phone", vec![host_at(LOOPBACK, 8)]);
        updated.endpoint_info.port = i32::from(served.port);
        let target = crate::net::HostAndPort::new(LOOPBACK, served.port);
        assert_eq!(
            manager
                .reconcile_paired_manual_endpoint(
                    &updated,
                    &target,
                    ManualPairedTargetMode::AddOrReconnect,
                )
                .await,
            ManualPairedOutcome::AuthenticatedConnected
        );

        wait_until(|| desktop.state_of("phone") == sync_state::CONNECTED).await;
        manager.stop();
    }

    #[tokio::test]
    async fn rejects_self_sync_info_writes_and_purges_stale_self_rows() {
        let desktop = Device::new("desktop");
        let local_device_id = desktop.sync_info_factory.device_id();
        let manager = desktop.sync_manager();
        let dummy_target = crate::net::HostAndPort::new("192.168.0.106", 13129);

        // 1. Same appInstanceId is rejected by all write paths.
        let self_by_id = sync_info("desktop", vec![host_at("192.168.0.106", 24)]);
        assert_eq!(
            manager.upsert_unpaired_sync_info(&self_by_id).await,
            UpsertUnpairedOutcome::Skipped
        );
        assert_eq!(
            manager
                .reconcile_paired_manual_endpoint(
                    &self_by_id,
                    &dummy_target,
                    ManualPairedTargetMode::AddOrReconnect,
                )
                .await,
            ManualPairedOutcome::Skipped
        );
        manager.trust_sync_info(&self_by_id, Some("192.168.0.106"), None);
        assert!(
            desktop
                .dao
                .get_sync_runtime_info("desktop")
                .unwrap()
                .is_none()
        );

        // 2. Different appInstanceId with identical hardware deviceId is also rejected.
        let mut self_by_device = sync_info("other-instance", vec![host_at("192.168.0.106", 24)]);
        self_by_device.endpoint_info.device_id = local_device_id.clone();
        assert_eq!(
            manager.upsert_unpaired_sync_info(&self_by_device).await,
            UpsertUnpairedOutcome::Skipped
        );
        assert_eq!(
            manager
                .reconcile_paired_manual_endpoint(
                    &self_by_device,
                    &dummy_target,
                    ManualPairedTargetMode::AddOrReconnect,
                )
                .await,
            ManualPairedOutcome::Skipped
        );
        manager.trust_sync_info(&self_by_device, Some("192.168.0.106"), None);
        assert!(
            desktop
                .dao
                .get_sync_runtime_info("other-instance")
                .unwrap()
                .is_none()
        );

        // 3. Stale self rows already present in SQLite (including any persisted trust key and
        //    cached cipher for a same-machine instance) are purged on start, never get
        //    handlers, and never appear in real_time_sync_runtime_infos.
        let same_machine_keys = crosspaste_crypto::SecureKeyPair::generate();
        desktop
            .secure_store
            .save_crypt_public_key(
                "other-instance",
                &same_machine_keys.crypt_public_key_bytes(),
            )
            .unwrap();
        assert!(
            desktop
                .secure_store
                .get_message_processor("other-instance")
                .is_ok()
        );
        let remote_keys = crosspaste_crypto::SecureKeyPair::generate();
        desktop
            .secure_store
            .save_crypt_public_key("remote-peer", &remote_keys.crypt_public_key_bytes())
            .unwrap();

        desktop
            .dao
            .insert_or_update_sync_info(&self_by_id, None)
            .unwrap();
        desktop
            .dao
            .insert_or_update_sync_info(&self_by_device, None)
            .unwrap();
        let remote = sync_info("remote-peer", vec![host_at("192.168.0.121", 24)]);
        desktop
            .dao
            .insert_or_update_sync_info(&remote, None)
            .unwrap();

        manager.start();
        wait_until(|| {
            desktop
                .dao
                .get_sync_runtime_info("desktop")
                .unwrap()
                .is_none()
                && desktop
                    .dao
                    .get_sync_runtime_info("other-instance")
                    .unwrap()
                    .is_none()
                && !desktop
                    .secure_store
                    .exist_crypt_public_key("other-instance")
                    .unwrap()
                && manager.get_sync_handler("remote-peer").is_some()
        })
        .await;

        assert!(
            desktop
                .secure_store
                .get_message_processor("other-instance")
                .is_err()
        );
        assert!(
            desktop
                .secure_store
                .exist_crypt_public_key("remote-peer")
                .unwrap()
        );
        assert!(manager.get_sync_handler("desktop").is_none());
        assert!(manager.get_sync_handler("other-instance").is_none());
        let published_ids: Vec<String> = manager
            .current_real_time_sync_runtime_infos()
            .into_iter()
            .map(|info| info.app_instance_id)
            .collect();
        assert_eq!(published_ids, vec!["remote-peer".to_owned()]);
        manager.stop();
    }

    #[tokio::test]
    async fn inbound_trust_sync_info_does_not_overwrite_outbound_observed_ip_and_lookup_is_endpoint_scoped()
     {
        let desktop = Device::new("desktop");
        let manager = desktop.sync_manager();

        // Record an outbound VPN observation for ("vpn-peer.ts.net", 13129).
        manager.sync_resolver.record_observed_outbound_ip(
            "peer-1",
            &crate::net::HostAndPort::new("vpn-peer.ts.net", 13129),
            Some("100.64.0.20"),
        );
        assert_eq!(
            manager.observed_outbound_ip("peer-1", "VPN-PEER.TS.NET", 13129),
            Some("100.64.0.20".into())
        );
        assert_eq!(
            manager.observed_outbound_ip("peer-1", "lan-peer.local", 13129),
            None
        );
        assert_eq!(
            manager.observed_outbound_ip("peer-1", "vpn-peer.ts.net", 13130),
            None
        );

        // An inbound heartbeat over LAN keeps the LAN IP as a return-address candidate
        // without replacing the outbound VPN observation.
        let mut inbound = sync_info("peer-1", vec![host_at("vpn-peer.ts.net", 32)]);
        inbound.endpoint_info.port = 13129;
        manager.trust_sync_info(&inbound, Some("lan-host.local"), Some("192.168.1.50"));

        let stored = desktop
            .dao
            .get_sync_runtime_info("peer-1")
            .unwrap()
            .unwrap();
        assert!(
            stored
                .host_info_list
                .iter()
                .any(|h| h.host_address == "192.168.1.50"),
            "inbound LAN IP must still be recorded as a return-address candidate"
        );
        assert_eq!(
            manager.observed_outbound_ip("peer-1", "vpn-peer.ts.net", 13129),
            Some("100.64.0.20".into()),
            "inbound LAN heartbeat must not overwrite outbound VPN observation"
        );
    }

    #[tokio::test]
    async fn apply_sync_runtime_infos_prunes_connected_and_removed_peers_from_ignore_verify() {
        let desktop = Device::new("desktop");
        desktop.know_as("connected-peer", 1, Vec::new(), sync_state::CONNECTED, None);
        desktop.know_as(
            "unverified-peer",
            1,
            Vec::new(),
            sync_state::UNVERIFIED,
            None,
        );
        desktop.know_as(
            "disconnected-peer",
            1,
            Vec::new(),
            sync_state::DISCONNECTED,
            None,
        );
        desktop.know_as(
            "to-remove-peer",
            1,
            Vec::new(),
            sync_state::UNVERIFIED,
            None,
        );

        let manager = desktop.sync_manager();
        manager.ignore_verify("connected-peer");
        manager.ignore_verify("unverified-peer");
        manager.ignore_verify("disconnected-peer");
        manager.ignore_verify("to-remove-peer");

        manager.start();
        wait_until(|| {
            manager.get_sync_handler("to-remove-peer").is_some()
                && !manager.current_ignore_verify().contains("connected-peer")
        })
        .await;

        // CLI pre-registers `ignore_verify` before inserting the new device into SQLite.
        // An unrelated device-list refresh (including removing another peer) must preserve the
        // pending CLI suppression while still pruning peers that actually disappeared.
        manager.ignore_verify("pending-cli-peer");
        desktop
            .dao
            .delete_sync_runtime_info("to-remove-peer")
            .unwrap();
        wait_until(|| {
            manager.get_sync_handler("to-remove-peer").is_none()
                && !manager.current_ignore_verify().contains("to-remove-peer")
        })
        .await;

        let ignored = manager.current_ignore_verify();
        assert!(!ignored.contains("connected-peer"));
        assert!(!ignored.contains("to-remove-peer"));
        assert!(ignored.contains("pending-cli-peer"));
        assert!(ignored.contains("unverified-peer"));
        assert!(ignored.contains("disconnected-peer"));

        // Once the CLI peer is inserted as UNVERIFIED it stays suppressed, and once it reaches
        // CONNECTED the suppression is pruned.
        desktop.know_as(
            "pending-cli-peer",
            1,
            Vec::new(),
            sync_state::UNVERIFIED,
            None,
        );
        wait_until(|| manager.get_sync_handler("pending-cli-peer").is_some()).await;
        assert!(manager.current_ignore_verify().contains("pending-cli-peer"));

        let mut connected_cli = desktop.stored("pending-cli-peer");
        connected_cli.connect_state = sync_state::CONNECTED;
        desktop.dao.update_connect_info(&connected_cli).unwrap();
        wait_until(|| !manager.current_ignore_verify().contains("pending-cli-peer")).await;

        manager.stop();
    }

    #[tokio::test]
    async fn network_change_during_ws_fallback_grace_reschedules_connected_peer_reverse_dial() {
        use crate::net::ws::{WsClientConnector, ws_routing};

        // On the same desktop platform weight, `z-local` > `a-peer`, making `local` the
        // non-preferred WebSocket initiator so it waits for the reverse-channel grace window.
        let local = Device::new("z-local-netchange");
        let peer = Device::new("a-peer-netchange");
        local.pair(&peer);

        let peer_ws = WsClientConnector::new(
            peer.app_info.clone(),
            peer.secure_store.clone(),
            Arc::default(),
        );
        let peer_server = peer
            .serve_routes(peer.sync_manager(), ws_routing(peer_ws.clone()))
            .await;

        let local_ws = WsClientConnector::new(
            local.app_info.clone(),
            local.secure_store.clone(),
            Arc::default(),
        );
        assert!(!local_ws.should_initiate_connection(peer.id(), crate::platform_utils::platform()));

        let resolver = local
            .resolver_with_websocket(local_ws.clone())
            .with_ws_fallback_grace(Duration::from_millis(250));
        let manager = Arc::new(SyncManager::new(Arc::new(resolver), local.dao.clone()));

        local.know(
            &peer,
            peer_server.port,
            vec![host(LOOPBACK, 1)],
            sync_state::DISCONNECTED,
            None,
        );
        manager.start();

        // Wait until the initial resolve reaches CONNECTED and schedules the grace-period dial.
        wait_until(|| {
            local.state_of(peer.id()) == sync_state::CONNECTED
                && manager
                    .sync_resolver
                    .pending_ws_fallback_address(peer.id())
                    .is_some()
        })
        .await;
        assert!(!local_ws.sessions().is_connected(peer.id()));

        // Simulate an OS network change mid-grace-window: the cancelled fallback peer must be
        // immediately re-resolved and establish the reverse WebSocket without waiting 60s.
        manager.fast_reconnect_disconnected();
        wait_until(|| {
            local_ws.sessions().is_connected(peer.id())
                && peer_ws.sessions().is_connected(local.id())
        })
        .await;

        manager.stop();
        local_ws.sessions().stop().await;
        peer_ws.sessions().stop().await;
    }
}
