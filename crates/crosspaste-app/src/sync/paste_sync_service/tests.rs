use std::sync::atomic::Ordering;
use std::time::Duration;

use crosspaste_core::paste::{PasteItem, PasteType, create, paste_state};
use crosspaste_platform::pasteboard::{PasteboardContents, Representation};
use crosspaste_storage::path::UserDataPathProvider;
use crosspaste_storage::sync::sync_state;

use super::policy::is_non_retriable;
use super::relay::resolve_relay_host_info;
use super::*;
use crate::config::AppConfig;
use crate::net::sync_api::VersionRelation;
use crate::paste::pasteboard_service::recording_pasteboard_service;
use crate::sync::target_planner::SyncTargetPlanner;
use crate::sync::test_support::Device;
use crosspaste_core::dto::sync::HostInfo;
use crosspaste_storage::sync::SyncRuntimeInfo;

fn text_paste(peer: &str, id: i64, text: &str) -> PasteData {
    let item = PasteItem::Text(create::text(
        vec!["Unicode String".into()],
        text.into(),
        None,
    ));
    PasteData {
        id,
        app_instance_id: peer.into(),
        paste_type: PasteType::TEXT.code,
        size: item.size(),
        hash: item.hash().into(),
        paste_appear_item: Some(item),
        paste_state: paste_state::LOADED,
        remote: true,
        ..PasteData::default()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn receive_live_enqueues_valid_text_to_pasteboard_and_skips_duplicates_and_invalid() {
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
    let desktop = Device::new("desktop");
    desktop.know_as("phone", 13129, Vec::new(), sync_state::CONNECTED, None);
    let dao = Arc::new(SqlPasteDao::new(
        desktop.app_info.clone(),
        desktop.database.clone(),
        storage.clone(),
    ));

    let (pasteboard, writes) = recording_pasteboard_service(storage);
    pasteboard.start();

    let client = Arc::new(PasteClient::new(
        desktop.id().into(),
        desktop.secure_store.clone(),
    ));
    let (service, _relay) = PasteSyncService::new(
        desktop.id().into(),
        dao,
        desktop.dao.clone(),
        client,
        Arc::new(WsSessionManager::default()),
        &AppConfig::default(),
    );
    let service = service.with_pasteboard(pasteboard.clone());

    // Valid live paste writes to the clipboard with local_only = true.
    let valid = text_paste("phone", 10, "synced text");
    service
        .receive_live(valid.clone(), std::iter::empty())
        .await
        .unwrap();
    for _ in 0..30 {
        if !writes.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        *writes.lock().unwrap(),
        vec![(
            PasteboardContents {
                representations: vec![Representation::Text("synced text".into())],
            },
            true,
        )]
    );

    // Exact duplicate receipt does not trigger another clipboard write.
    service
        .receive_live(valid, std::iter::empty())
        .await
        .unwrap();
    // Invalid (empty) content is discarded and does not write to the clipboard.
    let invalid = PasteData {
        id: 11,
        app_instance_id: "phone".into(),
        paste_type: PasteType::TEXT.code,
        paste_appear_item: None,
        remote: true,
        ..PasteData::default()
    };
    service
        .receive_live(invalid, std::iter::empty())
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    pasteboard.stop();
    assert_eq!(writes.lock().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn local_release_auto_syncs_to_eligible_peers_and_honors_targets_and_retries() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::Router;
    use axum::body::to_bytes;
    use axum::extract::Request;
    use axum::routing::post;

    use crate::net::response::{fail_response, success_response};
    use crate::paste::paste_release_service::PasteReleaseService;
    use crate::paste::plugin::process_plugin::process_plugins;
    use crate::sync::test_support::{LOOPBACK, serve, wait_until};

    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
    let desktop = Device::new("desktop");
    let dev_a = Device::new("peer-a");
    let dev_b = Device::new("peer-b");
    desktop.pair(&dev_a);
    desktop.pair(&dev_b);

    // Peer A: fails once with a retriable error, then succeeds and records headers + body.
    let a_attempts = Arc::new(AtomicUsize::new(0));
    let a_received: Arc<Mutex<Vec<(PasteData, String)>>> = Arc::default();
    let peer_a = {
        let attempts = a_attempts.clone();
        let received = a_received.clone();
        dev_a
            .serve_routes(
                dev_a.sync_manager(),
                Router::new().route(
                    "/sync/paste",
                    post(move |request: Request| {
                        let attempts = attempts.clone();
                        let received = received.clone();
                        async move {
                            let attempt = attempts.fetch_add(1, Ordering::Relaxed);
                            if attempt == 0 {
                                return fail_response(Code::SYNC_PASTE_ERROR);
                            }
                            let seen = request
                                .headers()
                                .get(RELAY_SEEN_HEADER)
                                .and_then(|v| v.to_str().ok())
                                .unwrap_or("")
                                .to_owned();
                            let body = to_bytes(request.into_body(), 64 * 1024).await.unwrap();
                            let paste: PasteData = serde_json::from_slice(&body).unwrap();
                            received.lock().unwrap().push((paste, seen));
                            success_response()
                        }
                    }),
                ),
            )
            .await
    };

    // Peer B: rejects with a non-retriable code; must be called only once.
    let b_attempts = Arc::new(AtomicUsize::new(0));
    let peer_b = {
        let attempts = b_attempts.clone();
        dev_b
            .serve_routes(
                dev_b.sync_manager(),
                Router::new().route(
                    "/sync/paste",
                    post(move || {
                        let attempts = attempts.clone();
                        async move {
                            attempts.fetch_add(1, Ordering::Relaxed);
                            fail_response(Code::SYNC_NOT_ALLOW_RECEIVE_BY_APP)
                        }
                    }),
                ),
            )
            .await
    };

    // Peer C: disconnected; must never be called.
    let c_attempts = Arc::new(AtomicUsize::new(0));
    let peer_c = {
        let attempts = c_attempts.clone();
        serve(Router::new().route(
            "/sync/paste",
            post(move || {
                let attempts = attempts.clone();
                async move {
                    attempts.fetch_add(1, Ordering::Relaxed);
                    success_response()
                }
            }),
        ))
        .await
    };

    desktop.know(
        &dev_a,
        peer_a.port,
        Vec::new(),
        sync_state::CONNECTED,
        Some(LOOPBACK),
    );
    desktop.know(
        &dev_b,
        peer_b.port,
        Vec::new(),
        sync_state::CONNECTED,
        Some(LOOPBACK),
    );
    desktop.know_as(
        "peer-c",
        peer_c.port,
        Vec::new(),
        sync_state::DISCONNECTED,
        Some(LOOPBACK),
    );

    let manager = desktop.sync_manager();
    manager.start();
    wait_until(|| {
        manager.get_sync_handler("peer-a").is_some()
            && manager.get_sync_handler("peer-b").is_some()
            && manager.get_sync_handler("peer-c").is_some()
    })
    .await;

    let dao = Arc::new(SqlPasteDao::new(
        desktop.app_info.clone(),
        desktop.database.clone(),
        storage.clone(),
    ));
    let client = Arc::new(PasteClient::new(
        desktop.id().into(),
        desktop.secure_store.clone(),
    ));
    let (service, queue) = PasteSyncService::new(
        desktop.id().into(),
        dao.clone(),
        desktop.dao.clone(),
        client,
        Arc::new(WsSessionManager::default()),
        &AppConfig::default(),
    );
    let service = Arc::new(
        service
            .with_retry_base_delay(Duration::from_millis(10))
            .with_sync_manager(manager.clone()),
    );
    let worker = tokio::spawn(service.clone().run_sync_jobs(queue));

    let release = PasteReleaseService::new(
        dao.clone(),
        storage.clone(),
        process_plugins(1 << 20, storage),
    )
    .with_paste_sync(service.sync_queue().clone());

    let loading = PasteData {
        app_instance_id: desktop.id().into(),
        paste_type: PasteType::INVALID.code,
        paste_state: paste_state::LOADING,
        ..PasteData::default()
    };
    let id = dao.create_paste_data(&loading, None).unwrap();
    let item = PasteItem::Text(create::text(
        vec!["Unicode String".into()],
        "auto synced".into(),
        None,
    ));
    release
        .release_local_paste_data(id, vec![item], TargetSelection::AllEligible)
        .unwrap();

    wait_until(|| !a_received.lock().unwrap().is_empty()).await;
    assert_eq!(a_attempts.load(Ordering::Relaxed), 2);
    assert_eq!(b_attempts.load(Ordering::Relaxed), 1);
    assert_eq!(c_attempts.load(Ordering::Relaxed), 0);
    {
        let received = a_received.lock().unwrap();
        assert_eq!(received.len(), 1);
        assert_eq!(received[0].0.id, id);
        assert_eq!(received[0].1, "desktop,peer-a,peer-b");
    }

    // `TargetSelection::None` (e.g. `LocalOnly` external sync) skips outbound sync.
    let id_skipped = dao.create_paste_data(&loading, None).unwrap();
    let item_skipped = PasteItem::Text(create::text(
        vec!["Unicode String".into()],
        "universal only".into(),
        None,
    ));
    release
        .release_local_paste_data(id_skipped, vec![item_skipped], TargetSelection::None)
        .unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(a_received.lock().unwrap().len(), 1);

    worker.abort();
    let _ = worker.await;
    manager.stop();
}

#[tokio::test(flavor = "multi_thread")]
async fn receive_live_schedules_source_icon_pull_for_non_file_pastes() {
    use axum::Router;
    use axum::http::header;
    use axum::routing::get;
    use crosspaste_storage::paste::SourceIcon;

    use crate::net::client_api::pull::PullClientApi;
    use crate::sync::test_support::{LOOPBACK, wait_until};

    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
    let desktop = Device::new("desktop");
    let phone = Device::new("phone");
    desktop.pair(&phone);

    let phone_manager = phone.sync_manager();
    let peer_server = phone
        .serve_routes(
            phone_manager.clone(),
            Router::new().route(
                "/pull/icon/Notes",
                get(|| async {
                    (
                        [(header::CONTENT_TYPE, "application/octet-stream")],
                        "notes-icon-bytes",
                    )
                }),
            ),
        )
        .await;
    desktop.know(
        &phone,
        peer_server.port,
        Vec::new(),
        sync_state::CONNECTED,
        Some(LOOPBACK),
    );
    let manager = desktop.sync_manager();
    manager.start();
    wait_until(|| manager.get_sync_handler("phone").is_some()).await;

    let dao = Arc::new(SqlPasteDao::new(
        desktop.app_info.clone(),
        desktop.database.clone(),
        storage.clone(),
    ));
    let client = Arc::new(PasteClient::new(
        desktop.id().into(),
        desktop.secure_store.clone(),
    ));
    let icon_pull = Arc::new(SourceIconPull::new(
        Arc::new(PullClientApi::new(client.clone(), false)),
        dao.clone(),
    ));
    let (service, _queue) = PasteSyncService::new(
        desktop.id().into(),
        dao,
        desktop.dao.clone(),
        client,
        Arc::new(WsSessionManager::default()),
        &AppConfig::default(),
    );
    let service = service
        .with_sync_manager(manager.clone())
        .with_icon_pull(icon_pull.clone());

    let mut paste = text_paste("phone", 42, "hello from Notes");
    paste.source = Some("Notes".into());
    service
        .receive_live(paste, std::iter::empty())
        .await
        .unwrap();

    let icon = SourceIcon::new(&storage, "phone", "Notes").unwrap();
    wait_until(|| icon.is_cached().unwrap_or(false)).await;
    assert_eq!(icon.read().unwrap(), b"notes-icon-bytes");

    icon_pull.stop().await;
    manager.stop();
    phone_manager.stop();
}

#[tokio::test(flavor = "multi_thread")]
async fn local_release_honors_sync_policy_delivers_file_metadata_and_skips_extension_files() {
    use axum::Router;
    use axum::body::to_bytes;
    use axum::extract::Request;
    use axum::routing::post;
    use crosspaste_core::dto::sync::{EndpointInfo, SyncInfo};
    use crosspaste_core::paste::FileInfoTree;
    use crosspaste_core::platform::Platform;
    use indexmap::IndexMap;

    use crate::net::response::success_response;
    use crate::paste::paste_release_service::PasteReleaseService;
    use crate::paste::plugin::process_plugin::process_plugins;
    use crate::sync::test_support::{LOOPBACK, wait_until};

    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
    let desktop = Device::new("desktop");
    let peer = Device::new("peer");
    desktop.pair(&peer);

    let received: Arc<Mutex<Vec<PasteData>>> = Arc::default();
    let peer_manager = peer.sync_manager();
    let peer_server = {
        let received = received.clone();
        peer.serve_routes(
            peer_manager.clone(),
            Router::new().route(
                "/sync/paste",
                post(move |request: Request| {
                    let received = received.clone();
                    async move {
                        let body = to_bytes(request.into_body(), 64 * 1024).await.unwrap();
                        let paste: PasteData = serde_json::from_slice(&body).unwrap();
                        received.lock().unwrap().push(paste);
                        success_response()
                    }
                }),
            ),
        )
        .await
    };
    desktop.know(
        &peer,
        peer_server.port,
        Vec::new(),
        sync_state::CONNECTED,
        Some(LOOPBACK),
    );

    // Pure target-eligibility checks with an explicitly CONNECTED extension peer so the
    // `platform.is_extension() && is_file` rule is exercised directly rather than masked by
    // connection state.
    let mut ext_platform = crate::platform_utils::platform().clone();
    ext_platform.name = Platform::CHROME_EXTENSION.into();
    let mut ext_runtime = SyncRuntimeInfo::from_sync_info(&SyncInfo {
        app_info: crate::app_info_factory::create_app_info("ext".into()),
        endpoint_info: EndpointInfo {
            device_id: "ext-device".into(),
            device_name: "Chrome".into(),
            platform: ext_platform,
            host_info_list: Vec::new(),
            port: 0,
        },
    });
    ext_runtime.connect_state = sync_state::CONNECTED;
    ext_runtime.allow_send = true;
    assert!(SyncTargetPlanner::is_lan_peer_eligible(
        desktop.id(),
        &ext_runtime,
        VersionRelation::EqualTo,
        false,
    ));
    assert!(!SyncTargetPlanner::is_lan_peer_eligible(
        desktop.id(),
        &ext_runtime,
        VersionRelation::EqualTo,
        true,
    ));

    let manager = desktop.sync_manager();
    manager.start();
    wait_until(|| manager.get_sync_handler("peer").is_some()).await;

    let dao = Arc::new(SqlPasteDao::new(
        desktop.app_info.clone(),
        desktop.database.clone(),
        storage.clone(),
    ));
    let client = Arc::new(PasteClient::new(
        desktop.id().into(),
        desktop.secure_store.clone(),
    ));
    let mut config = AppConfig::default();
    config.sync.content_types.text = false;
    let (service, queue) = PasteSyncService::new(
        desktop.id().into(),
        dao.clone(),
        desktop.dao.clone(),
        client,
        Arc::new(WsSessionManager::default()),
        &config,
    );
    let service = Arc::new(
        service
            .with_retry_base_delay(Duration::from_millis(10))
            .with_sync_manager(manager.clone()),
    );
    let worker = tokio::spawn(service.clone().run_sync_jobs(queue));

    let release = PasteReleaseService::new(
        dao.clone(),
        storage.clone(),
        process_plugins(1 << 20, storage.clone()),
    )
    .with_paste_sync(service.sync_queue().clone());

    let loading = PasteData {
        app_instance_id: desktop.id().into(),
        paste_type: PasteType::INVALID.code,
        paste_state: paste_state::LOADING,
        ..PasteData::default()
    };

    // 1. Text sync is disabled in config -> release must not deliver to peer.
    let text_id = dao.create_paste_data(&loading, None).unwrap();
    let text_item = PasteItem::Text(create::text(
        vec!["Unicode String".into()],
        "policy blocked".into(),
        None,
    ));
    release
        .release_local_paste_data(text_id, vec![text_item], TargetSelection::AllEligible)
        .unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(received.lock().unwrap().is_empty());

    // 2. File paste release delivers file metadata to the regular connected peer.
    let file_dir = dir.path().join("files");
    std::fs::create_dir_all(&file_dir).unwrap();
    std::fs::write(file_dir.join("note.txt"), b"hello").unwrap();
    let file_id = dao.create_paste_data(&loading, None).unwrap();
    let file_item = PasteItem::Files(create::files(
        vec!["application/x-java-file-list".into()],
        Some(file_dir.to_string_lossy().into_owned()),
        vec!["note.txt".into()],
        IndexMap::from([(
            "note.txt".into(),
            FileInfoTree::File {
                size: 5,
                hash: "file-hash".into(),
            },
        )]),
        None,
    ));
    release
        .release_local_paste_data(file_id, vec![file_item], TargetSelection::AllEligible)
        .unwrap();
    wait_until(|| !received.lock().unwrap().is_empty()).await;
    {
        let got = received.lock().unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].id, file_id);
        assert_eq!(got[0].paste_type(), PasteType::FILE);
    }

    // 3. Explicit manual sync overrides disabled auto-sync content type, while still honoring
    //    per-device `allow_send`.
    service.send_local(text_id, "peer").await.unwrap();
    {
        let got = received.lock().unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!(got[1].id, text_id);
        assert_eq!(got[1].paste_type(), PasteType::TEXT);
    }
    let mut peer_info = desktop.stored("peer");
    peer_info.allow_send = false;
    desktop.dao.update_allow_send(&peer_info).unwrap();
    let err = service.send_local(text_id, "peer").await.unwrap_err();
    assert_eq!(
        err.error_code(),
        Some(Code::SYNC_NOT_ALLOW_SEND_BY_USER.code())
    );

    worker.abort();
    let _ = worker.await;
    manager.stop();
    peer_manager.stop();
}

#[tokio::test(flavor = "multi_thread")]
async fn http_to_ws_fallback_caches_endpoint_invalidates_and_skips_policy_refusals() {
    use std::sync::atomic::AtomicUsize;

    use axum::Router;
    use axum::body::to_bytes;
    use axum::extract::Request;
    use axum::routing::post;
    use crosspaste_core::net::ws::{WsEnvelopeHeader, message_type};

    use crate::net::response::{fail_response, success_response};
    use crate::net::ws::{WsClientConnector, ws_routing};
    use crate::sync::test_support::{LOOPBACK, closed_port, serve, wait_until};

    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
    let responder = Device::new("responder");
    let initiator = Device::new("initiator");
    responder.pair(&initiator);

    let responder_dao = Arc::new(SqlPasteDao::new(
        responder.app_info.clone(),
        responder.database.clone(),
        storage.clone(),
    ));
    let responder_ws = WsClientConnector::new(
        responder.app_info.clone(),
        responder.secure_store.clone(),
        Arc::default(),
    );
    let responder_client = Arc::new(PasteClient::new(
        responder.id().into(),
        responder.secure_store.clone(),
    ));
    let mut cfg = AppConfig::default();
    cfg.sync.enable_encrypt_sync = false;
    let (responder_sync, _queue) = PasteSyncService::new(
        responder.id().into(),
        responder_dao.clone(),
        responder.dao.clone(),
        responder_client,
        responder_ws.sessions().clone(),
        &cfg,
    );
    let responder_sync =
        Arc::new(responder_sync.with_http_send_timeout(Duration::from_millis(250)));

    // Start initiator's real PasteSyncService + WS client connected inbound to responder.
    let init_dir = tempfile::tempdir().unwrap();
    let init_storage = Arc::new(UserDataPathProvider::new(init_dir.path().to_path_buf()));
    let initiator_dao = Arc::new(SqlPasteDao::new(
        initiator.app_info.clone(),
        initiator.database.clone(),
        init_storage,
    ));
    let initiator_ws_sessions = Arc::new(WsSessionManager::default());
    let (initiator_sync, _init_queue) = PasteSyncService::new(
        initiator.id().into(),
        initiator_dao.clone(),
        initiator.dao.clone(),
        Arc::new(PasteClient::new(
            initiator.id().into(),
            initiator.secure_store.clone(),
        )),
        initiator_ws_sessions.clone(),
        &cfg,
    );
    let initiator_ws = WsClientConnector::new(
        initiator.app_info.clone(),
        initiator.secure_store.clone(),
        initiator_ws_sessions.clone(),
    )
    .with_paste_sync(Arc::new(initiator_sync));
    initiator.know(&responder, 0, Vec::new(), sync_state::CONNECTED, None);

    let responder_ws_server = serve(ws_routing(responder_ws.clone())).await;
    initiator_ws.connect_now(
        responder.id(),
        HostAndPort::new(LOOPBACK, responder_ws_server.port),
    );
    wait_until(|| {
        responder_ws.sessions().is_connected(initiator.id())
            && initiator_ws.sessions().is_connected(responder.id())
    })
    .await;

    let create_local = |text: &str| {
        let item = PasteItem::Text(create::text(
            vec!["Unicode String".into()],
            text.into(),
            None,
        ));
        let paste = PasteData {
            app_instance_id: responder.id().into(),
            paste_type: PasteType::TEXT.code,
            size: item.size(),
            hash: item.hash().into(),
            paste_appear_item: Some(item),
            paste_state: paste_state::LOADED,
            remote: false,
            ..PasteData::default()
        };
        responder_dao.create_paste_data(&paste, None).unwrap()
    };

    // 1. HTTP fails with ConnectionRefused -> falls back to WS and caches endpoint.
    let dead_port = closed_port().await;
    responder.know(
        &initiator,
        dead_port,
        Vec::new(),
        sync_state::CONNECTED,
        Some(LOOPBACK),
    );
    let id1 = create_local("via-reverse-ws-1");
    responder_sync
        .send_local(id1, initiator.id())
        .await
        .unwrap();
    assert_eq!(
        responder_sync.cached_reverse_channel_endpoint(initiator.id()),
        Some(HostAndPort::new(LOOPBACK, dead_port))
    );
    assert_eq!(initiator_dao.get_paste_data_list(10).unwrap().len(), 1);

    // 2. HTTP black-hole / timeout server: first call fails over to WS and caches it;
    //    second call hits cache immediately without touching HTTP again.
    let blackhole_hits = Arc::new(AtomicUsize::new(0));
    let hits_clone = blackhole_hits.clone();
    let blackhole_server = serve(Router::new().route(
        "/sync/paste",
        post(move || {
            let hits = hits_clone.clone();
            async move {
                hits.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_secs(5)).await;
                success_response()
            }
        }),
    ))
    .await;
    responder.know(
        &initiator,
        blackhole_server.port,
        Vec::new(),
        sync_state::CONNECTED,
        Some(LOOPBACK),
    );
    let id2 = create_local("via-reverse-ws-2");
    responder_sync
        .send_local(id2, initiator.id())
        .await
        .unwrap();
    assert_eq!(blackhole_hits.load(Ordering::SeqCst), 1);
    assert_eq!(
        responder_sync.cached_reverse_channel_endpoint(initiator.id()),
        Some(HostAndPort::new(LOOPBACK, blackhole_server.port))
    );

    let id3 = create_local("via-cached-ws-3");
    let start = tokio::time::Instant::now();
    responder_sync
        .send_local(id3, initiator.id())
        .await
        .unwrap();
    assert!(start.elapsed() < Duration::from_millis(200));
    assert_eq!(blackhole_hits.load(Ordering::SeqCst), 1);
    assert_eq!(initiator_dao.get_paste_data_list(10).unwrap().len(), 3);

    // 3. Endpoint changes to a working HTTP server -> bypasses stale cache, succeeds over
    //    HTTP, and clears the cache.
    let http_hits = Arc::new(AtomicUsize::new(0));
    let http_hits_clone = http_hits.clone();
    let ok_http_server = serve(Router::new().route(
        "/sync/paste",
        post(move |request: Request| {
            let hits = http_hits_clone.clone();
            async move {
                let _ = to_bytes(request.into_body(), 64 * 1024).await.unwrap();
                hits.fetch_add(1, Ordering::SeqCst);
                success_response()
            }
        }),
    ))
    .await;
    responder.know(
        &initiator,
        ok_http_server.port,
        Vec::new(),
        sync_state::CONNECTED,
        Some(LOOPBACK),
    );
    let id4 = create_local("via-new-http-4");
    responder_sync
        .send_local(id4, initiator.id())
        .await
        .unwrap();
    assert_eq!(http_hits.load(Ordering::SeqCst), 1);
    assert_eq!(
        responder_sync.cached_reverse_channel_endpoint(initiator.id()),
        None
    );

    // 4. Stale-IP identity/key mismatch (NOT_MATCH_APP_INSTANCE_ID & DECRYPT_FAIL) falls back to WS.
    for code in [Code::NOT_MATCH_APP_INSTANCE_ID, Code::DECRYPT_FAIL] {
        let mismatch_server = serve(Router::new().route(
            "/sync/paste",
            post(move || async move { fail_response(code) }),
        ))
        .await;
        responder.know(
            &initiator,
            mismatch_server.port,
            Vec::new(),
            sync_state::CONNECTED,
            Some(LOOPBACK),
        );
        let before = initiator_dao.get_paste_data_list(20).unwrap().len();
        let id = create_local(&format!("stale-ip-fallback-{}", code.name()));
        responder_sync.send_local(id, initiator.id()).await.unwrap();
        assert_eq!(
            initiator_dao.get_paste_data_list(20).unwrap().len(),
            before + 1
        );
    }

    // 5. Explicit policy refusals must NOT fall back to WS.
    for policy_code in [
        Code::SYNC_NOT_ALLOW_RECEIVE_BY_APP,
        Code::SYNC_NOT_ALLOW_SEND_BY_APP,
        Code::SYNC_PASTE_REJECTED_BY_PEER,
    ] {
        let policy_server = serve(Router::new().route(
            "/sync/paste",
            post(move || async move { fail_response(policy_code) }),
        ))
        .await;
        responder.know(
            &initiator,
            policy_server.port,
            Vec::new(),
            sync_state::CONNECTED,
            Some(LOOPBACK),
        );
        let before = initiator_dao.get_paste_data_list(20).unwrap().len();
        let id = create_local(&format!("policy-refused-{}", policy_code.name()));
        let err = responder_sync
            .send_local(id, initiator.id())
            .await
            .unwrap_err();
        assert_eq!(err.error_code(), Some(policy_code.code()));
        assert_eq!(initiator_dao.get_paste_data_list(20).unwrap().len(), before);
    }

    // 6. Temporary WS errors ("Paste ingestion failed" & "No sync handler") remain retriable
    //    on both the HTTP->WS fallback path and the cached reverse-channel path.
    initiator_ws.sessions().stop().await;
    wait_until(|| !responder_ws.sessions().is_connected(initiator.id())).await;
    // Cache must invalidate once WS drops.
    assert!(
        !responder_sync.has_valid_reverse_channel_cache(
            initiator.id(),
            &HostAndPort::new(LOOPBACK, dead_port),
        )
    );

    // Connect a scripted authenticated WS client that answers with temporary errors then ACK.
    let raw_client = WsClientConnector::new(
        initiator.app_info.clone(),
        initiator.secure_store.clone(),
        Arc::default(),
    );
    let (mut ws_socket, _) = tokio_tungstenite::connect_async(format!(
        "ws://{LOOPBACK}:{}/ws/sync?appInstanceId={}&targetAppInstanceId={}&authVersion=1",
        responder_ws_server.port,
        initiator.id(),
        responder.id(),
    ))
    .await
    .unwrap();
    let processor = initiator
        .secure_store
        .get_message_processor(responder.id())
        .unwrap();
    let (session_id, _caps) = {
        use crosspaste_core::net::ws::{WsAuthChallenge, WsAuthProof, capability};
        use crosspaste_crypto::pairing::CanonicalWriter;
        use futures_util::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::Message as TMsg;

        let Some(Ok(TMsg::Text(hdr_json))) = ws_socket.next().await else {
            panic!("expected challenge header");
        };
        let _hdr: WsEnvelopeHeader = serde_json::from_str(&hdr_json).unwrap();
        let Some(Ok(TMsg::Binary(body))) = ws_socket.next().await else {
            panic!("expected challenge body");
        };
        let challenge: WsAuthChallenge = serde_json::from_slice(&body).unwrap();
        let client_input = CanonicalWriter::new("crosspaste-ws-handshake-v1")
            .string(1, "client-proof")
            .string(2, initiator.id())
            .string(3, responder.id())
            .string(4, &challenge.session_id)
            .bytes(5, &challenge.nonce)
            .build();
        let proof = WsAuthProof {
            authentication_code: processor.authentication_code(&client_input).to_vec(),
            pairing_version: Some(3),
            capabilities: vec![
                capability::PASTE_PUSH_ACK.into(),
                capability::HEARTBEAT_ACK.into(),
            ],
        };
        let mut proof_hdr = WsEnvelopeHeader::new(message_type::AUTH_PROOF);
        proof_hdr.has_payload = true;
        ws_socket
            .send(TMsg::Text(
                serde_json::to_string(&proof_hdr).unwrap().into(),
            ))
            .await
            .unwrap();
        ws_socket
            .send(TMsg::Binary(serde_json::to_vec(&proof).unwrap().into()))
            .await
            .unwrap();
        // Read AUTH_ACK (2 frames)
        let _ = ws_socket.next().await.unwrap().unwrap();
        let _ = ws_socket.next().await.unwrap().unwrap();
        (challenge.session_id, challenge.capabilities)
    };
    wait_until(|| responder_ws.sessions().is_connected(initiator.id())).await;

    let script_initiator_id = initiator.id().to_owned();
    let script_responder_id = responder.id().to_owned();
    let script = tokio::spawn(async move {
        use crosspaste_crypto::pairing::CanonicalWriter;
        use futures_util::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::Message as TMsg;

        let replies: &[(&str, &[u8])] = &[
            // Fallback path: temporary ingestion error -> retriable
            (message_type::ERROR, b"Paste ingestion failed"),
            // Fallback path: fresh pairing -> retriable
            (message_type::ERROR, b"No sync handler"),
            // Fallback path: succeeds and caches reverse-channel endpoint
            (message_type::PASTE_PUSH_ACK, b""),
            // Cached path: temporary ingestion error -> retriable (must NOT stall on HTTP)
            (message_type::ERROR, b"Paste ingestion failed"),
            // Cached path: terminal policy rejection -> non-retriable
            (message_type::ERROR, b"Paste rejected"),
        ];
        for (idx, (kind, body)) in replies.iter().enumerate() {
            let send_seq = idx as i64;
            let Some(Ok(TMsg::Text(hdr_json))) = ws_socket.next().await else {
                panic!("expected paste push header");
            };
            let hdr: WsEnvelopeHeader = serde_json::from_str(&hdr_json).unwrap();
            let Some(Ok(TMsg::Binary(_))) = ws_socket.next().await else {
                panic!("expected paste push body");
            };
            let mut reply = WsEnvelopeHeader::new(*kind);
            reply.has_payload = !body.is_empty();
            reply.request_id = hdr.request_id;
            reply.auth_session_id = Some(session_id.clone());
            reply.auth_sequence = Some(send_seq);
            let sig_data = CanonicalWriter::new("crosspaste-ws-envelope-v1")
                .string(1, &session_id)
                .long(2, send_seq)
                .string(3, &script_initiator_id)
                .string(4, &script_responder_id)
                .string(5, &reply.kind)
                .int(6, 0)
                .string(7, reply.request_id.as_deref().unwrap_or_default())
                .bytes(8, body)
                .build();
            reply.authentication_code = Some(processor.authentication_code(&sig_data).to_vec());
            ws_socket
                .send(TMsg::Text(serde_json::to_string(&reply).unwrap().into()))
                .await
                .unwrap();
            if reply.has_payload {
                ws_socket
                    .send(TMsg::Binary((*body).to_vec().into()))
                    .await
                    .unwrap();
            }
        }
        drop(raw_client);
    });

    responder.know(
        &initiator,
        dead_port,
        Vec::new(),
        sync_state::CONNECTED,
        Some(LOOPBACK),
    );
    let id_retry = create_local("temporary-ws-errors");
    // 1st attempt: "Paste ingestion failed" -> SYNC_PASTE_ERROR (retriable!)
    let err1 = responder_sync
        .send_local(id_retry, initiator.id())
        .await
        .unwrap_err();
    assert_eq!(err1.error_code(), Some(Code::SYNC_PASTE_ERROR.code()));
    assert!(!is_non_retriable(&err1));

    // 2nd attempt: "No sync handler" -> SYNC_PASTE_ERROR (retriable!)
    let err2 = responder_sync
        .send_local(id_retry, initiator.id())
        .await
        .unwrap_err();
    assert_eq!(err2.error_code(), Some(Code::SYNC_PASTE_ERROR.code()));
    assert!(!is_non_retriable(&err2));

    // 3rd attempt: ACK -> succeeds & populates reverse-channel cache.
    responder_sync
        .send_local(id_retry, initiator.id())
        .await
        .unwrap();
    assert_eq!(
        responder_sync.cached_reverse_channel_endpoint(initiator.id()),
        Some(HostAndPort::new(LOOPBACK, dead_port))
    );

    // 4th attempt (on cached path): "Paste ingestion failed" -> still retriable!
    let err4 = responder_sync
        .send_local(id_retry, initiator.id())
        .await
        .unwrap_err();
    assert_eq!(err4.error_code(), Some(Code::SYNC_PASTE_ERROR.code()));
    assert!(!is_non_retriable(&err4));

    // 5th attempt (on cached path): explicit rejection -> non-retriable!
    let err5 = responder_sync
        .send_local(id_retry, initiator.id())
        .await
        .unwrap_err();
    assert_eq!(
        err5.error_code(),
        Some(Code::SYNC_PASTE_REJECTED_BY_PEER.code())
    );
    assert!(is_non_retriable(&err5));

    script.await.unwrap();

    // 7. When a paste exceeds the peer's WS payload limit on a cached reverse-channel
    //    endpoint (e.g. non-chunked peer), the cache is invalidated and delivery falls back
    //    to HTTP cleanly.
    let non_chunked_ws_hits = Arc::new(AtomicUsize::new(0));
    let non_chunked_http_hits = non_chunked_ws_hits.clone();
    let big_http_server = serve(Router::new().route(
        "/sync/paste",
        post(move |request: Request| {
            let hits = non_chunked_http_hits.clone();
            async move {
                let _ = to_bytes(request.into_body(), 4 * 1024 * 1024)
                    .await
                    .unwrap();
                hits.fetch_add(1, Ordering::SeqCst);
                success_response()
            }
        }),
    ))
    .await;
    let (mut legacy_ws, _) = tokio_tungstenite::connect_async(format!(
        "ws://{LOOPBACK}:{}/ws/sync?appInstanceId={}&targetAppInstanceId={}&authVersion=1",
        responder_ws_server.port,
        initiator.id(),
        responder.id(),
    ))
    .await
    .unwrap();
    let processor = initiator
        .secure_store
        .get_message_processor(responder.id())
        .unwrap();
    {
        use crosspaste_core::net::ws::{WsAuthChallenge, WsAuthProof};
        use crosspaste_crypto::pairing::CanonicalWriter;
        use futures_util::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::Message as TMsg;

        let _ = legacy_ws.next().await.unwrap().unwrap();
        let Some(Ok(TMsg::Binary(body))) = legacy_ws.next().await else {
            panic!("expected challenge body");
        };
        let challenge: WsAuthChallenge = serde_json::from_slice(&body).unwrap();
        let client_input = CanonicalWriter::new("crosspaste-ws-handshake-v1")
            .string(1, "client-proof")
            .string(2, initiator.id())
            .string(3, responder.id())
            .string(4, &challenge.session_id)
            .bytes(5, &challenge.nonce)
            .build();
        // pairing_version: None -> non-chunked SingleFrame mode (limit ~1 MiB).
        let proof = WsAuthProof {
            authentication_code: processor.authentication_code(&client_input).to_vec(),
            pairing_version: None,
            capabilities: Vec::new(),
        };
        let mut legacy_hdr = WsEnvelopeHeader::new(message_type::AUTH_PROOF);
        legacy_hdr.has_payload = true;
        legacy_ws
            .send(TMsg::Text(
                serde_json::to_string(&legacy_hdr).unwrap().into(),
            ))
            .await
            .unwrap();
        legacy_ws
            .send(TMsg::Binary(serde_json::to_vec(&proof).unwrap().into()))
            .await
            .unwrap();
        let _ = legacy_ws.next().await.unwrap().unwrap();
        let _ = legacy_ws.next().await.unwrap().unwrap();
    }
    wait_until(|| responder_ws.sessions().is_connected(initiator.id())).await;
    let session_id_now = responder_ws
        .sessions()
        .current_session_id(initiator.id())
        .unwrap();
    let big_http_addr = HostAndPort::new(LOOPBACK, big_http_server.port);
    responder.know(
        &initiator,
        big_http_server.port,
        Vec::new(),
        sync_state::CONNECTED,
        Some(LOOPBACK),
    );
    responder_sync.record_reverse_channel_endpoint(
        initiator.id(),
        big_http_addr.clone(),
        session_id_now,
    );
    assert_eq!(
        responder_sync.cached_reverse_channel_endpoint(initiator.id()),
        Some(big_http_addr)
    );
    // Oversized paste (> 1 MiB SingleFrame WS limit) must invalidate cache and succeed via HTTP.
    let big_id = create_local(&"x".repeat(1_200_000));
    responder_sync
        .send_local(big_id, initiator.id())
        .await
        .unwrap();
    assert_eq!(non_chunked_ws_hits.load(Ordering::SeqCst), 1);
    assert_eq!(
        responder_sync.cached_reverse_channel_endpoint(initiator.id()),
        None
    );

    drop(legacy_ws);
    responder_ws.sessions().stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn reverse_channel_loopback_integration_delivers_and_acks_against_closed_http_port() {
    use crate::net::ws::{WsClientConnector, ws_routing};
    use crate::sync::test_support::{Callback, LOOPBACK, closed_port, host, serve, wait_until};

    // End-to-end loopback test with real PasteClient against a closed HTTP port + real
    // authenticated WebSocket pair + SyncResolver + PasteSyncService on both sides.
    let responder = Device::new("responder");
    let initiator = Device::new("initiator");
    responder.pair(&initiator);

    let mut cfg = AppConfig::default();
    cfg.sync.enable_encrypt_sync = true;

    let responder_dir = tempfile::tempdir().unwrap();
    let responder_dao = Arc::new(SqlPasteDao::new(
        responder.app_info.clone(),
        responder.database.clone(),
        Arc::new(UserDataPathProvider::new(
            responder_dir.path().to_path_buf(),
        )),
    ));
    let responder_ws = WsClientConnector::new(
        responder.app_info.clone(),
        responder.secure_store.clone(),
        Arc::default(),
    );
    let (responder_sync, _r_queue) = PasteSyncService::new(
        responder.id().into(),
        responder_dao.clone(),
        responder.dao.clone(),
        Arc::new(PasteClient::new(
            responder.id().into(),
            responder.secure_store.clone(),
        )),
        responder_ws.sessions().clone(),
        &cfg,
    );
    let responder_sync = Arc::new(responder_sync);

    let initiator_dir = tempfile::tempdir().unwrap();
    let initiator_dao = Arc::new(SqlPasteDao::new(
        initiator.app_info.clone(),
        initiator.database.clone(),
        Arc::new(UserDataPathProvider::new(
            initiator_dir.path().to_path_buf(),
        )),
    ));
    let initiator_ws_sessions = Arc::new(WsSessionManager::default());
    let (initiator_sync, _i_queue) = PasteSyncService::new(
        initiator.id().into(),
        initiator_dao.clone(),
        initiator.dao.clone(),
        Arc::new(PasteClient::new(
            initiator.id().into(),
            initiator.secure_store.clone(),
        )),
        initiator_ws_sessions.clone(),
        &cfg,
    );
    let initiator_ws = WsClientConnector::new(
        initiator.app_info.clone(),
        initiator.secure_store.clone(),
        initiator_ws_sessions,
    )
    .with_paste_sync(Arc::new(initiator_sync));
    initiator.know(&responder, 0, Vec::new(), sync_state::CONNECTED, None);

    // Responder serves real WS routing; initiator has NO HTTP server (closed port).
    let responder_server = serve(ws_routing(responder_ws.clone())).await;
    let closed_http_port = closed_port().await;

    initiator_ws.connect_now(
        responder.id(),
        HostAndPort::new(LOOPBACK, responder_server.port),
    );
    wait_until(|| {
        responder_ws.sessions().is_connected(initiator.id())
            && initiator_ws.sessions().is_connected(responder.id())
    })
    .await;

    // 1. SyncResolver on responder tries outbound discovery against closed port, then falls
    //    back to the live authenticated inbound WS and marks initiator CONNECTED.
    responder.know(
        &initiator,
        closed_http_port,
        vec![host(LOOPBACK, 1)],
        sync_state::DISCONNECTED,
        Some(LOOPBACK),
    );
    let resolver = responder.resolver_with_websocket(responder_ws.clone());
    let cb = Callback::new();
    resolver
        .emit_event(crate::sync::sync_event::SyncEvent::Resolve {
            sync_runtime_info: responder.stored(initiator.id()),
            callback: cb.manual(),
        })
        .await;
    assert_eq!(
        responder.stored(initiator.id()).connect_state,
        sync_state::CONNECTED
    );
    assert_eq!(cb.version_relation(), VersionRelation::EqualTo);

    // 2. Responder pushes a local encrypted paste via PasteSyncService -> HTTP to closed
    //    port fails -> falls back to authenticated WS reverse channel -> initiator receives,
    //    decrypts, stores in SQLite, and returns PASTE_PUSH_ACK.
    let item = PasteItem::Text(create::text(
        vec!["Unicode String".into()],
        "reverse-channel-loopback-payload".into(),
        None,
    ));
    let paste = PasteData {
        app_instance_id: responder.id().into(),
        paste_type: PasteType::TEXT.code,
        size: item.size(),
        hash: item.hash().into(),
        paste_appear_item: Some(item),
        paste_state: paste_state::LOADED,
        remote: false,
        ..PasteData::default()
    };
    let local_id = responder_dao.create_paste_data(&paste, None).unwrap();
    responder_sync
        .send_local(local_id, initiator.id())
        .await
        .unwrap();

    let stored = initiator_dao.get_paste_data_list(10).unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].hash, paste.hash);
    assert_eq!(
        responder_sync.cached_reverse_channel_endpoint(initiator.id()),
        Some(HostAndPort::new(LOOPBACK, closed_http_port))
    );

    initiator_ws.sessions().stop().await;
    responder_ws.sessions().stop().await;
}

#[tokio::test]
async fn resolve_relay_host_info_handles_hostnames_prefixes_and_timeouts() {
    let mut peer = SyncRuntimeInfo {
        app_instance_id: "peer-1".into(),
        device_id: "dev-1".into(),
        device_name: "Peer".into(),
        platform: crate::platform_utils::platform().clone(),
        port: 13129,
        connect_host_address: Some("nas.local".into()),
        connect_network_prefix_length: Some(32),
        host_info_list: vec![
            HostInfo {
                network_prefix_length: 32,
                host_address: "nas.local".into(),
                last_seen: 100,
            },
            HostInfo {
                network_prefix_length: 24,
                host_address: "192.168.1.20".into(),
                last_seen: 90,
            },
            HostInfo {
                network_prefix_length: 16,
                host_address: "10.0.1.20".into(),
                last_seen: 90,
            },
        ],
        connect_state: sync_state::CONNECTED,
        allow_send: true,
        allow_receive: true,
        note_name: None,
        app_version: "3.0.0".into(),
        user_name: "peer".into(),
        create_time: 0,
        modify_time: 0,
    };

    // 1. Observed connection IP wins over DNS and adopts the matching advertised prefix.
    let observed = resolve_relay_host_info(
        &peer,
        Some("10.0.1.20"),
        Duration::from_millis(250),
        |_| async { panic!("DNS must not run when observed connection IP is available") },
    )
    .await
    .unwrap();
    assert_eq!(observed.host_address, "10.0.1.20");
    assert_eq!(observed.network_prefix_length, 16);
    assert!(observed.filter("10.0.2.99"));
    assert!(!observed.filter("192.168.1.99"));

    // 2. Single unambiguous resolved IPv4 matches an advertised interface entry and adopts its /24 prefix.
    let resolved = resolve_relay_host_info(&peer, None, Duration::from_millis(250), |_| async {
        vec!["192.168.1.20".into()]
    })
    .await
    .unwrap();
    assert_eq!(resolved.host_address, "192.168.1.20");
    assert_eq!(resolved.network_prefix_length, 24);
    assert!(resolved.filter("192.168.1.99"));
    assert!(!resolved.filter("10.0.1.99"));

    // 3. Multiple distinct DNS IPv4 records without an observed IP are treated as ambiguous
    //    so relay to the first record's subnet is not suppressed (even if one advertised entry
    //    has a fresher last_seen).
    let mut fresher_peer = peer.clone();
    fresher_peer.host_info_list[1].last_seen = 95;
    let ambiguous_dns =
        resolve_relay_host_info(&fresher_peer, None, Duration::from_millis(250), |_| async {
            vec!["192.168.1.20".into(), "10.0.1.20".into()]
        })
        .await
        .unwrap();
    assert_eq!(ambiguous_dns.host_address, "nas.local");
    assert!(!ambiguous_dns.filter("192.168.1.99"));
    assert!(!ambiguous_dns.filter("10.0.1.99"));

    // 4. DNS timeout on a multi-homed peer (two freshest numeric IPs tied at last_seen=90)
    //    must NOT guess one interface; falls back to the hostname entry so relay isn't wrongly suppressed.
    let timed_out = resolve_relay_host_info(&peer, None, Duration::from_millis(20), |_| async {
        tokio::time::sleep(Duration::from_secs(5)).await;
        vec!["192.168.1.20".into()]
    })
    .await
    .unwrap();
    assert_eq!(timed_out.host_address, "nas.local");
    assert!(!timed_out.filter("192.168.1.99"));

    // 5. DNS failure with a single unambiguous freshest numeric IP falls back to it.
    peer.host_info_list[1].last_seen = 95;
    let single_fallback =
        resolve_relay_host_info(&peer, None, Duration::from_millis(250), |_| async {
            Vec::new()
        })
        .await
        .unwrap();
    assert_eq!(single_fallback.host_address, "192.168.1.20");
    assert_eq!(single_fallback.network_prefix_length, 24);
}

#[tokio::test(flavor = "multi_thread")]
async fn queued_lan_relay_is_dropped_when_cloud_history_updates_row_in_place_before_drain() {
    use axum::Router;
    use axum::body::to_bytes;
    use axum::extract::Request;
    use axum::routing::post;

    use crate::net::response::success_response;
    use crate::sync::paste_sync_queue::{PasteSyncQueue, SyncJob};
    use crate::sync::remote_paste_ingest::{RemoteOrigin, RemotePasteIngest};
    use crate::sync::test_support::{LOOPBACK, wait_until};

    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
    let desktop = Device::new("desktop");
    let dev_src = Device::new("peer-src");
    let dev_dst = Device::new("peer-dst");
    desktop.pair(&dev_src);
    desktop.pair(&dev_dst);

    let dst_received: Arc<Mutex<Vec<PasteData>>> = Arc::default();
    let peer_dst = {
        let received = dst_received.clone();
        dev_dst
            .serve_routes(
                dev_dst.sync_manager(),
                Router::new().route(
                    "/sync/paste",
                    post(move |request: Request| {
                        let received = received.clone();
                        async move {
                            let body = to_bytes(request.into_body(), 64 * 1024).await.unwrap();
                            let paste: PasteData = serde_json::from_slice(&body).unwrap();
                            received.lock().unwrap().push(paste);
                            success_response()
                        }
                    }),
                ),
            )
            .await
    };

    // Place source peer on 10.0.0.2/24 and downstream peer on 127.0.0.1/8 (distinct subnets so
    // cross-subnet LAN relay is eligible).
    desktop.know(
        &dev_src,
        13129,
        Vec::new(),
        sync_state::CONNECTED,
        Some("10.0.0.2"),
    );
    desktop.know(
        &dev_dst,
        peer_dst.port,
        Vec::new(),
        sync_state::CONNECTED,
        Some(LOOPBACK),
    );

    let manager = desktop.sync_manager();
    manager.start();
    wait_until(|| {
        manager.get_sync_handler("peer-src").is_some()
            && manager.get_sync_handler("peer-dst").is_some()
    })
    .await;

    let dao = Arc::new(SqlPasteDao::new(
        desktop.app_info.clone(),
        desktop.database.clone(),
        storage,
    ));
    let client = Arc::new(PasteClient::new(
        desktop.id().into(),
        desktop.secure_store.clone(),
    ));
    let mut cfg = AppConfig::default();
    cfg.sync.enable_clipboard_relay = true;
    let (sync_queue, mut sync_rx) = PasteSyncQueue::new(true, None);
    let service = PasteSyncService::new_with_queue(
        desktop.id().into(),
        dao.clone(),
        desktop.dao.clone(),
        client,
        Arc::new(WsSessionManager::default()),
        &cfg,
        sync_queue.clone(),
    )
    .with_sync_manager(manager.clone());

    let remote_ingest = RemotePasteIngest::new(dao.clone(), desktop.dao.clone(), &cfg)
        .with_sync_manager(manager.clone())
        .with_sync_queue(sync_queue);

    // 1. Control case: live LAN paste whose DB row is unchanged before drain relays normally.
    let mut ok_paste = text_paste("peer-src", 101, "live relay ok");
    ok_paste.paste_uuid = "uuid-relay-ok".into();
    remote_ingest
        .ingest_live_non_file(
            ok_paste,
            RemoteOrigin::lan(
                "peer-src",
                Some(HostInfo {
                    network_prefix_length: 24,
                    host_address: "10.0.0.2".into(),
                    last_seen: 0,
                }),
            ),
            Default::default(),
        )
        .await
        .unwrap();
    let SyncJob::Relay(ok_job) = sync_rx.try_recv().expect("expected queued relay job") else {
        panic!("expected SyncJob::Relay");
    };
    service.relay(ok_job).await.unwrap();
    assert_eq!(dst_received.lock().unwrap().len(), 1);

    // 2. Race case: LAN live v1 (rev=0) enqueues a Relay job while worker is busy, then a
    //    non-relayable Cloud history pull updates the exact same row ID in place to v2 (rev=1).
    //    Draining the queued LAN Relay job MUST drop it instead of forwarding v2!
    let mut v1 = text_paste("peer-src", 102, "lan v1");
    v1.paste_uuid = "uuid-relay-stale".into();
    let v1_id = remote_ingest
        .ingest_live_non_file(
            v1,
            RemoteOrigin::lan(
                "peer-src",
                Some(HostInfo {
                    network_prefix_length: 24,
                    host_address: "10.0.0.2".into(),
                    last_seen: 0,
                }),
            ),
            Default::default(),
        )
        .await
        .unwrap()
        .expect("v1 must be ingested");
    let SyncJob::Relay(stale_job) = sync_rx.try_recv().expect("expected queued v1 relay job")
    else {
        panic!("expected SyncJob::Relay");
    };

    let mut v2_item = PasteItem::Text(create::text(
        vec!["Unicode String".into()],
        "cloud history v2 must not relay".into(),
        None,
    ));
    v2_item.set_content_revision(1);
    let v2 = PasteData {
        id: 0,
        app_instance_id: "peer-src".into(),
        paste_type: PasteType::TEXT.code,
        size: v2_item.size(),
        hash: v2_item.hash().into(),
        paste_appear_item: Some(v2_item),
        paste_state: paste_state::LOADED,
        remote: true,
        paste_uuid: "uuid-relay-stale".into(),
        ..PasteData::default()
    };
    let cloud_outcome = remote_ingest
        .ingest_cloud_non_file(
            v2,
            RemoteOrigin::Cloud {
                app_instance_id: "peer-src".into(),
                account_id: "acc-1".into(),
                cloud_item_id: "uuid-relay-stale".into(),
                seq: 10,
                history_pull: true,
            },
            false,
            false, // non-relayable cloud history pull!
        )
        .await;
    assert_eq!(
        cloud_outcome,
        crate::sync::remote_paste_ingest::CloudIngestOutcome::Ingested {
            local_id: Some(v1_id)
        },
        "Cloud history update must update the existing local row ID in place"
    );

    // Drain the queued LAN relay job: RelayPasteGuard detects content/revision change and drops it!
    service.relay(stale_job).await.unwrap();
    assert_eq!(
        dst_received.lock().unwrap().len(),
        1,
        "stale queued LAN relay must be dropped after in-place Cloud history update"
    );

    manager.stop();
    drop(peer_dst);
}

#[tokio::test(flavor = "multi_thread")]
async fn resent_file_and_image_relay_succeed_when_signed_out_relay_retains_tagged_copy() {
    use axum::Router;
    use axum::body::to_bytes;
    use axum::extract::Request;
    use axum::routing::post;
    use crosspaste_core::paste::FileInfoTree;
    use crosspaste_storage::paste::FileReceivePrepare;
    use indexmap::IndexMap;

    use crate::net::client_api::push::PushClientApi;
    use crate::net::response::success_response;
    use crate::sync::file_push_service::FilePushService;
    use crate::sync::paste_sync_queue::{PasteSyncQueue, SyncJob};
    use crate::sync::remote_paste_ingest::{
        PulledFileLandingOptions, RemoteOrigin, RemotePasteIngest,
    };
    use crate::sync::test_support::{LOOPBACK, wait_until};

    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
    let desktop = Device::new("desktop");
    let dev_src = Device::new("peer-src");
    let dev_dst = Device::new("peer-dst");
    desktop.pair(&dev_src);
    desktop.pair(&dev_dst);

    let dst_received: Arc<Mutex<Vec<PasteData>>> = Arc::default();
    let peer_dst = {
        let received = dst_received.clone();
        dev_dst
            .serve_routes(
                dev_dst.sync_manager(),
                Router::new().route(
                    "/sync/paste",
                    post(move |request: Request| {
                        let received = received.clone();
                        async move {
                            let body = to_bytes(request.into_body(), 64 * 1024).await.unwrap();
                            let paste: PasteData = serde_json::from_slice(&body).unwrap();
                            received.lock().unwrap().push(paste);
                            success_response()
                        }
                    }),
                ),
            )
            .await
    };

    desktop.know(
        &dev_src,
        13129,
        Vec::new(),
        sync_state::CONNECTED,
        Some("10.0.0.2"),
    );
    desktop.know(
        &dev_dst,
        peer_dst.port,
        Vec::new(),
        sync_state::CONNECTED,
        Some(LOOPBACK),
    );

    let manager = desktop.sync_manager();
    manager.start();
    wait_until(|| {
        manager.get_sync_handler("peer-src").is_some()
            && manager.get_sync_handler("peer-dst").is_some()
    })
    .await;

    let dao = Arc::new(SqlPasteDao::new(
        desktop.app_info.clone(),
        desktop.database.clone(),
        storage.clone(),
    ));
    let client = Arc::new(PasteClient::new(
        desktop.id().into(),
        desktop.secure_store.clone(),
    ));
    let file_push = Arc::new(FilePushService::new(
        PushClientApi::new(client.clone(), false),
        storage,
    ));
    let mut cfg = AppConfig::default();
    cfg.sync.enable_clipboard_relay = true;
    let (sync_queue, mut sync_rx) = PasteSyncQueue::new(true, None);
    let service = PasteSyncService::new_with_queue(
        desktop.id().into(),
        dao.clone(),
        desktop.dao.clone(),
        client,
        Arc::new(WsSessionManager::default()),
        &cfg,
        sync_queue.clone(),
    )
    .with_sync_manager(manager.clone())
    .with_file_push(file_push);

    let remote_ingest = RemotePasteIngest::new(dao.clone(), desktop.dao.clone(), &cfg)
        .with_sync_manager(manager.clone())
        .with_sync_queue(sync_queue);

    let origin = RemoteOrigin::lan(
        "peer-src",
        Some(HostInfo {
            network_prefix_length: 24,
            host_address: "10.0.0.2".into(),
            last_seen: 0,
        }),
    );

    // Helper to tag an active paste row so `retire_same_hash` preserves it and its original UUID.
    let tag_paste = |paste_id: i64| {
        let conn = desktop.database.write_connection();
        conn.execute(
            "INSERT OR IGNORE INTO TagEntity(id, name, color, sortOrder) VALUES (1, 'Keep', 0, 0)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO PasteTagEntity(pasteId, tagId) VALUES (?1, 1)",
            [paste_id],
        )
        .unwrap();
    };

    // 1. Pushed file resend: signed-out relay already retains a tagged copy holding the sender UUID.
    let file_item = PasteItem::Files(create::files(
        vec!["application/x-java-file-list".into()],
        Some("/tmp/sender-files".into()),
        vec!["report.pdf".into()],
        IndexMap::from([(
            "report.pdf".into(),
            FileInfoTree::File {
                size: 128,
                hash: "file-resend-hash".into(),
            },
        )]),
        None,
    ));
    let mut first_file = PasteData {
        id: 201,
        app_instance_id: "peer-src".into(),
        paste_type: PasteType::FILE.code,
        size: file_item.size(),
        hash: file_item.hash().into(),
        paste_appear_item: Some(file_item.clone()),
        paste_state: paste_state::LOADED,
        remote: true,
        paste_uuid: "uuid-tagged-file".into(),
        ..PasteData::default()
    };
    assert!(matches!(
        dao.prepare_file_push(&mut first_file).unwrap(),
        FileReceivePrepare::Prepared { .. }
    ));
    assert!(dao.complete_file_push(&first_file, Some(201)).unwrap());
    tag_paste(first_file.id);

    let mut resent_file = PasteData {
        id: 202,
        app_instance_id: "peer-src".into(),
        paste_type: PasteType::FILE.code,
        size: file_item.size(),
        hash: file_item.hash().into(),
        paste_appear_item: Some(file_item),
        paste_state: paste_state::LOADED,
        remote: true,
        paste_uuid: "uuid-tagged-file".into(),
        ..PasteData::default()
    };
    assert!(matches!(
        dao.prepare_file_push(&mut resent_file).unwrap(),
        FileReceivePrepare::Prepared { .. }
    ));
    assert!(dao.complete_file_push(&resent_file, Some(202)).unwrap());
    let stored_file = dao
        .get_no_delete_paste_data(resent_file.id)
        .unwrap()
        .expect("resent file row must exist");
    assert_ne!(
        stored_file.paste_uuid, resent_file.paste_uuid,
        "storage assigns a fresh UUID when a tagged copy keeps the original UUID"
    );

    remote_ingest.on_pushed_file_landed(&resent_file, origin.clone(), Default::default());
    let SyncJob::Relay(file_relay_job) = sync_rx
        .try_recv()
        .expect("expected queued pushed-file relay")
    else {
        panic!("expected SyncJob::Relay");
    };
    service.relay(file_relay_job).await.unwrap();
    assert_eq!(
        dst_received.lock().unwrap().len(),
        1,
        "resent pushed file must relay even when storage allocated a fresh DB UUID"
    );
    assert_eq!(
        dst_received.lock().unwrap()[0].paste_type(),
        PasteType::FILE
    );

    // 2. Pulled image resend: same tagged-copy UUID collision on the pull-landing path.
    let image_item = PasteItem::Images(create::files(
        vec!["image/png".into()],
        Some("/tmp/sender-images".into()),
        vec!["shot.png".into()],
        IndexMap::from([(
            "shot.png".into(),
            FileInfoTree::File {
                size: 256,
                hash: "image-resend-hash".into(),
            },
        )]),
        None,
    ));
    let mut first_image = PasteData {
        id: 203,
        app_instance_id: "peer-src".into(),
        paste_type: PasteType::IMAGE.code,
        size: image_item.size(),
        hash: image_item.hash().into(),
        paste_appear_item: Some(image_item.clone()),
        paste_state: paste_state::LOADED,
        remote: true,
        paste_uuid: "uuid-tagged-image".into(),
        ..PasteData::default()
    };
    assert!(matches!(
        dao.prepare_live_file_pull(&mut first_image).unwrap(),
        FileReceivePrepare::Prepared { .. }
    ));
    assert!(dao.complete_file_pull(&first_image, 203).unwrap());
    tag_paste(first_image.id);

    let mut resent_image = PasteData {
        id: 204,
        app_instance_id: "peer-src".into(),
        paste_type: PasteType::IMAGE.code,
        size: image_item.size(),
        hash: image_item.hash().into(),
        paste_appear_item: Some(image_item),
        paste_state: paste_state::LOADED,
        remote: true,
        paste_uuid: "uuid-tagged-image".into(),
        ..PasteData::default()
    };
    assert!(matches!(
        dao.prepare_live_file_pull(&mut resent_image).unwrap(),
        FileReceivePrepare::Prepared { .. }
    ));
    assert!(dao.complete_file_pull(&resent_image, 204).unwrap());
    let stored_image = dao
        .get_no_delete_paste_data(resent_image.id)
        .unwrap()
        .expect("resent image row must exist");
    assert_ne!(
        stored_image.paste_uuid, resent_image.paste_uuid,
        "storage assigns a fresh UUID when a tagged image copy keeps the original UUID"
    );

    remote_ingest.on_pulled_file_landed(
        resent_image,
        origin,
        PulledFileLandingOptions {
            write_to_pasteboard: false,
            icon_endpoint: None,
            relay_seen: Some(Default::default()),
        },
    );
    let SyncJob::Relay(image_relay_job) = sync_rx
        .try_recv()
        .expect("expected queued pulled-image relay")
    else {
        panic!("expected SyncJob::Relay");
    };
    service.relay(image_relay_job).await.unwrap();
    assert_eq!(
        dst_received.lock().unwrap().len(),
        2,
        "resent pulled image must relay even when storage allocated a fresh DB UUID"
    );
    assert_eq!(
        dst_received.lock().unwrap()[1].paste_type(),
        PasteType::IMAGE
    );

    manager.stop();
    drop(peer_dst);
}
