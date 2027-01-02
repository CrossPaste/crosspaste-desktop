use axum::Router;
use axum::http::HeaderValue;
use axum::response::IntoResponse;
use axum::routing::get;

use super::handshake::POST_PAIRING_COMMIT_GRACE_MILLIS;
use super::*;
use crate::net::HostAndPort;
use crate::net::paste_client::HEADER_APP_INSTANCE_ID;
use crate::net::response::{fail_response, success_json};
use crate::net::sync_api::VersionRelation;
use crate::sync::sync_event::{DiscoveryHint, ResolveCallback};
use crate::sync::test_support::{Callback, Device, LOOPBACK, REFUSING, closed_port, host, serve};
use crosspaste_core::exception::StandardErrorCode;

async fn resolve(device: &Device, peer_id: &str, callback: ResolveCallback) -> i32 {
    let resolver = device.resolver();
    let info = device.stored(peer_id);
    let state = resolver.resolve(&info, &callback).await.unwrap();
    if state == sync_state::DISCONNECTED {
        callback.mark_poll_failure();
    }
    state
}

#[tokio::test]
async fn discovery_refreshes_a_changed_endpoint_and_reconnects_at_the_same_address() {
    let local = Device::new("local");
    let peer = Device::new("peer");
    local.pair(&peer);
    let connector = WsClientConnector::new(
        peer.app_info.clone(),
        peer.secure_store.clone(),
        Arc::default(),
    );
    let listening = peer
        .serve_routes(
            peer.sync_manager(),
            crate::net::ws::ws_routing(connector.clone()),
        )
        .await;
    let hint = DiscoveryHint::mdns(
        peer.id().into(),
        listening.port,
        vec![LOOPBACK.parse().unwrap()],
    );

    for (old_address, old_port, state) in [
        (REFUSING, 1, sync_state::CONNECTED),
        (LOOPBACK, listening.port, sync_state::DISCONNECTED),
    ] {
        local.know(
            &peer,
            old_port,
            vec![host(old_address, 0)],
            state,
            Some(old_address),
        );
        let resolver = local.resolver();
        let changes = local.dao.subscribe();
        let before = *changes.borrow();
        resolver.refresh_endpoint(&hint).await.unwrap();
        let stored = local.stored(peer.id());
        assert_eq!(stored.connect_state, sync_state::CONNECTED);
        assert_eq!(stored.connect_host_address.as_deref(), Some(LOOPBACK));
        assert_eq!(stored.port, i32::from(listening.port));
        assert_eq!(*changes.borrow(), before + 1);
        crate::sync::test_support::wait_until(|| resolver.ws_sessions().is_connected(peer.id()))
            .await;
        resolver.refresh_endpoint(&hint).await.unwrap();
        assert_eq!(*changes.borrow(), before + 1);
        resolver.ws_sessions().stop().await;
    }
    connector.sessions().stop().await;
}

#[tokio::test]
async fn discovery_authenticates_and_refreshes_an_http_only_endpoint() {
    let local = Device::new("local");
    let peer = Device::new("peer");
    local.pair(&peer);
    let listening = peer.serve().await;
    let original = local.know(
        &peer,
        closed_port().await,
        vec![host(REFUSING, 0)],
        sync_state::DISCONNECTED,
        Some(REFUSING),
    );
    let resolver = local.resolver();
    let changes = local.dao.subscribe();
    let before = *changes.borrow();
    resolver
        .refresh_discovered_peer(DiscoveryHint::mdns(
            peer.id().into(),
            listening.port,
            vec![LOOPBACK.parse().unwrap()],
        ))
        .await;
    let stored = local.stored(peer.id());
    assert_eq!(stored.connect_state, sync_state::CONNECTED);
    assert_eq!(stored.connect_host_address.as_deref(), Some(LOOPBACK));
    assert_eq!(stored.port, i32::from(listening.port));
    assert_ne!(stored.port, original.port);
    assert_eq!(*changes.borrow(), before + 1);
    assert!(!resolver.ws_sessions().is_connected(peer.id()));
}

#[tokio::test]
async fn discovery_rejects_unsigned_wrong_key_replayed_and_redirected_http_proofs() {
    use axum::extract::Path;
    use axum::response::Redirect;

    use crate::net::sync_api::{ENDPOINT_PROOF_PREFIX, VERSION, endpoint_proof_message};

    let local = Device::new("local");
    let peer = Device::new("peer");
    local.pair(&peer);
    let original = local.know(
        &peer,
        closed_port().await,
        vec![host(REFUSING, 0)],
        sync_state::DISCONNECTED,
        Some(REFUSING),
    );
    let impostor = Device::new(peer.id());
    impostor.trust(local.id(), &local);
    let wrong_key = impostor.serve().await;
    let unsigned = serve(fake_peer(VERSION, "peer", None)).await;
    let route = format!("{ENDPOINT_PROOF_PREFIX}{{nonce}}");
    let stale_proof = peer
        .secure_store
        .get_message_processor(local.id())
        .unwrap()
        .authentication_code(&endpoint_proof_message(
            local.id(),
            peer.id(),
            uuid::Uuid::nil(),
        ));
    let replay = serve(
        fake_peer(VERSION, "peer", None)
            .route(&route, get(move || async move { stale_proof.to_vec() })),
    )
    .await;
    let real = peer.serve().await;
    let redirect = serve(fake_peer(VERSION, "peer", None).route(
        &route,
        get(move |Path(nonce): Path<String>| async move {
            Redirect::temporary(&format!(
                "http://{LOOPBACK}:{}{ENDPOINT_PROOF_PREFIX}{nonce}",
                real.port
            ))
        }),
    ))
    .await;
    let resolver = local.resolver();
    for listener in [&unsigned, &wrong_key, &replay, &redirect] {
        resolver
            .refresh_discovered_peer(DiscoveryHint::mdns(
                peer.id().into(),
                listener.port,
                vec![LOOPBACK.parse().unwrap()],
            ))
            .await;
        assert_eq!(local.stored(peer.id()), original);
    }
}

#[tokio::test]
async fn failed_discovery_proof_preserves_connection_and_throttles_duplicates() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let local = Device::new("local");
    let peer = Device::new("peer");
    let impersonator = Device::new(peer.id());
    local.pair(&peer);
    impersonator.trust(local.id(), &local);
    local.know(
        &peer,
        1,
        vec![host(REFUSING, 0)],
        sync_state::CONNECTED,
        Some(REFUSING),
    );
    let connector = WsClientConnector::new(
        impersonator.app_info.clone(),
        impersonator.secure_store.clone(),
        Arc::default(),
    );
    let probes = Arc::new(AtomicUsize::new(0));
    let routes = fake_peer(crate::net::sync_api::VERSION, "peer", None)
        .merge(crate::net::ws::ws_routing(connector))
        .layer(axum::middleware::from_fn({
            let probes = probes.clone();
            move |request: axum::extract::Request, next: axum::middleware::Next| {
                let probes = probes.clone();
                async move {
                    if request.uri().path() == "/ws/sync" {
                        probes.fetch_add(1, Ordering::Relaxed);
                    }
                    next.run(request).await
                }
            }
        }));
    let listening = serve(routes).await;
    let resolver = local.resolver();
    let hint = DiscoveryHint::mdns(
        peer.id().into(),
        listening.port,
        vec![LOOPBACK.parse().unwrap()],
    );
    let before = local.stored(peer.id());
    let key = local.secure_store.get_message_processor(peer.id()).unwrap();
    for _ in 0..2 {
        resolver.refresh_endpoint(&hint).await.unwrap();
    }
    assert_eq!(probes.load(Ordering::Relaxed), 1);
    assert_eq!(local.stored(peer.id()), before);
    assert!(Arc::ptr_eq(
        &key,
        &local.secure_store.get_message_processor(peer.id()).unwrap()
    ));

    let other_peer = Device::new("other-peer");
    local.pair(&other_peer);
    local.know(&other_peer, 1, Vec::new(), sync_state::DISCONNECTED, None);
    let address = HostAndPort::new(LOOPBACK, listening.port);
    assert!(!resolver.take_discovery_attempt(peer.id(), &address));
    assert!(resolver.take_discovery_attempt(other_peer.id(), &address));
    assert!(resolver.take_discovery_attempt(peer.id(), &HostAndPort::new(LOOPBACK, 32123)));
}

#[tokio::test]
async fn discovery_probes_do_not_block_resolve_or_overwrite_a_newer_endpoint() {
    use tokio::sync::Notify;

    let local = Device::new("local");
    let peer = Device::new("peer");
    local.pair(&peer);
    let connector = WsClientConnector::new(
        peer.app_info.clone(),
        peer.secure_store.clone(),
        Arc::default(),
    );
    let probing = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let candidate = peer
        .serve_routes(
            peer.sync_manager(),
            crate::net::ws::ws_routing(connector.clone()).layer(axum::middleware::from_fn({
                let (probing, release) = (probing.clone(), release.clone());
                move |request, next: axum::middleware::Next| {
                    let (probing, release) = (probing.clone(), release.clone());
                    async move {
                        probing.notify_one();
                        release.notified().await;
                        next.run(request).await
                    }
                }
            })),
        )
        .await;
    let old_port = closed_port().await;
    let original = local.know(&peer, old_port, Vec::new(), sync_state::DISCONNECTED, None);
    let resolver = local.resolver();
    let refreshing = resolver.refresh_discovered_peer(DiscoveryHint::mdns(
        peer.id().into(),
        candidate.port,
        vec![LOOPBACK.parse().unwrap()],
    ));
    let concurrent = async {
        probing.notified().await;
        tokio::time::timeout(
            Duration::from_secs(1),
            resolver.emit_event(SyncEvent::ForceResolve {
                sync_runtime_info: original.clone(),
                callback: Callback::new().manual(),
            }),
        )
        .await
        .expect("Resolve must finish while discovery is still waiting on the network");
        local
            .dao
            .update_connect_info(&SyncRuntimeInfo {
                port: 32123,
                ..original.clone()
            })
            .unwrap();
        release.notify_one();
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(refreshing, concurrent);
    })
    .await
    .unwrap();
    assert_eq!(local.stored(peer.id()).port, 32123);
    assert_eq!(local.state_of(peer.id()), sync_state::DISCONNECTED);
    assert!(!resolver.ws_sessions().is_connected(peer.id()));
    connector.sessions().stop().await;
}

#[tokio::test]
async fn discovery_keeps_a_reachable_http_endpoint() {
    let local = Device::new("local");
    let peer = Device::new("peer");
    local.pair(&peer);
    let current = peer.serve().await;
    let connector = WsClientConnector::new(
        peer.app_info.clone(),
        peer.secure_store.clone(),
        Arc::default(),
    );
    let candidate = peer
        .serve_routes(
            peer.sync_manager(),
            crate::net::ws::ws_routing(connector.clone()),
        )
        .await;
    let original = local.know(
        &peer,
        current.port,
        vec![host(LOOPBACK, 0)],
        sync_state::CONNECTED,
        Some(LOOPBACK),
    );
    let resolver = local.resolver();
    resolver
        .refresh_discovered_peer(DiscoveryHint::mdns(
            peer.id().into(),
            candidate.port,
            vec![LOOPBACK.parse().unwrap()],
        ))
        .await;
    assert_eq!(local.stored(peer.id()), original);
    assert!(!resolver.ws_sessions().is_connected(peer.id()));
    connector.sessions().stop().await;
}

/// A peer answering telnet with `version` as `identity`, and the heartbeat with `heartbeat`.
fn fake_peer(version: i32, identity: &'static str, heartbeat: Option<StandardErrorCode>) -> Router {
    Router::new()
        .route(
            "/sync/telnet",
            get(move || async move {
                let mut response = success_json(version);
                response
                    .headers_mut()
                    .insert(HEADER_APP_INSTANCE_ID, HeaderValue::from_static(identity));
                response
            }),
        )
        .route(
            "/sync/heartbeat",
            get(move || async move {
                match heartbeat {
                    Some(code) => fail_response(code),
                    None => success_json(version).into_response(),
                }
            }),
        )
}

#[tokio::test]
async fn a_reachable_paired_peer_connects_in_one_pass() {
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

    let callback = Callback::new();
    assert_eq!(
        resolve(&desktop, "phone", callback.polling()).await,
        sync_state::CONNECTED
    );
    let stored = desktop.stored("phone");
    assert_eq!(stored.connect_host_address.as_deref(), Some(LOOPBACK));
    assert_eq!(stored.connect_network_prefix_length, Some(8));
    assert_eq!(callback.version_relation(), VersionRelation::EqualTo);
    assert_eq!(callback.polling.current_fail_count(), 0);
}

#[tokio::test]
async fn the_fast_probe_skips_another_device_and_the_race_finds_the_peer() {
    let desktop = Device::new("desktop");
    let phone = Device::new("phone");
    desktop.pair(&phone);
    let served = phone.serve().await;
    // The freshest address refuses; the older one is the peer
    desktop.know(
        &phone,
        served.port,
        vec![host(REFUSING, 2), host(LOOPBACK, 1)],
        sync_state::DISCONNECTED,
        None,
    );
    assert_eq!(
        resolve(&desktop, "phone", Callback::new().manual()).await,
        sync_state::CONNECTED
    );
    assert_eq!(
        desktop.stored("phone").connect_host_address.as_deref(),
        Some(LOOPBACK)
    );

    // An address answering as another device is never taken
    let ghost = serve(fake_peer(VERSION_FOR_TESTS, "ghost", None)).await;
    desktop.know(
        &phone,
        ghost.port,
        vec![host(LOOPBACK, 1)],
        sync_state::CONNECTING,
        None,
    );
    assert_eq!(
        resolve(&desktop, "phone", Callback::new().manual()).await,
        sync_state::DISCONNECTED
    );
}

const VERSION_FOR_TESTS: i32 = crate::net::sync_api::VERSION;

#[tokio::test]
async fn an_unreachable_peer_is_written_disconnected_once_and_backs_off() {
    let desktop = Device::new("desktop");
    let port = closed_port().await;
    desktop.know_as(
        "phone",
        port,
        vec![host(LOOPBACK, 1)],
        sync_state::CONNECTING,
        None,
    );

    let callback = Callback::new();
    assert_eq!(
        resolve(&desktop, "phone", callback.polling()).await,
        sync_state::DISCONNECTED
    );
    assert_eq!(desktop.state_of("phone"), sync_state::DISCONNECTED);
    assert_eq!(callback.polling.current_fail_count(), 1);

    // Already DISCONNECTED: nothing is written
    let mut changes = desktop.dao.subscribe();
    changes.mark_unchanged();
    assert_eq!(
        resolve(&desktop, "phone", callback.polling()).await,
        sync_state::DISCONNECTED
    );
    assert!(!changes.has_changed().unwrap());
    assert_eq!(callback.polling.current_fail_count(), 2);

    // A manual resolve never moves the backoff
    resolve(&desktop, "phone", callback.manual()).await;
    assert_eq!(callback.polling.current_fail_count(), 2);
}

#[tokio::test]
async fn without_a_local_interface_nothing_is_probed() {
    let desktop = Device::new("desktop");
    let phone = Device::new("phone");
    desktop.pair(&phone);
    let served = phone.serve().await;
    desktop.know(
        &phone,
        served.port,
        vec![host(LOOPBACK, 1)],
        sync_state::CONNECTING,
        None,
    );
    desktop.interfaces.lock().unwrap().clear();

    assert_eq!(
        resolve(&desktop, "phone", Callback::new().manual()).await,
        sync_state::DISCONNECTED
    );
    assert_eq!(desktop.state_of("phone"), sync_state::DISCONNECTED);
    // The peer was never told about this device
    assert!(
        phone
            .dao
            .get_sync_runtime_info("desktop")
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn another_protocol_version_is_incompatible() {
    let desktop = Device::new("desktop");
    let older = serve(fake_peer(VERSION_FOR_TESTS - 1, "phone", None)).await;
    desktop.know_as(
        "phone",
        older.port,
        vec![host(LOOPBACK, 1)],
        sync_state::DISCONNECTED,
        None,
    );

    let callback = Callback::new();
    assert_eq!(
        resolve(&desktop, "phone", callback.manual()).await,
        sync_state::INCOMPATIBLE
    );
    assert_eq!(callback.version_relation(), VersionRelation::HigherThan);
    assert_eq!(
        desktop.stored("phone").connect_host_address.as_deref(),
        Some(LOOPBACK)
    );
}

#[tokio::test]
async fn without_a_key_a_reachable_peer_waits_for_pairing() {
    let desktop = Device::new("desktop");
    let phone = Device::new("phone");
    let served = phone.serve().await;
    desktop.know(
        &phone,
        served.port,
        vec![host(LOOPBACK, 1)],
        sync_state::DISCONNECTED,
        None,
    );

    let callback = Callback::new();
    assert_eq!(
        resolve(&desktop, "phone", callback.polling()).await,
        sync_state::UNVERIFIED
    );
    assert_eq!(
        desktop.stored("phone").connect_host_address.as_deref(),
        Some(LOOPBACK)
    );

    // Still there: stays UNVERIFIED without a write, and no backoff
    assert_eq!(
        resolve(&desktop, "phone", callback.polling()).await,
        sync_state::UNVERIFIED
    );
    assert_eq!(callback.polling.current_fail_count(), 0);

    // Pairing saved the keys: the next pass connects
    desktop.pair(&phone);
    assert_eq!(
        resolve(&desktop, "phone", callback.polling()).await,
        sync_state::CONNECTED
    );

    // Gone while unverified
    let desktop = Device::new("desktop");
    let port = closed_port().await;
    desktop.know_as(
        "phone",
        port,
        Vec::new(),
        sync_state::UNVERIFIED,
        Some(LOOPBACK),
    );
    assert_eq!(
        resolve(&desktop, "phone", Callback::new().manual()).await,
        sync_state::DISCONNECTED
    );
}

#[tokio::test]
async fn a_peer_that_lost_this_device_s_key_is_unmatched_and_re_pairs() {
    let desktop = Device::new("desktop");
    let phone = Device::new("phone");
    desktop.trust("phone", &phone);
    let served = phone.serve().await;
    desktop.know(
        &phone,
        served.port,
        Vec::new(),
        sync_state::CONNECTING,
        Some(LOOPBACK),
    );

    assert_eq!(
        resolve(&desktop, "phone", Callback::new().manual()).await,
        sync_state::UNVERIFIED
    );
    assert!(!desktop.trusts("phone"), "the stale key is deleted");
}

/// The fake peer only answers plain heartbeats: no local interface, so nothing to
/// advertise.
#[tokio::test]
async fn heartbeat_failures_map_to_states() {
    for (code, expected) in [
        (
            StandardErrorCode::NOT_MATCH_APP_INSTANCE_ID,
            sync_state::DISCONNECTED,
        ),
        (StandardErrorCode::UNKNOWN_ERROR, sync_state::DISCONNECTED),
    ] {
        let desktop = Device::new("desktop");
        desktop.interfaces.lock().unwrap().clear();
        desktop.trust("phone", &Device::new("phone"));
        let peer = serve(fake_peer(VERSION_FOR_TESTS, "phone", Some(code))).await;
        desktop.know_as(
            "phone",
            peer.port,
            Vec::new(),
            sync_state::CONNECTING,
            Some(LOOPBACK),
        );
        assert_eq!(
            resolve(&desktop, "phone", Callback::new().manual()).await,
            expected,
            "{code:?}"
        );
        // At the address tried
        assert_eq!(
            desktop.stored("phone").connect_host_address.as_deref(),
            Some(LOOPBACK)
        );
    }

    // A heartbeat answered with another version
    let desktop = Device::new("desktop");
    desktop.interfaces.lock().unwrap().clear();
    desktop.trust("phone", &Device::new("phone"));
    let newer = serve(fake_peer(VERSION_FOR_TESTS + 1, "phone", None)).await;
    desktop.know_as(
        "phone",
        newer.port,
        Vec::new(),
        sync_state::CONNECTING,
        Some(LOOPBACK),
    );
    let callback = Callback::new();
    assert_eq!(
        resolve(&desktop, "phone", callback.manual()).await,
        sync_state::INCOMPATIBLE
    );
    assert_eq!(callback.version_relation(), VersionRelation::LowerThan);
}

#[tokio::test]
async fn a_connected_peer_that_moved_is_switched_without_a_disconnect() {
    let desktop = Device::new("desktop");
    let phone = Device::new("phone");
    desktop.pair(&phone);
    let served = phone.serve().await;
    desktop.know(
        &phone,
        served.port,
        vec![host(LOOPBACK, 1)],
        sync_state::CONNECTED,
        Some(REFUSING),
    );
    let changes = desktop.dao.subscribe();
    let before = *changes.borrow();

    let callback = Callback::new();
    assert_eq!(
        resolve(&desktop, "phone", callback.polling()).await,
        sync_state::CONNECTED
    );
    assert_eq!(
        desktop.stored("phone").connect_host_address.as_deref(),
        Some(LOOPBACK)
    );
    // The successful switch writes CONNECTING and CONNECTED.
    assert_eq!(*changes.borrow(), before + 2);
    assert_eq!(callback.polling.current_fail_count(), 0);

    // Nothing reachable at all
    drop(served);
    let port = closed_port().await;
    desktop.know(
        &phone,
        port,
        vec![host(LOOPBACK, 1)],
        sync_state::CONNECTED,
        Some(LOOPBACK),
    );
    assert_eq!(
        resolve(&desktop, "phone", callback.polling()).await,
        sync_state::DISCONNECTED
    );
    assert_eq!(desktop.state_of("phone"), sync_state::DISCONNECTED);
    assert_eq!(callback.polling.current_fail_count(), 1);
}

#[tokio::test]
async fn a_connected_peer_s_address_counts_even_when_evicted_from_its_list() {
    let desktop = Device::new("desktop");
    let phone = Device::new("phone");
    desktop.pair(&phone);
    let served = phone.serve().await;
    desktop.know(
        &phone,
        served.port,
        vec![host(REFUSING, 1)],
        sync_state::CONNECTED,
        Some(LOOPBACK),
    );
    let mut changes = desktop.dao.subscribe();
    changes.mark_unchanged();
    assert_eq!(
        resolve(&desktop, "phone", Callback::new().manual()).await,
        sync_state::CONNECTED
    );
    assert!(
        !changes.has_changed().unwrap(),
        "still connected: nothing written"
    );
}

#[tokio::test]
async fn the_heartbeat_advertises_this_device_once_per_address_change() {
    let desktop = Device::new("desktop");
    let phone = Device::new("phone");
    desktop.pair(&phone);
    let served = phone.serve().await;
    desktop.know(
        &phone,
        served.port,
        Vec::new(),
        sync_state::CONNECTED,
        Some(LOOPBACK),
    );
    let resolver = desktop.resolver();
    async fn pass_with(resolver: &SyncResolver, desktop: &Device) -> i32 {
        let info = desktop.stored("phone");
        resolver
            .resolve(&info, &Callback::new().manual())
            .await
            .unwrap()
    }
    let pass = |resolver| pass_with(resolver, &desktop);

    assert_eq!(pass(&resolver).await, sync_state::CONNECTED);
    assert_eq!(phone.state_of("desktop"), sync_state::CONNECTED);
    let advertised = resolver.last_advertised("phone").unwrap();
    assert_eq!(advertised.advertised_hosts[0].host_address, LOOPBACK);

    // The same address: a plain heartbeat, the peer's record is not rewritten
    let mut peer_changes = phone.dao.subscribe();
    peer_changes.mark_unchanged();
    pass(&resolver).await;
    assert!(!peer_changes.has_changed().unwrap());

    // A new local address (another prefix on the same subnet) is advertised again
    desktop.interfaces.lock().unwrap()[0].network_prefix_length = 16;
    pass(&resolver).await;
    assert_eq!(
        resolver.last_advertised("phone").unwrap().advertised_hosts[0].network_prefix_length,
        16
    );

    // A failed heartbeat forgets it, so a reconnect advertises again
    drop(served);
    pass(&resolver).await;
    assert!(resolver.last_advertised("phone").is_none());
}

#[tokio::test]
async fn an_event_for_a_removed_device_does_nothing_and_still_completes() {
    let desktop = Device::new("desktop");
    let resolver = desktop.resolver();
    let callback = Callback::new();
    let (on_complete, completed) = tokio::sync::oneshot::channel();
    let event = SyncEvent::Resolve {
        sync_runtime_info: desktop.know_as("phone", 1, Vec::new(), sync_state::UNVERIFIED, None),
        callback: ResolveCallback::new(callback.version_relation.clone(), None, Some(on_complete)),
    };
    desktop.dao.delete_sync_runtime_info("phone").unwrap();
    resolver.emit_event(event).await;
    assert!(completed.await.is_err(), "completion is the dropped sender");
}

#[tokio::test]
async fn cross_subnet_heartbeat_advertises_once_then_uses_get_until_force_resolve() {
    let desktop = Device::new("desktop");
    let phone = Device::new("phone");
    desktop.pair(&phone);
    // Put desktop on a different subnet from LOOPBACK (127.0.0.1) so subnet_matched_host_info
    // is empty (simulating a cross-subnet / VPN peer).
    *desktop.interfaces.lock().unwrap() = vec![NetworkInterfaceInfo {
        name: "en0".into(),
        network_prefix_length: 24,
        host_address: "192.168.50.10".into(),
        is_likely_virtual: false,
        kind: Default::default(),
    }];
    desktop.port.send_replace(13129);
    let served = phone.serve().await;
    desktop.know(
        &phone,
        served.port,
        vec![host(LOOPBACK, 1)],
        sync_state::DISCONNECTED,
        None,
    );
    let resolver = desktop.resolver();

    // First contact sends one authenticated POST /sync/heartbeat/syncInfo even though
    // subnet_matched_host_info is empty, recording the peer on phone.
    let info = desktop.stored("phone");
    assert_eq!(
        resolver
            .resolve(&info, &Callback::new().manual())
            .await
            .unwrap(),
        sync_state::CONNECTED
    );
    assert!(resolver.last_advertised("phone").is_some());
    assert!(
        resolver
            .last_advertised("phone")
            .unwrap()
            .advertised_hosts
            .is_empty()
    );
    assert!(
        phone
            .dao
            .get_sync_runtime_info("desktop")
            .unwrap()
            .is_some()
    );

    // Steady-state second heartbeat drops back to plain GET (peer DB not rewritten).
    let mut peer_changes = phone.dao.subscribe();
    peer_changes.mark_unchanged();
    let info = desktop.stored("phone");
    assert_eq!(
        resolver
            .resolve(&info, &Callback::new().manual())
            .await
            .unwrap(),
        sync_state::CONNECTED
    );
    assert!(!peer_changes.has_changed().unwrap());

    // ForceResolve invalidates the heartbeat advertisement cache and re-advertises once.
    let callback = Callback::new();
    let (tx, rx) = tokio::sync::oneshot::channel();
    resolver
        .emit_event(SyncEvent::ForceResolve {
            sync_runtime_info: desktop.stored("phone"),
            callback: ResolveCallback::new(callback.version_relation, None, Some(tx)),
        })
        .await;
    assert_eq!(rx.await.unwrap(), sync_state::CONNECTED);
    assert!(resolver.last_advertised("phone").is_some());
}

#[tokio::test]
async fn heartbeat_does_not_block_when_port_unready_and_flushes_over_ws_when_ready() {
    let desktop = Device::new("desktop");
    let phone = Device::new("phone");
    desktop.pair(&phone);
    // Local inbound server port is NOT ready yet (0).
    desktop.port.send_replace(0);
    let phone_ws = WsClientConnector::new(
        phone.app_info.clone(),
        phone.secure_store.clone(),
        Arc::default(),
    );
    let served = phone
        .serve_routes(
            phone.sync_manager(),
            crate::net::ws::ws_routing(phone_ws.clone()),
        )
        .await;
    desktop.know(
        &phone,
        served.port,
        vec![host(LOOPBACK, 1)],
        sync_state::DISCONNECTED,
        None,
    );
    let resolver = desktop.resolver();

    // Must NOT stall waiting on desktop.port > 0; falls back to plain GET and marks pending.
    let info = desktop.stored("phone");
    let state = tokio::time::timeout(
        Duration::from_secs(2),
        resolver.resolve(&info, &Callback::new().manual()),
    )
    .await
    .expect("heartbeat must not block while local port == 0")
    .unwrap();
    assert_eq!(state, sync_state::CONNECTED);
    assert!(resolver.is_pending_heartbeat_advertise("phone"));
    assert!(resolver.last_advertised("phone").is_none());
    assert!(
        phone
            .dao
            .get_sync_runtime_info("desktop")
            .unwrap()
            .is_none()
    );

    // Even if WebSocket upgrades while port == 0, verify_connection keeps pending until port > 0
    // and then flushes the deferred POST /sync/heartbeat/syncInfo without closing WS.
    crate::sync::test_support::wait_until(|| resolver.ws_sessions().is_connected("phone")).await;
    let info = desktop.stored("phone");
    assert_eq!(
        resolver
            .resolve(&info, &Callback::new().manual())
            .await
            .unwrap(),
        sync_state::CONNECTED
    );
    assert!(resolver.is_pending_heartbeat_advertise("phone"));

    desktop.port.send_replace(14567);
    let info = desktop.stored("phone");
    assert_eq!(
        resolver
            .resolve(&info, &Callback::new().manual())
            .await
            .unwrap(),
        sync_state::CONNECTED
    );
    assert!(!resolver.is_pending_heartbeat_advertise("phone"));
    assert!(resolver.last_advertised("phone").is_some());
    assert!(resolver.ws_sessions().is_connected("phone"));
    assert_eq!(
        phone
            .dao
            .get_sync_runtime_info("desktop")
            .unwrap()
            .unwrap()
            .port,
        14567
    );

    resolver.ws_sessions().stop().await;
    phone_ws.sessions().stop().await;
}

#[tokio::test]
async fn post_pairing_commit_grace_retries_decrypt_fail_and_preserves_key() {
    use crosspaste_core::dto::pairing_v3::PairingCommitAckV3;
    use crosspaste_crypto::pairing::Spake2PakeProvider;

    use crate::net::client_api::pairing_v3::PairingV3ClientApi;
    use crate::net::paste_client::PasteClient;
    use crate::pairing::acceptance_window::PairingAcceptanceWindow;
    use crate::pairing::protocol_service::PairingV3Timings;
    use crate::pairing::rate_limiter::PairingRateLimiter;
    use crate::pairing::receipt_cache::{Lookup, PairingReceiptCache};
    use crate::pairing::session_store::PairingSessionStore;
    use crate::pairing::test_clock::ManualClock;

    let desktop = Device::new("desktop");
    desktop.interfaces.lock().unwrap().clear();
    let phone = Device::new("phone");
    desktop.pair(&phone);

    let clock = ManualClock::default();
    let receipt_cache = Arc::new(PairingReceiptCache::new(60_000, 8, clock.clock()));
    let paste_client = Arc::new(PasteClient::new(
        desktop.app_info.app_instance_id.clone(),
        desktop.secure_store.clone(),
    ));
    let pairing_v3 = Arc::new(PairingProtocolV3Service::new(
        desktop.app_info.clone(),
        Arc::new(PairingV3ClientApi::new(paste_client)),
        Arc::new(Spake2PakeProvider::new()),
        receipt_cache.clone(),
        Arc::new(PairingRateLimiter::with_defaults(clock.clock())),
        desktop.secure_store.clone(),
        Arc::new(PairingSessionStore::with_defaults(clock.clock())),
        Arc::new(PairingAcceptanceWindow::with_defaults(clock.clock())),
        Arc::new(|| true),
        PairingV3Timings::default(),
        clock.clock(),
    ));

    let ack = PairingCommitAckV3 {
        session_id: b"s1".to_vec(),
        transcript_hash: vec![1; 32],
        receipt_mac: vec![2; 32],
    };
    receipt_cache.record_or_lookup("s1", "phone", "mac-1", &ack);

    // Configurable peer that returns `DECRYPT_FAIL` for the next `remaining_failures`
    // heartbeats and `200 OK` afterwards (serving both plain GET and encrypted POST routes).
    let remaining_failures = Arc::new(Mutex::new(1usize));
    let failures_for_get = remaining_failures.clone();
    let failures_for_post = remaining_failures.clone();
    let peer = serve(
        Router::new()
            .route(
                "/sync/telnet",
                get(|| async {
                    let mut response = success_json(VERSION_FOR_TESTS);
                    response
                        .headers_mut()
                        .insert(HEADER_APP_INSTANCE_ID, HeaderValue::from_static("phone"));
                    response
                }),
            )
            .route(
                "/sync/heartbeat",
                get(move || {
                    let failures = failures_for_get.clone();
                    async move {
                        let should_fail = {
                            let mut remaining = failures.lock().unwrap();
                            if *remaining > 0 {
                                *remaining -= 1;
                                true
                            } else {
                                false
                            }
                        };
                        if should_fail {
                            fail_response(StandardErrorCode::DECRYPT_FAIL)
                        } else {
                            success_json(VERSION_FOR_TESTS).into_response()
                        }
                    }
                }),
            )
            .route(
                "/sync/heartbeat/syncInfo",
                axum::routing::post(move || {
                    let failures = failures_for_post.clone();
                    async move {
                        let should_fail = {
                            let mut remaining = failures.lock().unwrap();
                            if *remaining > 0 {
                                *remaining -= 1;
                                true
                            } else {
                                false
                            }
                        };
                        if should_fail {
                            fail_response(StandardErrorCode::DECRYPT_FAIL)
                        } else {
                            success_json(VERSION_FOR_TESTS).into_response()
                        }
                    }
                }),
            )
            .layer(axum::middleware::from_fn_with_state(
                phone.secure_store.clone(),
                crate::net::plugin::server_encryption::server_encryption,
            )),
    )
    .await;

    let resolver = desktop.resolver().with_pairing_v3(pairing_v3.clone());
    desktop.know(
        &phone,
        peer.port,
        Vec::new(),
        sync_state::CONNECTING,
        Some(LOOPBACK),
    );

    // 1. Past 5s (before a 3rd automatic commit retry arrives at ~6.6s), persistent
    //    DECRYPT_FAIL is still within the initial grace window and defers key deletion.
    clock.advance(6_000);
    assert!(pairing_v3.is_within_commit_grace("phone", POST_PAIRING_COMMIT_GRACE_MILLIS));
    *remaining_failures.lock().unwrap() = 10;
    desktop.know(
        &phone,
        peer.port,
        Vec::new(),
        sync_state::CONNECTING,
        Some(LOOPBACK),
    );
    let info = desktop.stored("phone");
    assert_eq!(
        resolver
            .resolve(&info, &Callback::new().manual())
            .await
            .unwrap(),
        sync_state::DISCONNECTED
    );
    assert!(desktop.trusts("phone"));

    // 2. Past the 15s burst-retry grace window, while still inside the 60s receipt TTL and
    //    unconfirmed, DECRYPT_FAIL still defers key deletion instead of wiping the key.
    clock.advance(POST_PAIRING_COMMIT_GRACE_MILLIS);
    assert!(!pairing_v3.is_within_commit_grace("phone", POST_PAIRING_COMMIT_GRACE_MILLIS));
    assert!(pairing_v3.has_unconfirmed_commit("phone"));
    *remaining_failures.lock().unwrap() = 10;
    desktop.know(
        &phone,
        peer.port,
        Vec::new(),
        sync_state::CONNECTING,
        Some(LOOPBACK),
    );
    let info = desktop.stored("phone");
    assert_eq!(
        resolver
            .resolve(&info, &Callback::new().manual())
            .await
            .unwrap(),
        sync_state::DISCONNECTED
    );
    assert!(desktop.trusts("phone"));

    // 3. An authenticated commit retry (`Lookup::Hit`) re-arms the 15s burst-retry grace so a
    //    transient DECRYPT_FAIL retries and connects without wiping the key. Because local
    //    interfaces are empty here, this sends a plain `GET /sync/heartbeat`, which does NOT
    //    prove possession of the new key — so unconfirmed-commit protection stays armed.
    assert_eq!(
        receipt_cache.lookup("s1", "phone", "mac-1"),
        Lookup::Hit(ack)
    );
    assert!(pairing_v3.is_within_commit_grace("phone", POST_PAIRING_COMMIT_GRACE_MILLIS));

    *remaining_failures.lock().unwrap() = 1;
    desktop.know(
        &phone,
        peer.port,
        Vec::new(),
        sync_state::CONNECTING,
        Some(LOOPBACK),
    );
    let info = desktop.stored("phone");
    assert_eq!(
        resolver
            .resolve(&info, &Callback::new().manual())
            .await
            .unwrap(),
        sync_state::CONNECTED
    );
    assert!(desktop.trusts("phone"));
    assert!(
        pairing_v3.has_unconfirmed_commit("phone"),
        "a plain GET heartbeat must not clear unconfirmed Pairing v3 commit protection"
    );

    // A subsequent DECRYPT_FAIL after only a plain GET heartbeat still preserves the key.
    clock.advance(POST_PAIRING_COMMIT_GRACE_MILLIS + 1);
    *remaining_failures.lock().unwrap() = 10;
    desktop.know(
        &phone,
        peer.port,
        Vec::new(),
        sync_state::CONNECTING,
        Some(LOOPBACK),
    );
    let info = desktop.stored("phone");
    assert_eq!(
        resolver
            .resolve(&info, &Callback::new().manual())
            .await
            .unwrap(),
        sync_state::DISCONNECTED
    );
    assert!(desktop.trusts("phone"));

    // 4. Once the peer completes an encrypted `POST /sync/heartbeat/syncInfo`, unconfirmed
    //    commit protection is cleared immediately — a subsequent real DECRYPT_FAIL (e.g. peer
    //    unpaired) deletes the key even while still inside receipt TTL.
    desktop
        .interfaces
        .lock()
        .unwrap()
        .push(NetworkInterfaceInfo {
            name: "lo0".into(),
            network_prefix_length: 8,
            host_address: LOOPBACK.into(),
            is_likely_virtual: false,
            kind: Default::default(),
        });
    *remaining_failures.lock().unwrap() = 0;
    desktop.know(
        &phone,
        peer.port,
        Vec::new(),
        sync_state::CONNECTING,
        Some(LOOPBACK),
    );
    let info = desktop.stored("phone");
    assert_eq!(
        resolver
            .resolve(&info, &Callback::new().manual())
            .await
            .unwrap(),
        sync_state::CONNECTED
    );
    assert!(!pairing_v3.has_unconfirmed_commit("phone"));
    assert!(!pairing_v3.is_within_commit_grace("phone", POST_PAIRING_COMMIT_GRACE_MILLIS));
    clock.advance(2_000);
    *remaining_failures.lock().unwrap() = 1;
    desktop.know(
        &phone,
        peer.port,
        Vec::new(),
        sync_state::CONNECTING,
        Some(LOOPBACK),
    );
    let info = desktop.stored("phone");
    assert_eq!(
        resolver
            .resolve(&info, &Callback::new().manual())
            .await
            .unwrap(),
        sync_state::UNVERIFIED
    );
    assert!(!desktop.trusts("phone"));

    // 5. If an unconfirmed receipt expires past its TTL without ever authenticating,
    //    DECRYPT_FAIL resumes normal stale-key cleanup.
    desktop.trust("phone", &phone);
    let ack2 = PairingCommitAckV3 {
        session_id: b"s2".to_vec(),
        transcript_hash: vec![3; 32],
        receipt_mac: vec![4; 32],
    };
    receipt_cache.record_or_lookup("s2", "phone", "mac-2", &ack2);
    assert!(pairing_v3.has_unconfirmed_commit("phone"));
    clock.advance(60_001);
    assert!(!pairing_v3.has_unconfirmed_commit("phone"));
    *remaining_failures.lock().unwrap() = 1;
    desktop.know(
        &phone,
        peer.port,
        Vec::new(),
        sync_state::CONNECTING,
        Some(LOOPBACK),
    );
    let info = desktop.stored("phone");
    assert_eq!(
        resolver
            .resolve(&info, &Callback::new().manual())
            .await
            .unwrap(),
        sync_state::UNVERIFIED
    );
    assert!(!desktop.trusts("phone"));
}

#[tokio::test]
async fn discovery_off_but_online_reconnects_paired_peer_and_advertises_return_address() {
    use crate::net::network_interface::{DiscoverySelection, NetworkInterfaceService};

    let desktop = Device::new("desktop");
    let phone = Device::new("phone");
    desktop.pair(&phone);
    let listening = phone.serve().await;
    desktop.port.send(15555).unwrap();

    // Discovery switched off leaves `get_current_use_network_interfaces()` empty while the
    // machine still has a live interface returned by `get_all_network_interface_info()`.
    let discovery_off_interfaces = Arc::new(NetworkInterfaceService::with_enumerate(
        DiscoverySelection {
            enable_discovery: false,
            network_interfaces: Vec::new(),
        },
        Box::new(|| {
            vec![NetworkInterfaceInfo {
                name: "en0".into(),
                network_prefix_length: 8,
                host_address: LOOPBACK.into(),
                is_likely_virtual: false,
                kind: Default::default(),
            }]
        }),
    ));
    assert!(
        discovery_off_interfaces
            .get_current_use_network_interfaces()
            .is_empty()
    );

    let resolver = test_support::sync_resolver(
        desktop.id(),
        desktop.dao.clone(),
        desktop.secure_store.clone(),
        discovery_off_interfaces,
        desktop.sync_info_factory.clone(),
    );
    let info = desktop.know(
        &phone,
        listening.port,
        vec![host(LOOPBACK, 0)],
        sync_state::DISCONNECTED,
        None,
    );

    let resolved = resolver
        .resolve(&info, &Callback::new().manual())
        .await
        .unwrap();
    assert_eq!(resolved, sync_state::CONNECTED);
    let advertised = resolver
        .last_advertised(phone.id())
        .expect("discovery-off online peer must still advertise its live return address");
    assert_eq!(advertised.advertised_hosts.len(), 1);
    assert_eq!(advertised.advertised_hosts[0].host_address, LOOPBACK);
}

#[tokio::test]
async fn refuses_to_connect_to_local_endpoint_or_mismatched_unverified_identity() {
    let local = Device::new("local");
    let own_server = local.serve().await;
    let resolver = local.resolver();

    // 1. A peer row pointing at this device's own listening (LOOPBACK, own_server.port) must
    //    never enter UNVERIFIED.
    local.know_as(
        "stale-peer",
        own_server.port,
        vec![host(LOOPBACK, 1)],
        sync_state::DISCONNECTED,
        None,
    );
    let info = local.stored("stale-peer");
    assert_eq!(
        resolver
            .resolve(&info, &Callback::new().manual())
            .await
            .unwrap(),
        sync_state::DISCONNECTED
    );

    // 2. An already-UNVERIFIED peer whose cached address now answers with a different
    //    peer's identity must drop to DISCONNECTED on resolve_unverified.
    let other = Device::new("other-peer");
    let other_server = other.serve().await;
    local.know_as(
        "expected-peer",
        other_server.port,
        vec![host(LOOPBACK, 1)],
        sync_state::UNVERIFIED,
        Some(LOOPBACK),
    );
    let info = local.stored("expected-peer");
    assert_eq!(
        resolver
            .resolve(&info, &Callback::new().manual())
            .await
            .unwrap(),
        sync_state::DISCONNECTED
    );
}

#[tokio::test]
async fn resolve_falls_back_to_live_inbound_ws_when_outbound_unreachable_and_preserves_symmetric_discovery()
 {
    // Scenario 1: Asymmetric firewall — outbound HTTP port is closed, but initiator opened
    // an authenticated inbound WebSocket to responder.
    let responder = Device::new("responder");
    let initiator = Device::new("initiator");
    responder.pair(&initiator);

    let responder_ws = WsClientConnector::new(
        responder.app_info.clone(),
        responder.secure_store.clone(),
        Arc::default(),
    );
    let initiator_ws = WsClientConnector::new(
        initiator.app_info.clone(),
        initiator.secure_store.clone(),
        Arc::default(),
    );
    let responder_server = responder
        .serve_routes(
            responder.sync_manager(),
            crate::net::ws::ws_routing(responder_ws.clone()),
        )
        .await;

    initiator_ws.connect_now(
        responder.id(),
        HostAndPort::new(LOOPBACK, responder_server.port),
    );
    crate::sync::test_support::wait_until(|| responder_ws.sessions().is_connected("initiator"))
        .await;

    let unreachable_port = closed_port().await;
    responder.know(
        &initiator,
        unreachable_port,
        vec![host(LOOPBACK, 1)],
        sync_state::DISCONNECTED,
        None,
    );
    let resolver = responder.resolver_with_websocket(responder_ws.clone());
    let cb = Callback::new();
    let info = responder.stored("initiator");
    assert_eq!(
        resolver.resolve(&info, &cb.manual()).await.unwrap(),
        sync_state::CONNECTED
    );
    assert_eq!(cb.version_relation(), VersionRelation::EqualTo);
    let stored = responder.stored("initiator");
    assert_eq!(stored.connect_state, sync_state::CONNECTED);
    assert_eq!(stored.connect_host_address, None);

    // Scenario 2: Symmetric cross-subnet/VPN peer with an active inbound WS AND a
    // reachable outbound HTTP server must still run outbound discovery and persist
    // connect_host_address.
    let initiator_server = initiator.serve().await;
    responder.know(
        &initiator,
        initiator_server.port,
        vec![host(LOOPBACK, 1)],
        sync_state::DISCONNECTED,
        None,
    );
    let cb_sym = Callback::new();
    let info_sym = responder.stored("initiator");
    assert_eq!(
        resolver.resolve(&info_sym, &cb_sym.manual()).await.unwrap(),
        sync_state::CONNECTED
    );
    assert_eq!(cb_sym.version_relation(), VersionRelation::EqualTo);
    let stored_sym = responder.stored("initiator");
    assert_eq!(stored_sym.connect_state, sync_state::CONNECTED);
    assert_eq!(stored_sym.connect_host_address.as_deref(), Some(LOOPBACK));

    initiator_ws.sessions().stop().await;
    responder_ws.sessions().stop().await;
}

#[tokio::test]
async fn non_preferred_peer_grace_period_dial_replaces_endpoint_and_cancels_on_lifecycle_events() {
    // On the same desktop platform weight, local_id > peer_id makes local the NON-preferred
    // WebSocket initiator (`should_initiate_connection == false`).
    let local = Device::new("z-local");
    let peer = Device::new("a-peer");
    local.pair(&peer);

    let peer_ws_1 = WsClientConnector::new(
        peer.app_info.clone(),
        peer.secure_store.clone(),
        Arc::default(),
    );
    let peer_server_1 = peer
        .serve_routes(
            peer.sync_manager(),
            crate::net::ws::ws_routing(peer_ws_1.clone()),
        )
        .await;

    let local_ws = WsClientConnector::new(
        local.app_info.clone(),
        local.secure_store.clone(),
        Arc::default(),
    );
    assert!(!local_ws.should_initiate_connection(peer.id(), crate::platform_utils::platform()));

    // 1. Grace period expires with no inbound WS -> local dials outbound and connects.
    local.know(
        &peer,
        peer_server_1.port,
        vec![host(LOOPBACK, 1)],
        sync_state::DISCONNECTED,
        None,
    );
    let resolver = local
        .resolver_with_websocket(local_ws.clone())
        .with_ws_fallback_grace(Duration::from_millis(60));
    let info = local.stored(peer.id());
    assert_eq!(
        resolver
            .resolve(&info, &Callback::new().manual())
            .await
            .unwrap(),
        sync_state::CONNECTED
    );
    assert_eq!(
        resolver.pending_ws_fallback_address(peer.id()),
        Some(HostAndPort::new(LOOPBACK, peer_server_1.port))
    );
    crate::sync::test_support::wait_until(|| {
        local_ws.sessions().is_connected(peer.id()) && peer_ws_1.sessions().is_connected(local.id())
    })
    .await;
    assert_eq!(resolver.pending_ws_fallback_address(peer.id()), None);
    local_ws.sessions().close_peer(peer.id());
    crate::sync::test_support::wait_until(|| !local_ws.sessions().is_connected(peer.id())).await;

    // 2. Endpoint update during grace window replaces the old timer and dials the new port.
    let peer_ws_2 = WsClientConnector::new(
        peer.app_info.clone(),
        peer.secure_store.clone(),
        Arc::default(),
    );
    let peer_server_2 = peer
        .serve_routes(
            peer.sync_manager(),
            crate::net::ws::ws_routing(peer_ws_2.clone()),
        )
        .await;
    let resolver = local
        .resolver_with_websocket(local_ws.clone())
        .with_ws_fallback_grace(Duration::from_millis(120));
    local.know(
        &peer,
        peer_server_1.port,
        vec![host(LOOPBACK, 1)],
        sync_state::CONNECTED,
        Some(LOOPBACK),
    );
    let info1 = local.stored(peer.id());
    resolver.attempt_websocket_upgrade(&info1, LOOPBACK);
    assert_eq!(
        resolver.pending_ws_fallback_address(peer.id()),
        Some(HostAndPort::new(LOOPBACK, peer_server_1.port))
    );
    local.know(
        &peer,
        peer_server_2.port,
        vec![host(LOOPBACK, 1)],
        sync_state::CONNECTED,
        Some(LOOPBACK),
    );
    let info2 = local.stored(peer.id());
    resolver.attempt_websocket_upgrade(&info2, LOOPBACK);
    assert_eq!(
        resolver.pending_ws_fallback_address(peer.id()),
        Some(HostAndPort::new(LOOPBACK, peer_server_2.port))
    );
    crate::sync::test_support::wait_until(|| {
        peer_ws_2.sessions().is_connected(local.id()) && local_ws.sessions().is_connected(peer.id())
    })
    .await;
    assert!(!peer_ws_1.sessions().is_connected(local.id()));
    local_ws.sessions().close_peer(peer.id());
    crate::sync::test_support::wait_until(|| !local_ws.sessions().is_connected(peer.id())).await;

    // 3. Cancellation on MarkExit, NotifyExit, transition to non-CONNECTED, pause(), and
    //    RemoveDevice immediately aborts the pending timer so it never dials.
    let resolver = local
        .resolver_with_websocket(local_ws.clone())
        .with_ws_fallback_grace(Duration::from_secs(30));

    // 3a. MarkExit
    local.know(
        &peer,
        peer_server_1.port,
        vec![host(LOOPBACK, 1)],
        sync_state::CONNECTED,
        Some(LOOPBACK),
    );
    resolver.attempt_websocket_upgrade(&local.stored(peer.id()), LOOPBACK);
    assert!(resolver.pending_ws_fallback_address(peer.id()).is_some());
    resolver
        .emit_event(SyncEvent::MarkExit {
            sync_runtime_info: local.stored(peer.id()),
            ws_session_id: None,
        })
        .await;
    assert!(resolver.pending_ws_fallback_address(peer.id()).is_none());

    // 3b. NotifyExit
    local.know(
        &peer,
        peer_server_1.port,
        vec![host(LOOPBACK, 1)],
        sync_state::CONNECTED,
        Some(LOOPBACK),
    );
    resolver.attempt_websocket_upgrade(&local.stored(peer.id()), LOOPBACK);
    assert!(resolver.pending_ws_fallback_address(peer.id()).is_some());
    let (_done_tx, _done_rx) = tokio::sync::oneshot::channel::<()>();
    resolver
        .emit_event(SyncEvent::NotifyExit {
            sync_runtime_info: local.stored(peer.id()),
            completion: _done_tx,
        })
        .await;
    assert!(resolver.pending_ws_fallback_address(peer.id()).is_none());

    // 3c. Transition to non-CONNECTED cancels pending fallback.
    resolver.attempt_websocket_upgrade(&local.stored(peer.id()), LOOPBACK);
    assert!(resolver.pending_ws_fallback_address(peer.id()).is_some());
    resolver
        .update_connect_state(&local.stored(peer.id()), sync_state::DISCONNECTED)
        .unwrap();
    assert!(resolver.pending_ws_fallback_address(peer.id()).is_none());

    // 3d. WsSessionManager::pause() cancels all pending fallbacks immediately.
    local.know(
        &peer,
        peer_server_1.port,
        vec![host(LOOPBACK, 1)],
        sync_state::CONNECTED,
        Some(LOOPBACK),
    );
    resolver.attempt_websocket_upgrade(&local.stored(peer.id()), LOOPBACK);
    assert!(resolver.pending_ws_fallback_address(peer.id()).is_some());
    local_ws.sessions().pause().await;
    assert!(resolver.pending_ws_fallback_address(peer.id()).is_none());
    local_ws.sessions().resume();

    // 3e. Inbound session opening cancels pending fallback immediately.
    let local_ws_server = local
        .serve_routes(
            local.sync_manager(),
            crate::net::ws::ws_routing(local_ws.clone()),
        )
        .await;
    resolver.attempt_websocket_upgrade(&local.stored(peer.id()), LOOPBACK);
    assert!(resolver.pending_ws_fallback_address(peer.id()).is_some());
    peer_ws_1.connect_now(local.id(), HostAndPort::new(LOOPBACK, local_ws_server.port));
    crate::sync::test_support::wait_until(|| local_ws.sessions().is_connected(peer.id())).await;
    assert!(resolver.pending_ws_fallback_address(peer.id()).is_none());
    peer_ws_1.sessions().close_peer(local.id());
    crate::sync::test_support::wait_until(|| !local_ws.sessions().is_connected(peer.id())).await;

    // 3f. RemoveDevice cancels pending fallback.
    resolver.attempt_websocket_upgrade(&local.stored(peer.id()), LOOPBACK);
    assert!(resolver.pending_ws_fallback_address(peer.id()).is_some());
    resolver
        .emit_event(SyncEvent::RemoveDevice {
            sync_runtime_info: local.stored(peer.id()),
        })
        .await;
    assert!(resolver.pending_ws_fallback_address(peer.id()).is_none());

    // 3g. WsSessionManager::stop() cancels all pending fallbacks immediately.
    local.know(
        &peer,
        peer_server_1.port,
        vec![host(LOOPBACK, 1)],
        sync_state::CONNECTED,
        Some(LOOPBACK),
    );
    resolver.attempt_websocket_upgrade(&local.stored(peer.id()), LOOPBACK);
    assert!(resolver.pending_ws_fallback_address(peer.id()).is_some());
    local_ws.sessions().stop().await;
    assert!(resolver.pending_ws_fallback_address(peer.id()).is_none());

    peer_ws_1.sessions().stop().await;
    peer_ws_2.sessions().stop().await;
}

#[tokio::test]
async fn stale_mark_exit_from_replaced_session_does_not_block_new_session_recovery() {
    let responder = Device::new("responder");
    let initiator = Device::new("initiator");
    responder.pair(&initiator);

    let responder_ws = WsClientConnector::new(
        responder.app_info.clone(),
        responder.secure_store.clone(),
        Arc::default(),
    );
    let responder_server = responder
        .serve_routes(
            responder.sync_manager(),
            crate::net::ws::ws_routing(responder_ws.clone()),
        )
        .await;

    let init_ws_old = WsClientConnector::new(
        initiator.app_info.clone(),
        initiator.secure_store.clone(),
        Arc::default(),
    );
    init_ws_old.connect_now(
        responder.id(),
        HostAndPort::new(LOOPBACK, responder_server.port),
    );
    crate::sync::test_support::wait_until(|| responder_ws.sessions().is_connected(initiator.id()))
        .await;
    let old_session_id = responder_ws
        .sessions()
        .current_session_id(initiator.id())
        .unwrap();

    // Peer reconnects with a fresh session before the queued MarkExit from `old_session_id`
    // reaches the resolver.
    let init_ws_new = WsClientConnector::new(
        initiator.app_info.clone(),
        initiator.secure_store.clone(),
        Arc::default(),
    );
    init_ws_new.connect_now(
        responder.id(),
        HostAndPort::new(LOOPBACK, responder_server.port),
    );
    crate::sync::test_support::wait_until(|| {
        responder_ws
            .sessions()
            .current_session_id(initiator.id())
            .is_some_and(|id| id != old_session_id)
    })
    .await;

    let dead_port = closed_port().await;
    responder.know(
        &initiator,
        dead_port,
        vec![host(LOOPBACK, 1)],
        sync_state::CONNECTED,
        Some(LOOPBACK),
    );
    let resolver = responder.resolver_with_websocket(responder_ws.clone());

    // Stale MarkExit referencing old_session_id must be ignored and must not disconnect or
    // mark the new session as exited.
    resolver
        .emit_event(SyncEvent::MarkExit {
            sync_runtime_info: responder.stored(initiator.id()),
            ws_session_id: Some(old_session_id),
        })
        .await;
    assert_eq!(
        responder.stored(initiator.id()).connect_state,
        sync_state::CONNECTED
    );

    // Even if the peer record is DISCONNECTED with an unreachable HTTP port, the new
    // session remains eligible for inbound WS reverse-channel recovery.
    responder.know(
        &initiator,
        dead_port,
        vec![host(LOOPBACK, 1)],
        sync_state::DISCONNECTED,
        Some(LOOPBACK),
    );
    let cb = Callback::new();
    assert_eq!(
        resolver
            .resolve(&responder.stored(initiator.id()), &cb.manual())
            .await
            .unwrap(),
        sync_state::CONNECTED
    );
    assert_eq!(cb.version_relation(), VersionRelation::EqualTo);

    init_ws_old.sessions().stop().await;
    init_ws_new.sessions().stop().await;
    responder_ws.sessions().stop().await;
}

#[tokio::test]
async fn grace_period_dial_skips_stale_address_when_db_endpoint_changed() {
    let local = Device::new("z-local");
    let peer = Device::new("a-peer");
    local.pair(&peer);

    let peer_ws_old = WsClientConnector::new(
        peer.app_info.clone(),
        peer.secure_store.clone(),
        Arc::default(),
    );
    let peer_server_old = peer
        .serve_routes(
            peer.sync_manager(),
            crate::net::ws::ws_routing(peer_ws_old.clone()),
        )
        .await;
    let new_port = closed_port().await;

    let local_ws = WsClientConnector::new(
        local.app_info.clone(),
        local.secure_store.clone(),
        Arc::default(),
    );
    let resolver = local
        .resolver_with_websocket(local_ws.clone())
        .with_ws_fallback_grace(Duration::from_millis(80));

    local.know(
        &peer,
        peer_server_old.port,
        vec![host(LOOPBACK, 1)],
        sync_state::CONNECTED,
        Some(LOOPBACK),
    );
    resolver.attempt_websocket_upgrade(&local.stored(peer.id()), LOOPBACK);
    assert_eq!(
        resolver.pending_ws_fallback_address(peer.id()),
        Some(HostAndPort::new(LOOPBACK, peer_server_old.port))
    );

    // Simulate DB endpoint updating to a new port before the resolver re-verifies and
    // installs a replacement fallback timer.
    local.know(
        &peer,
        new_port,
        vec![host(LOOPBACK, 1)],
        sync_state::CONNECTED,
        Some(LOOPBACK),
    );

    // Wait past the grace window: the stale timer must observe the DB endpoint mismatch and
    // skip dialing peer_server_old.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!peer_ws_old.sessions().is_connected(local.id()));
    assert!(!local_ws.sessions().is_connected(peer.id()));
    assert_eq!(resolver.pending_ws_fallback_address(peer.id()), None);

    peer_ws_old.sessions().stop().await;
    local_ws.sessions().stop().await;
}

#[tokio::test]
async fn verify_connection_skips_interface_enumeration_for_healthy_tls_and_plain_v3_sessions() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::net::network_interface::{DiscoverySelection, NetworkInterfaceService};
    use crate::net::sync_api::MAX_TRANSPORT_VERSION;

    let local = Device::new("local");
    let peer = Device::new("peer");
    local.pair(&peer);

    // Match local and peer ports so `is_self_endpoint` would enumerate local interfaces if called.
    let shared_port: u16 = 13129;
    local.port.send(shared_port).unwrap();

    let enumerate_calls = Arc::new(AtomicUsize::new(0));
    let counting_interfaces = Arc::new(NetworkInterfaceService::with_enumerate(
        DiscoverySelection {
            enable_discovery: true,
            network_interfaces: Vec::new(),
        },
        Box::new({
            let enumerate_calls = enumerate_calls.clone();
            move || {
                enumerate_calls.fetch_add(1, Ordering::Relaxed);
                vec![NetworkInterfaceInfo {
                    name: "en0".into(),
                    network_prefix_length: 8,
                    host_address: LOOPBACK.into(),
                    is_likely_virtual: false,
                    kind: Default::default(),
                }]
            }
        }),
    ));

    let resolver = test_support::sync_resolver(
        local.id(),
        local.dao.clone(),
        local.secure_store.clone(),
        counting_interfaces,
        local.sync_info_factory.clone(),
    );
    let info = local.know(
        &peer,
        shared_port,
        vec![host(LOOPBACK, 1)],
        sync_state::CONNECTED,
        Some(LOOPBACK),
    );

    // 1. Healthy TLS WebSocket with no pending advertisement skips interface enumeration.
    let tls_session = resolver
        .ws_sessions()
        .register_test_session(peer.id(), true);
    let resolved = resolver
        .resolve(&info, &Callback::new().manual())
        .await
        .unwrap();
    assert_eq!(resolved, sync_state::CONNECTED);
    assert_eq!(enumerate_calls.load(Ordering::Relaxed), 0);
    assert!(resolver.ws_sessions().is_connected(peer.id()));
    drop(tls_session);

    // 2. Plaintext v3 WebSocket (not ratcheted, not v4-capable) also skips interface enumeration.
    let plain_v3_session = resolver
        .ws_sessions()
        .register_test_session(peer.id(), false);
    let resolved = resolver
        .resolve(&info, &Callback::new().manual())
        .await
        .unwrap();
    assert_eq!(resolved, sync_state::CONNECTED);
    assert_eq!(enumerate_calls.load(Ordering::Relaxed), 0);
    assert!(resolver.ws_sessions().is_connected(peer.id()));
    drop(plain_v3_session);

    // 3. Once the peer ratchets to v4, a plaintext WebSocket triggers the self-endpoint check
    //    and closes the plaintext session.
    local
        .secure_store
        .save_peer_tls_pin(peer.id(), &[0xAB; 32], MAX_TRANSPORT_VERSION)
        .unwrap();
    let ratcheted_plain_session = resolver
        .ws_sessions()
        .register_test_session(peer.id(), false);
    let resolved = resolver
        .resolve(&info, &Callback::new().manual())
        .await
        .unwrap();
    assert_eq!(resolved, sync_state::CONNECTED);
    assert_eq!(enumerate_calls.load(Ordering::Relaxed), 1);
    assert!(!resolver.ws_sessions().is_connected(peer.id()));
    drop(ratcheted_plain_session);
}

#[tokio::test]
async fn lifecycle_cleanup_entrypoints_converge_all_resolver_caches() {
    use crosspaste_crypto::SpkiSha256;

    let local = Device::new("z-local");
    let peer = Device::new("a-peer");
    local.pair(&peer);

    let local_ws = WsClientConnector::new(
        local.app_info.clone(),
        local.secure_store.clone(),
        Arc::default(),
    );
    let resolver = local
        .resolver_with_websocket(local_ws.clone())
        .with_ws_fallback_grace(Duration::from_secs(30));

    let endpoint = HostAndPort::new("10.0.0.8", 13129);
    let candidate = CandidateEndpoint::from_discovery(host("10.0.0.8", 0), 13129);
    let spki: SpkiSha256 = [0x5A; 32];

    // 1. Network change clears stale network/discovery caches while preserving v4 capability
    //    and any active provisional UNVERIFIED re-pairing target.
    local.know(
        &peer,
        endpoint.port,
        vec![host(&endpoint.host, 1)],
        sync_state::CONNECTED,
        Some(&endpoint.host),
    );
    resolver.note_peer_v4_capable(peer.id());
    resolver.record_observed_outbound_ip(peer.id(), &endpoint, Some("100.64.0.8"));
    resolver.record_unverified_pin_mismatch(
        peer.id(),
        endpoint.clone(),
        spki,
        Some(candidate.clone()),
    );
    assert!(resolver.take_discovery_attempt(peer.id(), &endpoint));
    assert!(!resolver.take_discovery_attempt(peer.id(), &endpoint));
    assert!(resolver.record_discovered_pin_mismatches(peer.id(), vec![candidate.clone()]));
    resolver.attempt_websocket_upgrade(&local.stored(peer.id()), &endpoint.host);
    assert!(resolver.pending_ws_fallback_address(peer.id()).is_some());

    assert_eq!(
        resolver.clear_for_network_change(),
        vec![peer.id().to_owned()]
    );
    assert_eq!(
        resolver.observed_outbound_ip(peer.id(), &endpoint.host, endpoint.port),
        None
    );
    assert_eq!(resolver.unverified_observed_spki(peer.id()), None);
    assert_eq!(resolver.pending_ws_fallback_address(peer.id()), None);
    assert!(resolver.discovered_pin_mismatches(peer.id()).is_empty());
    assert!(resolver.take_discovery_attempt(peer.id(), &endpoint));
    assert!(resolver.needs_v4_bootstrap(peer.id()));
    assert_eq!(
        resolver.provisional_unverified_endpoint(peer.id()),
        Some(endpoint.clone())
    );

    // 2. System wake applies the same stale-cache reset.
    resolver.record_observed_outbound_ip(peer.id(), &endpoint, Some("100.64.0.9"));
    resolver.set_unverified_observed_spki(peer.id(), endpoint.clone(), spki);
    assert!(resolver.record_discovered_pin_mismatches(peer.id(), vec![candidate.clone()]));
    resolver.attempt_websocket_upgrade(&local.stored(peer.id()), &endpoint.host);
    assert!(resolver.pending_ws_fallback_address(peer.id()).is_some());

    resolver.clear_for_system_wake();
    assert_eq!(
        resolver.observed_outbound_ip(peer.id(), &endpoint.host, endpoint.port),
        None
    );
    assert_eq!(resolver.unverified_observed_spki(peer.id()), None);
    assert_eq!(resolver.pending_ws_fallback_address(peer.id()), None);
    assert!(resolver.discovered_pin_mismatches(peer.id()).is_empty());
    assert!(resolver.take_discovery_attempt(peer.id(), &endpoint));
    assert!(resolver.needs_v4_bootstrap(peer.id()));
    assert_eq!(
        resolver.provisional_unverified_endpoint(peer.id()),
        Some(endpoint.clone())
    );

    // 3. RemoveDevice purges every per-peer table including v4 capability, provisional target,
    //    and discovery attempt throttle.
    resolver.record_observed_outbound_ip(peer.id(), &endpoint, Some("100.64.0.10"));
    resolver.set_unverified_observed_spki(peer.id(), endpoint.clone(), spki);
    assert!(resolver.record_discovered_pin_mismatches(peer.id(), vec![candidate]));
    resolver.attempt_websocket_upgrade(&local.stored(peer.id()), &endpoint.host);
    resolver
        .emit_event(SyncEvent::RemoveDevice {
            sync_runtime_info: local.stored(peer.id()),
        })
        .await;
    assert_eq!(
        resolver.observed_outbound_ip(peer.id(), &endpoint.host, endpoint.port),
        None
    );
    assert_eq!(resolver.provisional_unverified_endpoint(peer.id()), None);
    assert_eq!(resolver.unverified_observed_spki(peer.id()), None);
    assert_eq!(resolver.pending_ws_fallback_address(peer.id()), None);
    assert!(resolver.discovered_pin_mismatches(peer.id()).is_empty());
    assert!(!resolver.is_peer_v4_capable(peer.id()));
    assert!(resolver.take_discovery_attempt(peer.id(), &endpoint));

    local_ws.sessions().stop().await;
}
