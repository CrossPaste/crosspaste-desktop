use std::sync::Arc;

use crosspaste_core::exception::StandardErrorCode as Code;
use crosspaste_core::net::fail::FailResponse;
use crosspaste_crypto::{SecureKeyPair, TlsIdentity};
use crosspaste_storage::paste::SqlPasteDao;
use crosspaste_storage::path::UserDataPathProvider;
use crosspaste_storage::sync::sync_state;
use crosspaste_storage::{DB_NAME, Database};

use crate::app_info_factory::create_app_info;
use crate::bootstrap::Bootstrap;
use crate::config::AppConfig;
use crate::routing::paste::PasteRouting;
use crate::state::AppState;
use crate::sync::push_session_manager::PushSessionManager;

use super::AppModule;

fn test_app_config() -> AppConfig {
    let mut cfg = AppConfig::default();
    cfg.sync.port = 0;
    cfg.sync.enable_discovery = false;
    cfg.pasteboard.listening = false;
    cfg
}

/// A started module serves the pairing routes on the port it reports, and stops serving on
/// shutdown. No platform key store is touched: the key pair is generated here.
#[tokio::test]
async fn starts_serves_and_shuts_down() {
    let data_dir = tempfile::tempdir().unwrap();
    let mut app = AppModule::new(Bootstrap {
        user_dir: data_dir.path().to_path_buf(),
        data_dir: data_dir.path().to_path_buf(),
        app_instance_id: "module-test".into(),
        secure_key_pair: SecureKeyPair::generate(),
        tls_identity: TlsIdentity::generate(),
        config: test_app_config(),
        state: AppState::default(),
    })
    .unwrap();
    let pid_path = data_dir.path().join(crate::pid_file::PID_FILE_NAME);
    assert!(!pid_path.exists());
    let port = app.start().await.unwrap();
    assert_ne!(port, 0);
    assert!(app.discovery().is_some_and(|d| !d.is_active()));
    assert_eq!(
        std::fs::read_to_string(&pid_path).unwrap(),
        std::process::id().to_string()
    );

    // A new client per request: a pooled connection would outlive the shutdown and fail
    // as a closed connection, not a refused one.
    let cancel = || {
        reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .post(format!("http://127.0.0.1:{port}/sync/pairing/v3/cancel"))
            .header("appInstanceId", "peer")
            .json(&serde_json::json!({"sessionId": "AAAAAAAAAAAAAAAAAAAAAA=="}))
            .send()
    };
    assert_eq!(cancel().await.unwrap().status(), 200);

    let pull = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .get(format!(
            "http://127.0.0.1:{port}/pull/pasteBatchById?afterId=0"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(pull.status(), 400);
    assert_eq!(
        pull.json::<FailResponse>().await.unwrap().error_code,
        Code::NOT_FOUND_APP_INSTANCE_ID.code(),
    );

    // The production router exposes the upgrade endpoint and closes unknown peers.
    use futures_util::StreamExt;
    use tokio_tungstenite::tungstenite::{Message, protocol::frame::coding::CloseCode};
    let (mut socket, _) = tokio_tungstenite::connect_async(format!(
        "ws://127.0.0.1:{port}/ws/sync?appInstanceId=peer&targetAppInstanceId=module-test&authVersion=1"
    ))
    .await
    .unwrap();
    let response = tokio::time::timeout(std::time::Duration::from_secs(3), socket.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(matches!(response, Message::Close(Some(frame)) if frame.code == CloseCode::Policy));

    app.shutdown().await;
    assert!(!pid_path.exists());
    let error = cancel().await.unwrap_err();
    assert!(error.is_connect(), "{error}");
}

/// Shutdown tells a connected peer this device is leaving, over the WebSocket session,
/// before it closes the sessions and the server.
#[tokio::test]
async fn shutdown_tells_peers_over_their_session_before_closing_it() {
    use crate::net::ws::{PeerNotice, WsClientConnector, ws_routing};
    use crate::sync::test_support::{Device, LOOPBACK, host, wait_until};
    use crosspaste_storage::secure::SqlSecureDao;

    let data_dir = tempfile::tempdir().unwrap();
    let key_pair = SecureKeyPair::generate();
    // "module-test" sorts first, so this device dials the peer's WebSocket.
    let peer = Device::new("zz-peer");
    peer.secure_store
        .save_crypt_public_key("module-test", &key_pair.crypt_public_key_bytes())
        .unwrap();
    SqlSecureDao::new(Arc::new(
        Database::open(&data_dir.path().join(DB_NAME)).unwrap(),
    ))
    .save_crypt_public_key(
        peer.id(),
        &peer.secure_store.secure_key_pair().crypt_public_key_bytes(),
    )
    .unwrap();
    // The peer's manager is not started, so only a WebSocket notice reaches the queue
    // checked below: an HTTP notice finds no handler and is dropped.
    let peer_ws = WsClientConnector::new(
        peer.app_info.clone(),
        peer.secure_store.clone(),
        Arc::default(),
    );
    let mut notices = peer_ws.sessions().take_notices().unwrap();
    let peer_server = peer
        .serve_routes(peer.sync_manager(), ws_routing(peer_ws.clone()))
        .await;

    let mut app = AppModule::new(Bootstrap {
        user_dir: data_dir.path().into(),
        data_dir: data_dir.path().into(),
        app_instance_id: "module-test".into(),
        secure_key_pair: key_pair,
        tls_identity: TlsIdentity::generate(),
        config: test_app_config(),
        state: AppState::default(),
    })
    .unwrap();
    app.start().await.unwrap();
    let info = peer
        .sync_info_factory
        .create_sync_info(vec![host(LOOPBACK, 1)])
        .await;
    app.sync_runtime_info_dao()
        .insert_or_update_sync_info(
            &info,
            Some(&crosspaste_storage::sync::ConnectInfo {
                network_prefix_length: 8,
                host_address: LOOPBACK.into(),
            }),
        )
        .unwrap();
    assert_eq!(
        app.sync_runtime_info_dao()
            .get_sync_runtime_info(peer.id())
            .unwrap()
            .unwrap()
            .port,
        i32::from(peer_server.port)
    );
    // Both ends: the dialing side registers its session after the acceptor does, and
    // until then the notice would take the HTTP fallback.
    wait_until(|| {
        peer_ws.sessions().is_connected("module-test") && app.ws_sessions().is_connected(peer.id())
    })
    .await;

    app.shutdown().await;

    let notice = tokio::time::timeout(std::time::Duration::from_secs(5), notices.recv())
        .await
        .unwrap();
    assert!(matches!(
        notice,
        Some(PeerNotice::Exit { ref peer, .. }) if peer == "module-test"
    ));
    peer_ws.sessions().stop().await;
}

/// An extension's file paste arrives over the session it opened, and the files are pulled
/// back over it.
#[tokio::test]
async fn files_from_an_extension_are_pulled_over_its_session() {
    use crate::net::ws::test_support::{ExtensionSession, extension_file_paste};
    use crate::sync::test_support::{Device, wait_until};
    use crosspaste_core::net::ws::message_type;
    use crosspaste_core::paste::paste_state;
    use crosspaste_core::platform::Platform;
    use crosspaste_storage::secure::SqlSecureDao;

    let data_dir = tempfile::tempdir().unwrap();
    let key_pair = SecureKeyPair::generate();
    let extension = Device::new("extension");
    extension
        .secure_store
        .save_crypt_public_key("module-test", &key_pair.crypt_public_key_bytes())
        .unwrap();
    SqlSecureDao::new(Arc::new(
        Database::open(&data_dir.path().join(DB_NAME)).unwrap(),
    ))
    .save_crypt_public_key(
        extension.id(),
        &extension
            .secure_store
            .secure_key_pair()
            .crypt_public_key_bytes(),
    )
    .unwrap();
    let mut app = AppModule::new(Bootstrap {
        user_dir: data_dir.path().into(),
        data_dir: data_dir.path().into(),
        app_instance_id: "module-test".into(),
        secure_key_pair: key_pair,
        tls_identity: TlsIdentity::generate(),
        config: test_app_config(),
        state: AppState::default(),
    })
    .unwrap();
    let port = app.start().await.unwrap();
    let mut info = extension
        .sync_info_factory
        .create_sync_info(Vec::new())
        .await;
    info.endpoint_info.platform.name = Platform::CHROME_EXTENSION.into();
    app.sync_runtime_info_dao()
        .insert_or_update_sync_info(&info, None)
        .unwrap();
    wait_until(|| {
        app.sync_manager()
            .get_sync_handler(extension.id())
            .is_some()
    })
    .await;

    let mut session = ExtensionSession::connect(port, &extension, "module-test").await;
    wait_until(|| {
        app.sync_runtime_info_dao()
            .get_sync_runtime_info(extension.id())
            .unwrap()
            .is_some_and(|info| info.connect_state == sync_state::CONNECTED)
    })
    .await;
    session
        .push(&extension_file_paste(
            extension.id(),
            &[("notes.txt", b"hello")],
        ))
        .await;
    session
        .answer(|_| (message_type::FILE_PULL_RESPONSE, b"hello".to_vec()))
        .await;
    wait_until(|| {
        app.paste_dao()
            .get_paste_data_list(10)
            .unwrap()
            .first()
            .is_some_and(|row| row.paste_state == paste_state::LOADED)
    })
    .await;
    app.shutdown().await;
}

#[tokio::test]
async fn starts_when_interrupted_receive_cleanup_fails() {
    let data_dir = tempfile::tempdir().unwrap();
    let mut app = AppModule::new(Bootstrap {
        user_dir: data_dir.path().to_path_buf(),
        data_dir: data_dir.path().to_path_buf(),
        app_instance_id: "module-test".into(),
        secure_key_pair: SecureKeyPair::generate(),
        tls_identity: TlsIdentity::generate(),
        config: test_app_config(),
        state: AppState::default(),
    })
    .unwrap();
    let database = Arc::new(Database::open(&data_dir.path().join(DB_NAME)).unwrap());
    let dao = SqlPasteDao::new(
        create_app_info("module-test".into()),
        database.clone(),
        Arc::new(UserDataPathProvider::new(data_dir.path().to_path_buf())),
    );
    let id = dao
        .create_paste_data(
            &crosspaste_core::paste::PasteData {
                app_instance_id: "phone".into(),
                remote: true,
                ..Default::default()
            },
            None,
        )
        .unwrap();
    database
        .connection()
        .execute_batch(
            "CREATE TRIGGER fail_startup_cleanup BEFORE UPDATE OF pasteState ON PasteDataEntity
BEGIN SELECT RAISE(ABORT, 'injected startup cleanup failure'); END;",
        )
        .unwrap();

    assert_ne!(app.start().await.unwrap(), 0);
    assert!(dao.get_loading_paste_data(id).unwrap().is_some());
    app.shutdown().await;
}

#[tokio::test]
async fn sends_a_loaded_local_file_only_to_a_connected_peer_with_permission() {
    use std::fs;

    use crate::sync::test_support::{Device, LOOPBACK, wait_until};
    use crosspaste_core::paste::{
        FileInfoTree, PasteData, PasteItem, PasteType, create, paste_state,
    };

    let sender_root = tempfile::tempdir().unwrap();
    let receiver_root = tempfile::tempdir().unwrap();
    let receiver = Device::new("receiver");
    receiver
        .secure_store
        .save_crypt_public_key(
            "sender",
            &SecureKeyPair::generate().crypt_public_key_bytes(),
        )
        .unwrap();
    receiver.know_as("sender", 1, Vec::new(), sync_state::DISCONNECTED, None);
    let manager = receiver.sync_manager();
    manager.start();
    wait_until(|| manager.get_sync_handler("sender").is_some()).await;
    let paths = Arc::new(UserDataPathProvider::new(receiver_root.path().into()));
    let received = Arc::new(SqlPasteDao::new(
        receiver.app_info.clone(),
        receiver.database.clone(),
        paths.clone(),
    ));
    let sessions = Arc::new(PushSessionManager::new(
        received.clone(),
        paths.clone(),
        receiver.secure_store.secure_key_pair().clone(),
        &AppConfig::default(),
    ));
    let server = receiver
        .serve_routes(
            manager.clone(),
            crate::routing::paste::paste_routing(Arc::new(PasteRouting::new(
                receiver.id().into(),
                manager.clone(),
                received.clone(),
                8,
                sessions,
            ))),
        )
        .await;
    let app = AppModule::new(Bootstrap {
        user_dir: sender_root.path().into(),
        data_dir: sender_root.path().into(),
        app_instance_id: "sender".into(),
        secure_key_pair: SecureKeyPair::generate(),
        tls_identity: TlsIdentity::generate(),
        config: AppConfig::default(),
        state: AppState::default(),
    })
    .unwrap();
    let info = receiver
        .sync_info_factory
        .create_sync_info(Vec::new())
        .await;
    app.sync_runtime_info_dao()
        .insert_or_update_sync_info(&info, None)
        .unwrap();
    let mut peer = app
        .sync_runtime_info_dao()
        .get_sync_runtime_info(receiver.id())
        .unwrap()
        .unwrap();
    peer.connect_host_address = Some(LOOPBACK.into());
    peer.connect_network_prefix_length = Some(8);
    peer.port = i32::from(server.port);
    peer.connect_state = sync_state::DISCONNECTED;
    app.sync_runtime_info_dao()
        .update_connect_info(&peer)
        .unwrap();
    let payload = b"file from existing history";
    fs::write(sender_root.path().join("report.bin"), payload).unwrap();
    let files = create::files(
        Vec::new(),
        Some(sender_root.path().to_str().unwrap().into()),
        vec!["report.bin".into()],
        [(
            "report.bin".into(),
            FileInfoTree::File {
                size: payload.len() as i64,
                hash: "fixture".into(),
            },
        )]
        .into_iter()
        .collect(),
        None,
    );
    let paste = PasteData {
        app_instance_id: "sender".into(),
        paste_type: PasteType::FILE.code,
        hash: files.hash.clone(),
        size: files.size,
        paste_appear_item: Some(PasteItem::Files(files)),
        ..Default::default()
    };
    let id = app
        .paste_dao()
        .create_paste_data(&paste, Some(paste_state::LOADED))
        .unwrap();
    assert_eq!(
        app.send_file_paste(id, receiver.id())
            .await
            .unwrap_err()
            .error_code(),
        Some(Code::CANT_GET_SYNC_ADDRESS.code())
    );
    peer.connect_state = sync_state::CONNECTED;
    app.sync_runtime_info_dao()
        .update_connect_info(&peer)
        .unwrap();
    peer.allow_send = false;
    app.sync_runtime_info_dao()
        .update_allow_send(&peer)
        .unwrap();
    assert_eq!(
        app.send_file_paste(id, receiver.id())
            .await
            .unwrap_err()
            .error_code(),
        Some(Code::SYNC_NOT_ALLOW_SEND_BY_USER.code())
    );
    peer.allow_send = true;
    app.sync_runtime_info_dao()
        .update_allow_send(&peer)
        .unwrap();
    let remote_id = app
        .paste_dao()
        .create_paste_data(
            &PasteData {
                remote: true,
                ..paste
            },
            Some(paste_state::LOADED),
        )
        .unwrap();
    assert_eq!(
        app.send_file_paste(remote_id, receiver.id())
            .await
            .unwrap_err()
            .error_code(),
        Some(Code::SYNC_PASTE_NOT_FOUND_DATA.code())
    );

    let text_id = app
        .paste_dao()
        .create_paste_data(
            &PasteData {
                app_instance_id: "sender".into(),
                paste_type: PasteType::TEXT.code,
                paste_appear_item: Some(PasteItem::Text(create::text(
                    Vec::new(),
                    "text".into(),
                    None,
                ))),
                ..Default::default()
            },
            Some(paste_state::LOADED),
        )
        .unwrap();
    assert_eq!(
        app.send_file_paste(text_id, receiver.id())
            .await
            .unwrap_err()
            .error_code(),
        Some(Code::PUSH_NOT_FILE_TYPE.code())
    );
    // Auto-sync content-type and file-size settings must not block explicit manual sync;
    // per-device `allow_send` (verified above) still applies.
    app.config_manager()
        .update(|cfg| {
            cfg.sync.content_types.file = false;
            cfg.sync.file_size_limit.enabled = true;
            cfg.sync.file_size_limit.max_size_mib = 0;
        })
        .unwrap();
    assert!(received.get_paste_data_list(10).unwrap().is_empty());

    app.send_file_paste(id, receiver.id()).await.unwrap();
    let row = received.get_latest_loaded_paste_data().unwrap().unwrap();
    let files = crosspaste_storage::paste::files::get_file_paths(
        row.paste_appear_item.as_ref().unwrap(),
        &paths,
    );
    assert_eq!(fs::read(&files[0]).unwrap(), payload);
    assert_eq!(received.pull_after_id("sender").unwrap(), Some(id));
    manager.stop();
}

#[tokio::test]
async fn tls_init_error_degrades_gracefully_in_gui_and_errors_in_headless() {
    let data_dir = tempfile::tempdir().unwrap();
    let make_app = || {
        let mut app = AppModule::new(Bootstrap {
            user_dir: data_dir.path().to_path_buf(),
            data_dir: data_dir.path().to_path_buf(),
            app_instance_id: "tls-fallback-test".into(),
            secure_key_pair: SecureKeyPair::generate(),
            tls_identity: TlsIdentity::generate(),
            config: test_app_config(),
            state: AppState::default(),
        })
        .unwrap();
        app.sync
            .set_tls_init_error_for_test("invalid identity cert".into());
        app
    };

    let mut gui_app = make_app();
    let state = gui_app
        .start_with_mode(super::LaunchMode::Gui)
        .await
        .unwrap();
    assert!(matches!(
        state,
        super::SyncStartupState::Unavailable { reason } if reason.contains("invalid identity cert")
    ));
    assert!(!gui_app.has_sync_queue());
    gui_app.shutdown().await;

    let mut headless_app = make_app();
    let err = headless_app
        .start_with_mode(super::LaunchMode::Headless)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("invalid identity cert"));
    headless_app.shutdown().await;
}

#[tokio::test]
async fn mcp_sync_paste_to_device_delivers_text_and_file_through_app_bridge() {
    use std::fs;
    use std::net::Ipv4Addr;

    use crate::net::ws::WsSessionManager;
    use crate::sync::paste_sync_service::PasteSyncService;
    use crate::sync::test_support::{Device, LOOPBACK, wait_until};
    use serde_json::{Value, json};
    use tokio::net::TcpListener;

    let sender_root = tempfile::tempdir().unwrap();
    let receiver_root = tempfile::tempdir().unwrap();
    let receiver = Device::new("mcp-receiver");
    receiver
        .secure_store
        .save_crypt_public_key(
            "mcp-sender",
            &SecureKeyPair::generate().crypt_public_key_bytes(),
        )
        .unwrap();
    receiver.know_as("mcp-sender", 1, Vec::new(), sync_state::DISCONNECTED, None);
    let manager = receiver.sync_manager();
    manager.start();
    wait_until(|| manager.get_sync_handler("mcp-sender").is_some()).await;
    let paths = Arc::new(UserDataPathProvider::new(receiver_root.path().into()));
    let received = Arc::new(SqlPasteDao::new(
        receiver.app_info.clone(),
        receiver.database.clone(),
        paths.clone(),
    ));
    let receiver_cfg = AppConfig::default();
    let sessions = Arc::new(PushSessionManager::new(
        received.clone(),
        paths.clone(),
        receiver.secure_store.secure_key_pair().clone(),
        &receiver_cfg,
    ));
    let (receiver_sync, _rx) = PasteSyncService::new(
        receiver.id().into(),
        received.clone(),
        receiver.dao.clone(),
        Arc::new(crate::net::paste_client::PasteClient::new(
            receiver.id().into(),
            receiver.secure_store.clone(),
        )),
        Arc::new(WsSessionManager::default()),
        &receiver_cfg,
    );
    let server = receiver
        .serve_routes(
            manager.clone(),
            crate::routing::paste::paste_routing(Arc::new(
                PasteRouting::new(
                    receiver.id().into(),
                    manager.clone(),
                    received.clone(),
                    8,
                    sessions,
                )
                .with_paste_sync(Arc::new(receiver_sync)),
            )),
        )
        .await;

    let mut sender_config = AppConfig::default();
    sender_config.sync.content_types.text = true;
    sender_config.sync.content_types.file = true;
    sender_config.sync.file_size_limit.enabled = true;
    sender_config.sync.file_size_limit.max_size_mib = 1;
    let sender_user_dir = sender_root.path().join("user");
    let sender_data_dir = sender_root.path().join("data");
    fs::create_dir_all(&sender_user_dir).unwrap();
    fs::create_dir_all(&sender_data_dir).unwrap();
    let app = AppModule::new(Bootstrap {
        user_dir: sender_user_dir.clone(),
        data_dir: sender_data_dir.clone(),
        app_instance_id: "mcp-sender".into(),
        secure_key_pair: SecureKeyPair::generate(),
        tls_identity: TlsIdentity::generate(),
        config: sender_config,
        state: AppState::default(),
    })
    .unwrap();
    let info = receiver
        .sync_info_factory
        .create_sync_info(Vec::new())
        .await;
    app.sync_runtime_info_dao()
        .insert_or_update_sync_info(&info, None)
        .unwrap();
    let mut peer = app
        .sync_runtime_info_dao()
        .get_sync_runtime_info(receiver.id())
        .unwrap()
        .unwrap();
    peer.connect_host_address = Some(LOOPBACK.into());
    peer.connect_network_prefix_length = Some(8);
    peer.port = i32::from(server.port);
    peer.connect_state = sync_state::CONNECTED;
    app.sync_runtime_info_dao()
        .update_connect_info(&peer)
        .unwrap();

    // Start the real wired DesktopMcpServer on an ephemeral loopback port.
    let mcp_port = {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        listener.local_addr().unwrap().port()
    };
    app.mcp_server().restart(i32::from(mcp_port)).await.unwrap();
    let mcp_url = format!("http://127.0.0.1:{mcp_port}/mcp");
    let client = reqwest::Client::new();

    // 0. MCP add_to_clipboard must refuse files inside CrossPaste's own user_dir and data_dir.
    let fake_secret = sender_user_dir.join("secure.data");
    fs::write(&fake_secret, b"secret-key").unwrap();
    let fake_db = sender_data_dir.join("crosspaste.db");
    for protected in [&fake_secret, &fake_db] {
        let denied: Value = client
            .post(&mcp_url)
            .json(&json!({
                "jsonrpc": "2.0",
                "id": 100,
                "method": "tools/call",
                "params": {
                    "name": "add_to_clipboard",
                    "arguments": {"content": protected.to_string_lossy(), "type": "file"}
                }
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(
            denied["result"]["isError"],
            true,
            "protected path {} must be denied: {denied}",
            protected.display()
        );
    }

    // 1. Add a text item via MCP and verify `sync_paste_to_device` enforces `sync.contentTypes.text`.
    let add_text: Value = client
        .post(&mcp_url)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {"name": "add_to_clipboard", "arguments": {"content": "hello over mcp bridge"}}
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(add_text["result"]["isError"].is_null(), "{add_text}");
    let text_id = app
        .paste_dao()
        .get_latest_loaded_paste_data()
        .unwrap()
        .unwrap()
        .id;

    // Disable text sync -> MCP sync_paste_to_device must be rejected without delivering to receiver.
    app.config_manager()
        .update(|cfg| cfg.sync.content_types.text = false)
        .unwrap();
    let blocked_text: Value = client
        .post(&mcp_url)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 101,
            "method": "tools/call",
            "params": {
                "name": "sync_paste_to_device",
                "arguments": {"paste_id": text_id, "device_id": receiver.id()}
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(blocked_text["result"]["isError"], true, "{blocked_text}");
    assert!(received.get_latest_loaded_paste_data().unwrap().is_none());

    // Re-enable text sync -> MCP sync_paste_to_device delivers cleanly.
    app.config_manager()
        .update(|cfg| cfg.sync.content_types.text = true)
        .unwrap();
    let sync_text: Value = client
        .post(&mcp_url)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "sync_paste_to_device",
                "arguments": {"paste_id": text_id, "device_id": receiver.id()}
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(sync_text["result"]["isError"].is_null(), "{sync_text}");
    let latest_text = received.get_latest_loaded_paste_data().unwrap().unwrap();
    match latest_text.paste_appear_item.as_ref().unwrap() {
        crosspaste_core::paste::PasteItem::Text(t) => assert_eq!(t.text, "hello over mcp bridge"),
        other => panic!("expected synced text paste, got {other:?}"),
    }

    // 2. Add external files via MCP and verify `sync_paste_to_device` enforces
    //    `sync.contentTypes.file` and `sync.fileSizeLimit` while human `send_file_paste` overrides.
    let external_dir = tempfile::tempdir().unwrap();
    let payload = b"mcp bridged file content";
    let file_path = external_dir.path().join("mcp-bridge.bin");
    fs::write(&file_path, payload).unwrap();
    let add_file: Value = client
        .post(&mcp_url)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "add_to_clipboard",
                "arguments": {"content": file_path.to_string_lossy(), "type": "file"}
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(add_file["result"]["isError"].is_null(), "{add_file}");
    let file_id = app
        .paste_dao()
        .get_latest_loaded_paste_data()
        .unwrap()
        .unwrap()
        .id;

    // File sync disabled -> MCP sync_paste_to_device must fail.
    app.config_manager()
        .update(|cfg| cfg.sync.content_types.file = false)
        .unwrap();
    let blocked_file_type: Value = client
        .post(&mcp_url)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 102,
            "method": "tools/call",
            "params": {
                "name": "sync_paste_to_device",
                "arguments": {"paste_id": file_id, "device_id": receiver.id()}
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        blocked_file_type["result"]["isError"], true,
        "{blocked_file_type}"
    );

    // File sync enabled, but max_size_mib = 0 -> MCP sync_paste_to_device must fail.
    app.config_manager()
        .update(|cfg| {
            cfg.sync.content_types.file = true;
            cfg.sync.file_size_limit.enabled = true;
            cfg.sync.file_size_limit.max_size_mib = 0;
        })
        .unwrap();
    let blocked_file_size: Value = client
        .post(&mcp_url)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 103,
            "method": "tools/call",
            "params": {
                "name": "sync_paste_to_device",
                "arguments": {"paste_id": file_id, "device_id": receiver.id()}
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        blocked_file_size["result"]["isError"], true,
        "{blocked_file_size}"
    );

    // Large file (1 MiB, equals max_size_mib = 1) -> MCP sync_paste_to_device must fail,
    // while smaller file under 1 MiB succeeds.
    app.config_manager()
        .update(|cfg| cfg.sync.file_size_limit.max_size_mib = 1)
        .unwrap();
    let large_path = external_dir.path().join("at-limit.bin");
    fs::write(&large_path, vec![0x5Au8; 1024 * 1024]).unwrap();
    let add_large: Value = client
        .post(&mcp_url)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 104,
            "method": "tools/call",
            "params": {
                "name": "add_to_clipboard",
                "arguments": {"content": large_path.to_string_lossy(), "type": "file"}
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(add_large["result"]["isError"].is_null(), "{add_large}");
    let large_file_id = app
        .paste_dao()
        .get_latest_loaded_paste_data()
        .unwrap()
        .unwrap()
        .id;
    let blocked_large: Value = client
        .post(&mcp_url)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 105,
            "method": "tools/call",
            "params": {
                "name": "sync_paste_to_device",
                "arguments": {"paste_id": large_file_id, "device_id": receiver.id()}
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(blocked_large["result"]["isError"], true, "{blocked_large}");

    // Small file within max_size_mib = 1 succeeds via MCP.
    let sync_file: Value = client
        .post(&mcp_url)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "sync_paste_to_device",
                "arguments": {"paste_id": file_id, "device_id": receiver.id()}
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(sync_file["result"]["isError"].is_null(), "{sync_file}");
    let latest_file = received.get_latest_loaded_paste_data().unwrap().unwrap();
    let received_files = crosspaste_storage::paste::files::get_file_paths(
        latest_file.paste_appear_item.as_ref().unwrap(),
        &paths,
    );
    assert_eq!(fs::read(&received_files[0]).unwrap(), payload);

    // Explicit human UI/CLI `send_file_paste` still overrides auto-sync content-type / file-size
    // filters.
    app.config_manager()
        .update(|cfg| cfg.sync.content_types.file = false)
        .unwrap();
    app.send_file_paste(large_file_id, receiver.id())
        .await
        .unwrap();

    app.mcp_server().stop().await;
    manager.stop();
}
