use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::Notify;

use axum::body::Body;
use axum::http::{StatusCode, Uri, header};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use crosspaste_core::dto::pull::{FILE_PULL_PATH, PullFileRequest};
use crosspaste_core::paste::{FileInfoTree, PasteItem, PasteType, create, paste_state};
use crosspaste_storage::Database;
use crosspaste_storage::paste::SourceIcon;
use crosspaste_storage::paste::files::{
    ExternalReceiveKind, file_receive_directories, get_file_paths,
};
use crosspaste_storage::path::UserDataPathProvider;
use crosspaste_storage::sync::SqlSyncRuntimeInfoDao;

use super::*;
use crate::config::PasteSyncConfig;
use crate::net::paste_client::PasteClient;
use crate::net::plugin::server_encryption::receive_body;
use crate::net::response::{fail_response, success_json};
use crate::routing::pull::{PullRouting, pull_routing};
use crate::sync::files_index::CHUNK_SIZE;
use crate::sync::paste_pull_trigger::PastePullTrigger;
use crate::sync::push_session_manager::PushSessionManager;
use crate::sync::test_support::{Device, LOOPBACK, host, wait_until};

fn paste_dao(device: &Device, database: Arc<Database>) -> Arc<SqlPasteDao> {
    paste_dao_at(device, database, std::path::Path::new("unused"))
}

fn paste_dao_at(
    device: &Device,
    database: Arc<Database>,
    root: &std::path::Path,
) -> Arc<SqlPasteDao> {
    Arc::new(SqlPasteDao::new(
        device.app_info.clone(),
        database,
        Arc::new(UserDataPathProvider::new(root.into())),
    ))
}

fn text(owner: &str, id: i64) -> PasteData {
    PasteData {
        id,
        app_instance_id: owner.into(),
        paste_appear_item: Some(PasteItem::Text(create::text(
            Vec::new(),
            format!("paste {id}"),
            None,
        ))),
        paste_type: PasteType::TEXT.code,
        ..PasteData::default()
    }
}

fn file_paste(id: i64, image: bool) -> PasteData {
    let item = create::files(
        Vec::new(),
        None,
        vec!["image.png".into()],
        [(
            "image.png".into(),
            FileInfoTree::File {
                size: 3,
                hash: "hash".into(),
            },
        )]
        .into_iter()
        .collect(),
        None,
    );
    let (paste_type, item) = if image {
        (PasteType::IMAGE, PasteItem::Images(item))
    } else {
        (PasteType::FILE, PasteItem::Files(item))
    };
    PasteData {
        id,
        paste_type: paste_type.code,
        paste_appear_item: Some(item),
        ..PasteData::default()
    }
}

fn source_paste(
    owner: &str,
    id: i64,
    root: &std::path::Path,
    entries: &[(&str, &[u8])],
    image: bool,
) -> PasteData {
    let paths = entries
        .iter()
        .map(|(name, bytes)| {
            fs::write(root.join(name), bytes).unwrap();
            (*name).to_owned()
        })
        .collect();
    let files = create::files(
        Vec::new(),
        Some(root.to_str().unwrap().into()),
        paths,
        entries
            .iter()
            .map(|(name, bytes)| {
                (
                    (*name).into(),
                    FileInfoTree::File {
                        size: bytes.len() as i64,
                        hash: (*name).into(),
                    },
                )
            })
            .collect(),
        None,
    );
    PasteData {
        id,
        app_instance_id: owner.into(),
        paste_type: if image {
            PasteType::IMAGE
        } else {
            PasteType::FILE
        }
        .code,
        paste_state: paste_state::LOADED,
        size: files.size,
        hash: files.hash.clone(),
        paste_appear_item: Some(if image {
            PasteItem::Images(files)
        } else {
            PasteItem::Files(files)
        }),
        ..PasteData::default()
    }
}

async fn connect_to(receiver: &Device, peer: &Device, port: u16, manager: &Arc<SyncManager>) {
    receiver.know(
        peer,
        port,
        vec![host(LOOPBACK, 1)],
        sync_state::DISCONNECTED,
        None,
    );
    manager.start();
    wait_until(|| {
        manager.get_sync_handler(peer.id()).is_some_and(|handler| {
            handler.current_version_relation() == VersionRelation::EqualTo
                && handler.current_sync_runtime_info().connect_state == sync_state::CONNECTED
        })
    })
    .await;
}

fn assert_landed(dao: &SqlPasteDao, paste: &PasteData, expected: &[&[u8]]) {
    assert_eq!(paste.paste_state, paste_state::LOADED);
    assert!(paste.remote);
    let item = paste.paste_appear_item.as_ref().unwrap();
    let paths = get_file_paths(item, dao.user_data_path_provider());
    assert_eq!(paths.len(), expected.len());
    for (path, bytes) in paths.into_iter().zip(expected) {
        assert!(path.to_string_lossy().contains(".crosspaste-pull"));
        assert_eq!(fs::read(path).unwrap(), *bytes);
    }
}

#[tokio::test]
async fn secure_pull_retries_failed_cleanup_and_rejects_peer_errors_and_redirects() {
    let desktop = Device::new("desktop");
    let phone = Device::new("phone");
    desktop.pair(&phone);
    let dir = tempfile::tempdir().unwrap();
    let local = paste_dao_at(&desktop, desktop.database.clone(), dir.path());
    let mode = Arc::new(AtomicUsize::new(0));
    let chunk_started = Arc::new(Notify::new());
    let redirected = Arc::new(AtomicUsize::new(0));
    let requests = Arc::new(AtomicUsize::new(0));
    let routes = Router::new()
        .route(
            "/pull/pasteBatchById",
            get(|| async { success_json(vec![file_paste(7, false)]) }),
        )
        .route(
            "/redirected",
            axum::routing::any({
                let redirected = redirected.clone();
                move || async move {
                    redirected.fetch_add(1, Ordering::Relaxed);
                    StatusCode::OK
                }
            }),
        )
        .route(
            FILE_PULL_PATH,
            post({
                let (mode, chunk_started, requests) =
                    (mode.clone(), chunk_started.clone(), requests.clone());
                move |request: axum::extract::Request| {
                    let mode = mode.load(Ordering::Relaxed);
                    let chunk_started = chunk_started.clone();
                    requests.fetch_add(1, Ordering::Relaxed);
                    async move {
                        assert_eq!(
                            request.headers()[crate::net::paste_client::HEADER_SECURE],
                            "1"
                        );
                        let bytes = receive_body(request).await.unwrap();
                        assert_eq!(
                            serde_json::from_slice::<PullFileRequest>(&bytes).unwrap(),
                            PullFileRequest {
                                id: 7,
                                chunk_index: 0
                            }
                        );
                        match mode {
                            0 => fail_response(StandardErrorCode::NOT_FOUND_FILES_INDEX),
                            1 => fail_response(StandardErrorCode::OUT_RANGE_CHUNK_INDEX),
                            2 => (
                                StatusCode::TEMPORARY_REDIRECT,
                                [(header::LOCATION, "/redirected")],
                            )
                                .into_response(),
                            3 => {
                                chunk_started.notify_one();
                                std::future::pending().await
                            }
                            _ => ([(header::CONTENT_TYPE, "application/octet-stream")], "123")
                                .into_response(),
                        }
                    }
                }
            }),
        );
    let server = phone.serve_routes(phone.sync_manager(), routes).await;
    let manager = desktop.sync_manager();
    connect_to(&desktop, &phone, server.port, &manager).await;
    let pull = service(&desktop, local.clone(), manager.clone(), true);
    for attempt in 0..3 {
        mode.store(attempt, Ordering::Relaxed);
        pull.pull_device(phone.id()).await;
        assert!(local.get_paste_data_list(10).unwrap().is_empty());
        assert_eq!(local.reserve_pull_receipts(phone.id(), &[7]).unwrap(), [7]);
    }
    assert_eq!(redirected.load(Ordering::Relaxed), 0);
    mode.store(3, Ordering::Relaxed);
    let worker = {
        let pull = pull.clone();
        tokio::spawn(async move { pull.pull_device("phone").await })
    };
    tokio::time::timeout(std::time::Duration::from_secs(3), chunk_started.notified())
        .await
        .unwrap();
    let row = local.get_paste_data_list(1).unwrap().pop().unwrap();
    assert_eq!(row.paste_state, paste_state::LOADING);
    let directory = file_receive_directories(&row, local.user_data_path_provider())
        .pop()
        .unwrap();
    // A non-directory at the managed path reliably simulates a transient cleanup error
    // across platforms, including when a test runs with elevated filesystem privileges.
    fs::remove_dir_all(&directory).unwrap();
    fs::write(&directory, "temporary obstruction").unwrap();
    worker.abort();
    assert!(worker.await.unwrap_err().is_cancelled());
    pull.pull_device(phone.id()).await;
    assert_eq!(requests.load(Ordering::Relaxed), 4);
    assert!(local.get_loaded_paste_data(row.id).unwrap().is_none());
    assert!(
        local
            .reserve_pull_receipts(phone.id(), &[7])
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        fs::read_to_string(&directory).unwrap(),
        "temporary obstruction"
    );

    fs::remove_file(&directory).unwrap();
    mode.store(4, Ordering::Relaxed);
    pull.pull_device(phone.id()).await;
    assert_eq!(requests.load(Ordering::Relaxed), 5);
    assert!(!directory.parent().unwrap().exists());
    let rows = local.get_paste_data_list(10).unwrap();
    assert_eq!(rows.len(), 1);
    assert_landed(&local, &rows[0], &[b"123"]);
    assert_eq!(local.pull_after_id(phone.id()).unwrap(), Some(7));
    assert!(
        local
            .reserve_pull_receipts(phone.id(), &[7])
            .unwrap()
            .is_empty()
    );
    manager.stop();
}

fn service(
    device: &Device,
    dao: Arc<SqlPasteDao>,
    manager: Arc<SyncManager>,
    secure: bool,
) -> Arc<PastePullService> {
    let client = Arc::new(PasteClient::new(
        device.id().into(),
        device.secure_store.clone(),
    ));
    Arc::new(PastePullService::new(
        dao,
        PullClientApi::new(client, secure),
        manager,
        &AppConfig::default(),
    ))
}

#[tokio::test]
async fn first_connection_and_reconnect_pull_a_bounded_encrypted_window() {
    let desktop = Device::new("desktop");
    let phone = Device::new("phone");
    desktop.pair(&phone);
    let local = paste_dao(&desktop, desktop.database.clone());
    let remote = paste_dao(&phone, phone.database.clone());
    for id in 1..=55 {
        remote
            .create_paste_data(&text(phone.id(), id), Some(paste_state::LOADED))
            .unwrap();
    }
    phone.know_as(desktop.id(), 1, Vec::new(), sync_state::DISCONNECTED, None);
    let phone_manager = phone.sync_manager();
    phone_manager.start();
    wait_until(|| phone_manager.get_sync_handler(desktop.id()).is_some()).await;
    let server = phone
        .serve_routes(
            phone_manager.clone(),
            pull_routing(Arc::new(PullRouting::new(
                phone.id().into(),
                remote.clone(),
                phone_manager.clone(),
                PasteSyncConfig::default(),
            ))),
        )
        .await;

    desktop.know(
        &phone,
        server.port,
        vec![host(LOOPBACK, 1)],
        sync_state::DISCONNECTED,
        None,
    );
    let manager = desktop.sync_manager();
    let service = service(&desktop, local.clone(), manager.clone(), true);
    let mut trigger = PastePullTrigger::new(manager.clone(), service, true);
    manager.start();
    trigger.start();
    wait_until(|| local.pull_after_id(phone.id()).unwrap() == Some(55)).await;
    let rows = local.get_paste_data_list(60).unwrap();
    assert_eq!(rows.len(), 50);
    for (row, id) in rows.iter().zip((6..=55).rev()) {
        assert_eq!(
            row.paste_appear_item,
            text(phone.id(), id).paste_appear_item
        );
        assert!(row.remote && row.app_instance_id == phone.id());
    }

    // The peer stops listening, and a normal resolve takes it offline.
    drop(server);
    let handler = manager.get_sync_handler(phone.id()).unwrap();
    handler.force_resolve();
    wait_until(|| desktop.state_of(phone.id()) == sync_state::DISCONNECTED).await;
    remote
        .create_paste_data(&text(phone.id(), 56), Some(paste_state::LOADED))
        .unwrap();
    let server = phone
        .serve_routes(
            phone_manager.clone(),
            pull_routing(Arc::new(PullRouting::new(
                phone.id().into(),
                remote,
                phone_manager.clone(),
                PasteSyncConfig::default(),
            ))),
        )
        .await;
    desktop.know(
        &phone,
        server.port,
        vec![host(LOOPBACK, 2)],
        sync_state::DISCONNECTED,
        None,
    );
    handler.force_resolve();
    wait_until(|| local.pull_after_id(phone.id()).unwrap() == Some(56)).await;
    let rows = local.get_paste_data_list(60).unwrap();
    assert_eq!(rows.len(), 51);
    assert_eq!(
        rows[0].paste_appear_item,
        text(phone.id(), 56).paste_appear_item
    );
    trigger.stop().await;
    manager.stop();
    phone_manager.stop();
}

#[tokio::test]
async fn legacy_fallback_is_cached_and_only_used_for_a_missing_route() {
    let desktop = Device::new("desktop");
    let phone = Device::new("phone");
    desktop.pair(&phone);
    let local = paste_dao(&desktop, desktop.database.clone());
    let manager = desktop.sync_manager();
    let id_calls = Arc::new(AtomicUsize::new(0));
    let legacy_calls = Arc::new(AtomicUsize::new(0));
    let server = phone
        .serve_routes(
            phone.sync_manager(),
            Router::new()
                .route(
                    "/pull/pasteBatchById",
                    get({
                        let calls = id_calls.clone();
                        move || {
                            let calls = calls.clone();
                            async move {
                                match calls.fetch_add(1, Ordering::Relaxed) {
                                    0 => StatusCode::NOT_FOUND.into_response(),
                                    1 => fail_response(
                                        StandardErrorCode::SYNC_NOT_ALLOW_SEND_BY_USER,
                                    ),
                                    2 => {
                                        tokio::time::sleep(
                                            crate::net::paste_client::DEFAULT_TIMEOUT * 2,
                                        )
                                        .await;
                                        StatusCode::NOT_FOUND.into_response()
                                    }
                                    _ => success_json(vec![text("another-identity", 42)]),
                                }
                            }
                        }
                    }),
                )
                .route(
                    "/pull/pasteBatch",
                    get({
                        let calls = legacy_calls.clone();
                        move |uri: Uri| {
                            let calls = calls.clone();
                            async move {
                                assert_eq!(uri.query(), Some("limit=50"));
                                calls.fetch_add(1, Ordering::Relaxed);
                                success_json(vec![text("another-identity", 41)])
                            }
                        }
                    }),
                ),
        )
        .await;

    desktop.know(
        &phone,
        server.port,
        vec![host(LOOPBACK, 1)],
        sync_state::CONNECTED,
        Some(LOOPBACK),
    );
    manager.start();
    wait_until(|| manager.get_sync_handler(phone.id()).is_some()).await;
    let pull = service(&desktop, local.clone(), manager.clone(), false);
    let mut disabled = PastePullTrigger::new(manager.clone(), pull.clone(), false);
    disabled.start();
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    assert_eq!(id_calls.load(Ordering::Relaxed), 0);
    assert_eq!(legacy_calls.load(Ordering::Relaxed), 0);
    pull.pull_device(phone.id()).await;
    pull.pull_device(phone.id()).await;
    assert_eq!(id_calls.load(Ordering::Relaxed), 1);
    assert_eq!(legacy_calls.load(Ordering::Relaxed), 2);
    let stored = local.get_paste_data_list(5).unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].app_instance_id, phone.id());

    // A changed peer version invalidates the old route capability cache.
    let mut updated = phone.sync_info_factory.create_sync_info(Vec::new()).await;
    updated.app_info.app_version = "2.0.0".into();
    desktop
        .dao
        .insert_or_update_sync_info(&updated, None)
        .unwrap();
    wait_until(|| {
        manager
            .get_sync_handler(phone.id())
            .unwrap()
            .current_sync_runtime_info()
            .app_version
            == "2.0.0"
    })
    .await;
    pull.pull_device(phone.id()).await;
    pull.pull_device(phone.id()).await;
    assert_eq!(id_calls.load(Ordering::Relaxed), 3);
    assert_eq!(legacy_calls.load(Ordering::Relaxed), 2);
    assert_eq!(local.pull_after_id(phone.id()).unwrap(), Some(41));
    pull.pull_device(phone.id()).await;
    assert_eq!(local.pull_after_id(phone.id()).unwrap(), Some(42));
    desktop
        .dao
        .update_allow_receive(&SyncRuntimeInfo {
            allow_receive: false,
            ..desktop.stored(phone.id())
        })
        .unwrap();
    // Also recheck the stored setting if the device-list watcher has yet to see the change.
    pull.pull_device(phone.id()).await;
    assert_eq!(id_calls.load(Ordering::Relaxed), 4);
    assert_eq!(legacy_calls.load(Ordering::Relaxed), 2);
    manager.stop();
}

#[tokio::test]
async fn legacy_history_without_a_receipt_blocks_initial_pull_until_a_baseline_exists() {
    let desktop = Device::new("desktop");
    let phone = Device::new("phone");
    desktop.pair(&phone);
    let local = paste_dao(&desktop, desktop.database.clone());
    let existing = local
        .create_paste_data(
            &PasteData {
                remote: true,
                ..text(phone.id(), 42)
            },
            Some(paste_state::LOADED),
        )
        .unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let server = phone
        .serve_routes(
            phone.sync_manager(),
            Router::new().route(
                "/pull/pasteBatchById",
                get({
                    let calls = calls.clone();
                    move || {
                        calls.fetch_add(1, Ordering::Relaxed);
                        async { success_json(vec![text("phone", 42)]) }
                    }
                }),
            ),
        )
        .await;
    desktop.know(
        &phone,
        server.port,
        vec![host(LOOPBACK, 1)],
        sync_state::CONNECTED,
        Some(LOOPBACK),
    );
    desktop.know_as("new-peer", 1, Vec::new(), sync_state::DISCONNECTED, None);
    let manager = desktop.sync_manager();
    manager.start();
    wait_until(|| manager.get_sync_handler(phone.id()).is_some()).await;
    let pull = service(&desktop, local.clone(), manager.clone(), false);

    pull.pull_device(phone.id()).await;
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    assert_eq!(local.get_paste_data_list(10).unwrap().len(), 1);
    assert_eq!(local.pull_after_id(phone.id()).unwrap(), None);
    local.mark_delete_paste_data(existing).unwrap();
    assert_eq!(local.pull_after_id(phone.id()).unwrap(), None);
    assert_eq!(local.pull_after_id("new-peer").unwrap(), Some(0));

    desktop
        .database
        .connection()
        .execute(
            "INSERT INTO PasteRemoteCursorEntity(appInstanceId, remotePasteId) VALUES (?, 41)",
            [phone.id()],
        )
        .unwrap();
    pull.pull_device(phone.id()).await;
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    assert_eq!(local.pull_after_id(phone.id()).unwrap(), Some(42));
    assert_eq!(local.get_paste_data_list(10).unwrap().len(), 1);
    manager.stop();
}

#[tokio::test]
async fn restart_keeps_failed_and_deferred_receipts_retryable_without_duplicate_rows() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("pull.db");
    let desktop = Device::new("desktop");
    let phone = Device::new("phone");
    let peer = phone.id();
    let info = phone.sync_info_factory.create_sync_info(Vec::new()).await;
    let db = Arc::new(Database::open(&db_path).unwrap());
    SqlSyncRuntimeInfoDao::new(db.clone())
        .insert_or_update_sync_info(&info, None)
        .unwrap();
    let dao = paste_dao(&desktop, db.clone());
    assert_eq!(dao.pull_after_id(peer).unwrap(), Some(0));
    let file = file_paste(2, false);
    let image = file_paste(3, true);
    receive_batch(
        &dao,
        peer,
        vec![text(peer, 1), file.clone(), image.clone()],
        i64::MAX,
    )
    .unwrap();
    db.connection()
        .execute_batch(
            "CREATE TRIGGER fail_settlement BEFORE UPDATE ON PasteRemoteCursorEntity
WHEN NEW.remotePasteId = 4 BEGIN SELECT RAISE(ABORT, 'injected failure'); END;",
        )
        .unwrap();
    assert!(receive_batch(&dao, peer, vec![text(peer, 4), text(peer, 5)], i64::MAX).is_err());
    assert_eq!(dao.get_paste_data_list(10).unwrap().len(), 1);
    receive_batch(&dao, peer, vec![text(peer, 6)], i64::MAX).unwrap();
    drop(dao);
    drop(db);

    let dao = paste_dao(&desktop, Arc::new(Database::open(&db_path).unwrap()));
    assert_eq!(dao.pull_after_id(peer).unwrap(), Some(1));
    assert_eq!(
        dao.reserve_pull_receipts(peer, &[1, 2, 3, 4, 5, 6])
            .unwrap(),
        [2, 3, 4, 5]
    );
    // Settling the older records now uses the existing higher cursor.
    receive_batch(
        &dao,
        peer,
        vec![
            text(peer, 1),
            file,
            image,
            text(peer, 4),
            text(peer, 5),
            text(peer, 6),
        ],
        i64::MAX,
    )
    .unwrap();
    assert_eq!(dao.get_paste_data_list(10).unwrap().len(), 4);
    assert_eq!(
        dao.reserve_pull_receipts(peer, &[1, 2, 3, 4, 5, 6])
            .unwrap(),
        [2, 3]
    );
}

fn hashed_text(owner: &str, id: i64, value: &str) -> PasteData {
    let item = create::text(Vec::new(), value.into(), None);
    PasteData {
        id,
        app_instance_id: owner.into(),
        hash: item.hash.clone(),
        size: item.size,
        paste_type: PasteType::TEXT.code,
        paste_appear_item: Some(PasteItem::Text(item)),
        ..PasteData::default()
    }
}

/// Kotlin `releaseRemoteNonFilePaste` runs `markDeleteSameHash` for history pulls too.
#[tokio::test]
async fn history_pull_keeps_only_the_newest_copy_of_repeated_content() {
    let desktop = Device::new("desktop");
    for peer in ["phone", "tablet"] {
        desktop.know_as(peer, 1, Vec::new(), sync_state::CONNECTED, Some(LOOPBACK));
    }
    let dao = paste_dao(&desktop, desktop.database.clone());
    dao.receive_live_paste(
        &PasteData {
            remote: true,
            ..hashed_text("tablet", 3, "shared")
        },
        true,
    )
    .unwrap();
    let tablet_copy = dao.get_latest_loaded_paste_data().unwrap().unwrap().id;

    // The source app tells the copies apart without changing their hash.
    let from = |id: i64, value: &str| PasteData {
        source: Some(format!("app-{id}")),
        ..hashed_text("phone", id, value)
    };
    receive_batch(
        &dao,
        "phone",
        // Out of order: the batch is sorted by remote ID before it is written.
        vec![from(7, "shared"), from(6, "other"), from(5, "shared")],
        i64::MAX,
    )
    .unwrap();

    let ids = |sql: &str| -> Vec<i64> {
        let conn = desktop.database.connection();
        let mut statement = conn.prepare(sql).unwrap();
        statement
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    let rows = dao.get_paste_data_list(10).unwrap();
    let shown: Vec<_> = rows
        .iter()
        .map(|row| (row.source.as_deref().unwrap(), row.hash.clone()))
        .collect();
    let hash = |value: &str| create::text(Vec::new(), value.into(), None).hash;
    assert_eq!(shown, [("app-7", hash("shared")), ("app-6", hash("other"))]);
    let [phone_5] = ids("SELECT id FROM PasteDataEntity WHERE source = 'app-5'")[..] else {
        panic!("the copy from ID 5 was stored once");
    };
    let mut retired = vec![tablet_copy, phone_5];
    retired.sort();
    assert_eq!(
        ids("SELECT id FROM PasteDataEntity WHERE pasteState = -1 ORDER BY id"),
        retired
    );
    assert_eq!(
        ids(&format!(
            "SELECT pasteDataId FROM PasteTaskEntity WHERE taskType = {} ORDER BY pasteDataId",
            crosspaste_storage::task::task_type::DELETE_PASTE_TASK
        )),
        retired
    );
    assert_eq!(dao.pull_after_id("phone").unwrap(), Some(7));
}

#[tokio::test]
async fn invalid_and_oversized_non_file_records_settle_without_history_rows() {
    let desktop = Device::new("desktop");
    let peer = "phone";
    desktop.know_as(peer, 1, Vec::new(), sync_state::CONNECTED, Some(LOOPBACK));
    let dao = paste_dao(&desktop, desktop.database.clone());
    let valid = text(peer, 1);
    let max_bytes = valid.paste_appear_item.as_ref().unwrap().size();
    let oversized = text(peer, 2000);
    let invalid = PasteData {
        id: 2001,
        ..PasteData::default()
    };
    receive_batch(&dao, peer, vec![valid, oversized, invalid], max_bytes).unwrap();
    let rows = dao.get_paste_data_list(10).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].paste_appear_item, text(peer, 1).paste_appear_item);
    assert_eq!(dao.pull_after_id(peer).unwrap(), Some(2001));
}

#[tokio::test]
async fn malformed_file_records_settle_and_valid_files_remain_pending() {
    let desktop = Device::new("desktop");
    let peer = "phone";
    desktop.know_as(peer, 1, Vec::new(), sync_state::CONNECTED, Some(LOOPBACK));
    let dao = paste_dao(&desktop, desktop.database.clone());
    let invalid_file = PasteData {
        paste_type: PasteType::FILE.code,
        ..text(peer, 10)
    };
    let mut invalid_image = file_paste(11, true);
    invalid_image.paste_appear_item = None;
    let mut invalid_attachment = file_paste(12, true).paste_appear_item.unwrap();
    if let PasteItem::Images(files) = &mut invalid_attachment {
        files.relative_path_list.clear();
    }
    let mut mixed = text(peer, 12);
    mixed.paste_collection.paste_items.push(invalid_attachment);
    let mut valid_mixed = text(peer, 15);
    valid_mixed
        .paste_collection
        .paste_items
        .extend(file_paste(15, false).paste_appear_item);
    let mut traversal = file_paste(13, false);
    let Some(PasteItem::Files(files)) = &mut traversal.paste_appear_item else {
        unreachable!()
    };
    files.relative_path_list[0] = "..".into();
    files.file_info_tree_map = [(
        "..".into(),
        FileInfoTree::File {
            size: 3,
            hash: "hash".into(),
        },
    )]
    .into_iter()
    .collect();
    let downloads = receive_batch(
        &dao,
        peer,
        vec![
            invalid_file,
            invalid_image,
            mixed,
            traversal,
            file_paste(14, true),
            valid_mixed,
        ],
        i64::MAX,
    )
    .unwrap();
    assert_eq!(
        downloads
            .downloads
            .iter()
            .map(|(paste, _)| paste.id)
            .collect::<Vec<_>>(),
        [14]
    );
    assert_eq!(dao.pull_after_id(peer).unwrap(), Some(13));
    // Mixed non-file pastes (12, 15) strip un-downloadable file/image companions, store their
    // primary non-file content, and settle their pull receipts so only real file paste 14 stays
    // pending (preventing mixed Office/WPS/iWork pastes from pinning `pull_after_id` forever).
    assert_eq!(
        dao.reserve_pull_receipts(peer, &[10, 11, 12, 13, 14, 15])
            .unwrap(),
        [14]
    );
    let stored = dao.get_paste_data_list(10).unwrap();
    assert_eq!(stored.len(), 2);
    assert!(
        stored
            .iter()
            .all(|paste| paste.paste_collection.paste_items.is_empty()),
        "un-downloadable file/image companions must be stripped on non-file pull"
    );
}

#[tokio::test]
async fn history_downloads_real_file_and_image_chunks_over_plain_and_secure_http() {
    for secure in [false, true] {
        let desktop = Device::new("desktop");
        let phone = Device::new("phone");
        desktop.pair(&phone);
        let source_root = tempfile::tempdir().unwrap();
        let target_root = tempfile::tempdir().unwrap();
        let remote = paste_dao_at(&phone, phone.database.clone(), source_root.path());
        let local = paste_dao_at(&desktop, desktop.database.clone(), target_root.path());
        let destination = tempfile::tempdir().unwrap();
        let output = crosspaste_storage::path::normalize_windows_verbatim_path(
            &destination.path().canonicalize().unwrap(),
        );
        let first: Vec<_> = (0..CHUNK_SIZE - 2).map(|i| (i % 251) as u8).collect();
        let tail: Vec<_> = (0..39).map(|i| 255 - i).collect();
        let mut files = source_paste(
            phone.id(),
            0,
            source_root.path(),
            &[("z.bin", &first), ("a.bin", &tail)],
            false,
        );
        files.source = Some("file.manager".into());
        let nested = source_root.path().join("folder/subfolder");
        fs::create_dir_all(&nested).unwrap();
        fs::write(nested.join("empty.bin"), []).unwrap();
        let Some(PasteItem::Files(item)) = &mut files.paste_appear_item else {
            unreachable!();
        };
        item.relative_path_list.push("folder".into());
        item.file_info_tree_map.insert(
            "folder".into(),
            FileInfoTree::Dir {
                tree: [(
                    "subfolder".into(),
                    FileInfoTree::Dir {
                        tree: [(
                            "empty.bin".into(),
                            FileInfoTree::File {
                                size: 0,
                                hash: "empty".into(),
                            },
                        )]
                        .into_iter()
                        .collect(),
                        size: 0,
                        hash: "subfolder".into(),
                    },
                )]
                .into_iter()
                .collect(),
                size: 0,
                hash: "folder".into(),
            },
        );
        item.count += 1;
        let mut image = source_paste(
            phone.id(),
            0,
            source_root.path(),
            &[("image.png", b"image data")],
            true,
        );
        image.source = Some("missing.icon".into());
        let icon_bytes = b"file manager source icon";
        SourceIcon::new(remote.user_data_path_provider(), phone.id(), "file.manager")
            .unwrap()
            .store(icon_bytes)
            .unwrap();
        let cached =
            SourceIcon::new(local.user_data_path_provider(), phone.id(), "file.manager").unwrap();
        let file_id = remote.create_paste_data(&files, None).unwrap();
        let image_id = remote.create_paste_data(&image, None).unwrap();
        assert!(file_id < image_id);
        let phone_manager = phone.sync_manager();
        phone.know(&desktop, 1, Vec::new(), sync_state::DISCONNECTED, None);
        phone_manager.start();
        wait_until(|| phone_manager.get_sync_handler(desktop.id()).is_some()).await;
        let missing_requests = Arc::new(AtomicUsize::new(0));
        let server = phone
            .serve_routes(
                phone_manager.clone(),
                pull_routing(Arc::new(PullRouting::new(
                    phone.id().into(),
                    remote,
                    phone_manager.clone(),
                    PasteSyncConfig::default(),
                )))
                .layer(axum::middleware::from_fn({
                    let missing_requests = missing_requests.clone();
                    move |request: axum::extract::Request, next: axum::middleware::Next| {
                        let missing_requests = missing_requests.clone();
                        async move {
                            let absent = request.uri().path() == "/pull/icon/missing.icon";
                            let response = next.run(request).await;
                            if absent {
                                assert_eq!(response.status(), StatusCode::BAD_REQUEST);
                                missing_requests.fetch_add(1, Ordering::Relaxed);
                            }
                            response
                        }
                    }
                })),
            )
            .await;
        let manager = desktop.sync_manager();
        connect_to(&desktop, &phone, server.port, &manager).await;
        let pull = PastePullService::new(
            local.clone(),
            PullClientApi::new(
                Arc::new(PasteClient::new(
                    desktop.id().into(),
                    desktop.secure_store.clone(),
                )),
                secure,
            ),
            manager.clone(),
            &{
                let mut cfg = AppConfig::default();
                cfg.sync.max_backup_file_size_mib = 1;
                cfg.sync.large_file_destination_path = destination.path().to_str().unwrap().into();
                cfg
            },
        );
        for _ in 0..2 {
            pull.pull_device(phone.id()).await;
            assert_eq!(local.pull_after_id(phone.id()).unwrap(), Some(image_id));
            assert!(
                local
                    .reserve_pull_receipts(phone.id(), &[file_id, image_id])
                    .unwrap()
                    .is_empty()
            );
            let rows = local.get_paste_data_list(10).unwrap();
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[0].paste_type(), PasteType::IMAGE);
            assert_landed(&local, &rows[0], &[b"image data"]);
            let paths = get_file_paths(
                rows[1].paste_appear_item.as_ref().unwrap(),
                local.user_data_path_provider(),
            );
            assert_eq!(paths.len(), 3);
            // Only the received files land in the destination, under their own names.
            assert_eq!(
                paths,
                [
                    output.join("z.bin"),
                    output.join("a.bin"),
                    output.join("folder")
                ]
            );
            let mut entries: Vec<_> = fs::read_dir(&output)
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect();
            entries.sort();
            assert_eq!(entries, ["a.bin", "folder", "z.bin"]);
            assert_eq!(fs::read(&paths[0]).unwrap(), first);
            assert_eq!(fs::read(&paths[1]).unwrap(), tail);
            assert!(
                fs::read(paths[2].join("subfolder/empty.bin"))
                    .unwrap()
                    .is_empty()
            );
        }
        let row = local.get_paste_data_list(10).unwrap().pop().unwrap();
        let paths = get_file_paths(
            row.paste_appear_item.as_ref().unwrap(),
            local.user_data_path_provider(),
        );
        local.mark_delete_paste_data(row.id).unwrap();
        local.delete_paste_data(row.id).unwrap();
        assert!(local.get_no_delete_paste_data(row.id).unwrap().is_none());
        assert_eq!(fs::read(&paths[0]).unwrap(), first);
        assert_eq!(fs::read(&paths[1]).unwrap(), tail);
        assert!(paths[2].join("subfolder/empty.bin").is_file());
        wait_until(|| cached.is_cached().unwrap()).await;
        wait_until(|| missing_requests.load(Ordering::Relaxed) == 1).await;
        assert_eq!(cached.read().unwrap(), icon_bytes);
        assert!(
            !SourceIcon::new(local.user_data_path_provider(), phone.id(), "missing.icon")
                .unwrap()
                .is_cached()
                .unwrap()
        );
        pull.stop_downloads().await;
        manager.stop();
        phone_manager.stop();
    }
}

#[tokio::test]
async fn external_pull_rejects_nested_replacement_before_write_or_finalization() {
    for replace_after_write in [false, true] {
        let desktop = Device::new("desktop");
        let phone = Device::new("phone");
        desktop.know_as(phone.id(), 1, Vec::new(), sync_state::DISCONNECTED, None);
        let temp = tempfile::tempdir().unwrap();
        let base = crosspaste_storage::path::normalize_windows_verbatim_path(
            &temp.path().canonicalize().unwrap(),
        );
        let external = base.join("external");
        fs::create_dir(&external).unwrap();
        let dao = paste_dao_at(&desktop, desktop.database.clone(), &base.join("managed"));
        let mut ext_cfg = AppConfig::default();
        ext_cfg.sync.max_backup_file_size_mib = 0;
        ext_cfg.sync.large_file_destination_path = external.to_str().unwrap().into();
        let destination = FileReceiveDestination::new(&ext_cfg);
        let original = vec![17; CHUNK_SIZE];
        let mut paste = source_paste(
            phone.id(),
            25,
            &base,
            &[("report.bin", &original), ("tail.bin", &[18])],
            false,
        );
        paste.remote = true;
        let Some(PasteItem::Files(files)) = &mut paste.paste_appear_item else {
            unreachable!();
        };
        let report = files.file_info_tree_map.shift_remove("report.bin").unwrap();
        files.relative_path_list[0] = "folder".into();
        files.file_info_tree_map.insert(
            "folder".into(),
            FileInfoTree::Dir {
                tree: [("report.bin".into(), report)].into_iter().collect(),
                size: CHUNK_SIZE as i64,
                hash: "folder".into(),
            },
        );
        let path = external.join("folder/report.bin");
        let parked = external.join("parked-slot");
        let replacement = vec![91; CHUNK_SIZE];
        let server = crate::sync::test_support::serve(Router::new().route(
            FILE_PULL_PATH,
            post({
                let (path, original, replacement) = (
                    path.clone(),
                    Arc::new(original),
                    Arc::new(replacement.clone()),
                );
                move |Json(request): Json<PullFileRequest>| {
                    let (path, parked, original, replacement) = (
                        path.clone(),
                        parked.clone(),
                        original.clone(),
                        replacement.clone(),
                    );
                    async move {
                        assert_eq!(request.id, 25);
                        if request.chunk_index == i32::from(replace_after_write) {
                            if replace_after_write {
                                wait_until(|| {
                                    fs::read(&path).is_ok_and(|bytes| bytes == **original)
                                })
                                .await;
                            }
                            fs::rename(&path, &parked).unwrap();
                            fs::write(&path, replacement.as_slice()).unwrap();
                        }
                        let bytes = match request.chunk_index {
                            0 => original.to_vec(),
                            1 => vec![18],
                            index => panic!("unexpected chunk {index}"),
                        };
                        ([(header::CONTENT_TYPE, "application/octet-stream")], bytes)
                    }
                }
            }),
        ))
        .await;
        let client = PullClientApi::new(
            Arc::new(PasteClient::new(
                desktop.id().into(),
                desktop.secure_store.clone(),
            )),
            false,
        );
        let pull = FilePullService::new(dao.clone(), destination);
        let claim = pull.claim_live(paste).await.unwrap().unwrap();
        let source = FileSource::Http {
            client: Arc::new(client),
            address: HostAndPort::new(LOOPBACK, server.port),
        };
        let error = pull.download_claimed(&source, claim).await.unwrap_err();
        assert_eq!(error, "received file was replaced after allocation");
        assert_eq!(fs::read(&path).unwrap(), replacement);
        assert!(!external.join("tail.bin").exists());
        assert!(dao.get_paste_data_list(10).unwrap().is_empty());
        assert_eq!(dao.reserve_pull_receipts(phone.id(), &[25]).unwrap(), [25]);
    }
}

#[tokio::test]
async fn failed_downloads_and_failed_commit_leave_a_retryable_receipt() {
    let desktop = Device::new("desktop");
    let phone = Device::new("phone");
    let target_root = tempfile::tempdir().unwrap();
    let local = paste_dao_at(&desktop, desktop.database.clone(), target_root.path());
    let metadata = file_paste(5, false);
    let mode = Arc::new(AtomicUsize::new(0));
    let chunk_started = Arc::new(Notify::new());
    let id_queries = Arc::new(AtomicUsize::new(0));
    let routes = Router::new()
        .route(
            "/pull/pasteBatchById",
            get({
                let id_queries = id_queries.clone();
                move || {
                    id_queries.fetch_add(1, Ordering::Relaxed);
                    let paste = metadata.clone();
                    async move { success_json(vec![paste]) }
                }
            }),
        )
        .route(
            FILE_PULL_PATH,
            post({
                let mode = mode.clone();
                let local = local.clone();
                let chunk_started = chunk_started.clone();
                move |Json(request): Json<PullFileRequest>| {
                    let mode = mode.load(Ordering::Relaxed);
                    let local = local.clone();
                    let chunk_started = chunk_started.clone();
                    async move {
                        assert_eq!(
                            request,
                            PullFileRequest {
                                id: 5,
                                chunk_index: 0
                            }
                        );
                        let body = match mode {
                            0 => Body::from("12"),
                            1 => Body::from("1234"),
                            2 => Body::from_stream(futures_util::stream::iter([
                                Ok(axum::body::Bytes::from_static(b"1")),
                                Err(std::io::Error::from(std::io::ErrorKind::ConnectionReset)),
                            ])),
                            4 => {
                                // Remove a preallocated slot before the valid body arrives.
                                let row = local.get_paste_data_list(1).unwrap().pop().unwrap();
                                assert_eq!(row.paste_state, paste_state::LOADING);
                                let item = row.paste_appear_item.as_ref().unwrap();
                                let path = get_file_paths(item, local.user_data_path_provider())
                                    .pop()
                                    .unwrap();
                                fs::remove_file(path).unwrap();
                                Body::from("123")
                            }
                            5 => {
                                chunk_started.notify_one();
                                std::future::pending().await
                            }
                            _ => Body::from("123"),
                        };
                        (
                            [(axum::http::header::CONTENT_TYPE, "application/octet-stream")],
                            body,
                        )
                    }
                }
            }),
        );
    let phone_manager = phone.sync_manager();
    let server = phone
        .serve_routes(phone_manager.clone(), routes.clone())
        .await;
    desktop.pair(&phone);
    let manager = desktop.sync_manager();
    connect_to(&desktop, &phone, server.port, &manager).await;
    let pull = service(&desktop, local.clone(), manager.clone(), false);
    desktop
        .database
        .connection()
        .execute_batch(
            "CREATE TRIGGER fail_file_settlement BEFORE INSERT ON PasteRemoteCursorEntity
         BEGIN SELECT RAISE(ABORT, 'injected failure'); END;",
        )
        .unwrap();
    for failure in 0..=4 {
        mode.store(failure, Ordering::Relaxed);
        pull.pull_device(phone.id()).await;
        assert_eq!(local.pull_after_id(phone.id()).unwrap(), Some(0));
        assert_eq!(local.reserve_pull_receipts(phone.id(), &[5]).unwrap(), [5]);
        assert!(local.get_paste_data_list(10).unwrap().is_empty());
    }
    mode.store(5, Ordering::Relaxed);
    let work = {
        let pull = pull.clone();
        let peer = phone.id().to_owned();
        tokio::spawn(async move { pull.pull_device(&peer).await })
    };
    tokio::time::timeout(std::time::Duration::from_secs(3), chunk_started.notified())
        .await
        .unwrap();
    let row = local.get_paste_data_list(1).unwrap().pop().unwrap();
    assert_eq!(row.paste_state, paste_state::LOADING);
    let directories = file_receive_directories(&row, local.user_data_path_provider());
    assert!(directories.iter().all(|path| path.exists()));
    work.abort();
    assert!(work.await.unwrap_err().is_cancelled());
    wait_until(|| local.get_paste_data_list(10).unwrap().is_empty()).await;
    assert!(directories.iter().all(|path| !path.exists()));
    assert_eq!(local.reserve_pull_receipts(phone.id(), &[5]).unwrap(), [5]);

    desktop
        .database
        .connection()
        .execute_batch("DROP TRIGGER fail_file_settlement")
        .unwrap();
    drop(server);
    let handler = manager.get_sync_handler(phone.id()).unwrap();
    handler.force_resolve();
    wait_until(|| desktop.state_of(phone.id()) == sync_state::DISCONNECTED).await;
    let mut trigger = PastePullTrigger::new(manager.clone(), pull, true);
    trigger.start();
    mode.store(6, Ordering::Relaxed);
    let server = phone.serve_routes(phone_manager, routes).await;
    desktop.know(
        &phone,
        server.port,
        vec![host(LOOPBACK, 2)],
        sync_state::DISCONNECTED,
        None,
    );
    handler.force_resolve();
    wait_until(|| local.pull_after_id(phone.id()).unwrap() == Some(5)).await;
    let rows = local.get_paste_data_list(10).unwrap();
    assert_eq!(rows.len(), 1);
    assert_landed(&local, &rows[0], &[b"123"]);
    assert!(id_queries.load(Ordering::Relaxed) >= 7);
    trigger.stop().await;
    manager.stop();
}

#[tokio::test]
async fn restart_discards_partial_files_and_push_and_pull_share_the_receipt_claim() {
    check_interrupted_file_pull_recovery(false).await;
}

#[tokio::test]
async fn restart_releases_file_pull_when_external_destination_disappears() {
    check_interrupted_file_pull_recovery(true).await;
}

async fn check_interrupted_file_pull_recovery(destination_disappears: bool) {
    let dir = tempfile::tempdir().unwrap();
    let database_path = dir.path().join("pull.db");
    let external = tempfile::tempdir().unwrap();
    let base = crosspaste_storage::path::normalize_windows_verbatim_path(
        &external.path().canonicalize().unwrap(),
    );
    let configured = base.join("configured");
    let downloads = base.join("Downloads");
    let detached = base.join("detached");
    fs::create_dir(&configured).unwrap();
    let mut config = AppConfig::default();
    config.sync.max_backup_file_size_mib = 0;
    config.sync.large_file_destination_path = configured.to_str().unwrap().into();
    let desktop = Device::new("desktop");
    let phone = Device::new("phone");
    let peer = phone.id();
    let database = Arc::new(Database::open(&database_path).unwrap());
    SqlSyncRuntimeInfoDao::new(database.clone())
        .insert_or_update_sync_info(
            &phone.sync_info_factory.create_sync_info(Vec::new()).await,
            None,
        )
        .unwrap();
    let dao = paste_dao_at(&desktop, database.clone(), dir.path());
    let paths = Arc::new(UserDataPathProvider::new(dir.path().into()));
    let identity = desktop.secure_store.secure_key_pair().clone();
    let sessions = PushSessionManager::new(
        dao.clone(),
        paths.clone(),
        identity.clone(),
        &AppConfig::default(),
    );
    let source = PasteData {
        app_instance_id: peer.into(),
        remote: true,
        ..file_paste(12, false)
    };
    let mut interrupted = source.clone();
    assert!(matches!(
        dao.prepare_live_file_pull(&mut interrupted).unwrap(),
        crosspaste_storage::paste::FileReceivePrepare::Prepared {
            receipt_bound: true
        }
    ));
    assert_eq!(dao.pull_after_id(peer).unwrap(), None);
    assert!(sessions.prepare(source.clone()).is_err());
    assert!(dao.reserve_pull_receipts(peer, &[12]).unwrap().is_empty());
    let destination = FileReceiveDestination::new(&config).with_downloads(downloads.clone());
    let mut directories = Vec::new();
    let layout = crate::sync::files_index::FilesIndex::prepare_with_destination(
        &destination,
        &mut interrupted,
        &dao,
        ExternalReceiveKind::Pull,
        &mut directories,
    )
    .unwrap();
    assert_eq!(directories, file_receive_directories(&interrupted, &paths));
    assert!(
        directories
            .iter()
            .all(|directory| paths.contains(directory))
    );
    assert_eq!(layout.chunks.len(), 1);
    let item = interrupted.paste_appear_item.as_ref().unwrap();
    let partial = get_file_paths(item, &paths).pop().unwrap();
    // Like Kotlin, the file lands directly in the destination.
    assert_eq!(partial.parent().unwrap(), configured);
    fs::write(&partial, [1]).unwrap();
    let unrelated = configured.join("keep.txt");
    fs::write(&unrelated, b"unrelated").unwrap();
    assert!(dao.get_loaded_paste_data(interrupted.id).unwrap().is_none());
    drop(sessions);
    drop(dao);
    drop(database);
    if destination_disappears {
        fs::rename(&configured, &detached).unwrap();
    }

    let dao = paste_dao_at(
        &desktop,
        Arc::new(Database::open(&database_path).unwrap()),
        dir.path(),
    );
    let sessions = PushSessionManager::new(dao.clone(), paths, identity, &AppConfig::default());
    sessions.recover_interrupted().unwrap();
    assert!(!partial.exists());
    let unrelated = if destination_disappears {
        assert_eq!(
            fs::read(detached.join(partial.strip_prefix(&configured).unwrap())).unwrap(),
            [1]
        );
        detached.join(unrelated.strip_prefix(&configured).unwrap())
    } else {
        unrelated
    };
    assert_eq!(fs::read(unrelated).unwrap(), b"unrelated");
    assert!(directories.iter().all(|directory| !directory.exists()));
    assert!(dao.get_paste_data_list(10).unwrap().is_empty());
    assert_eq!(dao.pull_after_id(peer).unwrap(), Some(0));
    assert_eq!(dao.reserve_pull_receipts(peer, &[12]).unwrap(), [12]);

    let next = PasteData {
        id: 13,
        ..source.clone()
    };
    assert_eq!(dao.reserve_pull_receipts(peer, &[13]).unwrap(), [13]);
    let push = sessions.prepare(next.clone()).unwrap();
    assert!(!dao.prepare_file_pull(&mut next.clone()).unwrap());
    sessions
        .upload_chunk(push.paste_id, peer, &push.session_token, 0, b"123")
        .unwrap();
    assert!(!dao.prepare_file_pull(&mut next.clone()).unwrap());
    assert_eq!(dao.pull_after_id(peer).unwrap(), Some(11));

    let server = crate::sync::test_support::serve(Router::new().route(
        FILE_PULL_PATH,
        post(|Json(request): Json<PullFileRequest>| async move {
            assert_eq!(
                request,
                PullFileRequest {
                    id: 12,
                    chunk_index: 0
                }
            );
            (
                [(axum::http::header::CONTENT_TYPE, "application/octet-stream")],
                "456",
            )
        }),
    ))
    .await;
    let client = PullClientApi::new(
        Arc::new(PasteClient::new(
            desktop.id().into(),
            desktop.secure_store.clone(),
        )),
        false,
    );
    let http = FileSource::Http {
        client: Arc::new(client),
        address: HostAndPort::new(LOOPBACK, server.port),
    };
    let source = PasteData {
        hash: "different paste".into(),
        ..source
    };
    let mutex = StripedMutex::default();
    let unavailable = base.join("unavailable");
    let blocked_downloads = base.join("downloads-file");
    fs::write(&blocked_downloads, b"not a directory").unwrap();
    let mut unavail_cfg = AppConfig::default();
    unavail_cfg.sync.max_backup_file_size_mib = 0;
    unavail_cfg.sync.large_file_destination_path = unavailable.to_str().unwrap().into();
    let unavailable_destination =
        FileReceiveDestination::new(&unavail_cfg).with_downloads(blocked_downloads);
    assert!(
        FilePullService::new(dao.clone(), unavailable_destination)
            .download(
                &http,
                source.clone(),
                Arc::new(mutex.lock_owned(peer).await)
            )
            .await
            .is_err()
    );
    assert!(!unavailable.exists());
    assert_eq!(dao.pull_after_id(peer).unwrap(), Some(11));
    assert_eq!(dao.reserve_pull_receipts(peer, &[12]).unwrap(), [12]);
    let pull = FilePullService::new(dao.clone(), destination);
    if destination_disappears {
        let claimed = pull.claim_live(source).await.unwrap().unwrap();
        pull.download_claimed(&http, claimed).await.unwrap();
        assert!(!configured.exists());
    } else {
        pull.download(&http, source, Arc::new(mutex.lock_owned(peer).await))
            .await
            .unwrap();
    }
    let rows = dao.get_paste_data_list(10).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].paste_state, paste_state::LOADED);
    let paths = get_file_paths(
        rows[0].paste_appear_item.as_ref().unwrap(),
        dao.user_data_path_provider(),
    );
    if destination_disappears {
        assert_eq!(paths[0].parent().unwrap(), downloads);
    } else {
        // Recovery removed the partial file, so the retry reuses its name.
        assert_eq!(paths[0], partial);
    }
    assert_eq!(fs::read(&paths[0]).unwrap(), b"456");
    assert_eq!(dao.pull_after_id(peer).unwrap(), Some(13));
    assert!(
        dao.reserve_pull_receipts(peer, &[12, 13])
            .unwrap()
            .is_empty()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn live_file_pull_enqueues_completed_file_and_skips_failed_or_invalid() {
    use std::time::Duration;

    use crosspaste_platform::pasteboard::{PasteboardContents, Representation};

    let desktop = Device::new("desktop");
    let phone = Device::new("phone");
    desktop.pair(&phone);
    let local_storage = tempfile::tempdir().unwrap();
    let remote_storage = tempfile::tempdir().unwrap();
    let local = paste_dao_at(&desktop, desktop.database.clone(), local_storage.path());
    let remote = paste_dao_at(&phone, phone.database.clone(), remote_storage.path());

    let mut remote_paste = source_paste(
        phone.id(),
        1,
        remote_storage.path(),
        &[("live.txt", b"live pulled bytes")],
        false,
    );
    let remote_id = remote
        .create_paste_data(&remote_paste, Some(paste_state::LOADED))
        .unwrap();
    remote_paste.id = remote_id;

    phone.know_as(desktop.id(), 1, Vec::new(), sync_state::DISCONNECTED, None);
    let phone_manager = phone.sync_manager();
    phone_manager.start();
    wait_until(|| phone_manager.get_sync_handler(desktop.id()).is_some()).await;
    let _server = phone
        .serve_routes(
            phone_manager.clone(),
            pull_routing(Arc::new(PullRouting::new(
                phone.id().into(),
                remote.clone(),
                phone_manager.clone(),
                PasteSyncConfig::default(),
            ))),
        )
        .await;

    desktop.know_as(
        phone.id(),
        _server.port,
        Vec::new(),
        sync_state::CONNECTED,
        Some(LOOPBACK),
    );
    let desktop_manager = desktop.sync_manager();
    desktop_manager.start();
    wait_until(|| desktop_manager.get_sync_handler(phone.id()).is_some()).await;

    let (pasteboard, writes) = crate::paste::pasteboard_service::recording_pasteboard_service(
        Arc::new(UserDataPathProvider::new(local_storage.path().into())),
    );
    pasteboard.start();

    let client = Arc::new(PasteClient::new(
        desktop.id().into(),
        desktop.secure_store.clone(),
    ));
    let pull = Arc::new(
        PastePullService::new(
            local.clone(),
            PullClientApi::new(client, false),
            desktop_manager.clone(),
            &AppConfig::default(),
        )
        .with_pasteboard(pasteboard.clone()),
    );

    // 1. Live file pull downloads and enqueues the landed file path to the clipboard.
    let mut live_paste = remote_paste.clone();
    live_paste.remote = true;
    pull.receive_live_file(live_paste).await.unwrap();
    for _ in 0..50 {
        if !writes.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let rows = local.get_paste_data_list(10).unwrap();
    assert_eq!(rows.len(), 1);
    let landed_paths = get_file_paths(
        rows[0].paste_appear_item.as_ref().unwrap(),
        local.user_data_path_provider(),
    );
    assert_eq!(fs::read(&landed_paths[0]).unwrap(), b"live pulled bytes");
    assert_eq!(
        *writes.lock().unwrap(),
        vec![(
            PasteboardContents {
                representations: vec![Representation::Files(landed_paths)],
            },
            true,
        )]
    );

    // 2. A live file pull whose download fails (missing remote ID) does not enqueue.
    let mut missing = remote_paste.clone();
    missing.id = remote_id + 999;
    missing.remote = true;
    pull.receive_live_file(missing).await.unwrap();
    pull.stop_downloads().await;

    // 3. Invalid live file metadata (empty content) is discarded and does not enqueue.
    let invalid = PasteData {
        id: remote_id + 1000,
        app_instance_id: phone.id().into(),
        paste_type: PasteType::FILE.code,
        paste_appear_item: None,
        remote: true,
        ..PasteData::default()
    };
    pull.receive_live_file(invalid).await.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(writes.lock().unwrap().len(), 1);

    pasteboard.stop();
    desktop_manager.stop();
    phone_manager.stop();
}

#[tokio::test(flavor = "multi_thread")]
async fn history_pull_writes_only_newest_paste_when_enabled_and_pulls_non_file_icons() {
    use std::time::Duration;

    use axum::http::header;
    use axum::routing::get;
    use crosspaste_core::paste::{PasteItem, PasteType, create, paste_state};
    use crosspaste_platform::pasteboard::{PasteboardContents, Representation};
    use crosspaste_storage::paste::SourceIcon;

    use crate::paste::pasteboard_service::recording_pasteboard_service;

    let make_text = |id: i64, value: &str| {
        let item = PasteItem::Text(create::text(
            vec!["Unicode String".into()],
            value.into(),
            None,
        ));
        PasteData {
            id,
            app_instance_id: "phone".into(),
            paste_type: PasteType::TEXT.code,
            size: item.size(),
            hash: item.hash().into(),
            paste_appear_item: Some(item),
            paste_state: paste_state::LOADED,
            remote: true,
            ..PasteData::default()
        }
    };

    for write_clipboard in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        let desktop = Device::new("desktop");
        let phone = Device::new("phone");
        desktop.pair(&phone);

        let mut older = make_text(10, "older");
        older.source = Some("Notes".into());
        let mut newer = make_text(11, "newest");
        newer.source = Some("Safari".into());
        let batch = vec![older, newer];

        let peer_manager = phone.sync_manager();
        let peer = phone
            .serve_routes(
                peer_manager.clone(),
                Router::new()
                    .route(
                        "/pull/pasteBatchById",
                        get(move || {
                            let batch = batch.clone();
                            async move { axum::Json(batch) }
                        }),
                    )
                    .route(
                        "/pull/icon/Notes",
                        get(|| async {
                            (
                                [(header::CONTENT_TYPE, "application/octet-stream")],
                                "notes-icon",
                            )
                        }),
                    )
                    .route(
                        "/pull/icon/Safari",
                        get(|| async {
                            (
                                [(header::CONTENT_TYPE, "application/octet-stream")],
                                "safari-icon",
                            )
                        }),
                    ),
            )
            .await;

        desktop.know(
            &phone,
            peer.port,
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
        let (pasteboard, writes) = recording_pasteboard_service(storage.clone());
        pasteboard.start();

        let client = Arc::new(PasteClient::new(
            desktop.id().into(),
            desktop.secure_store.clone(),
        ));
        let mut config = AppConfig::default();
        config.sync.enable_auto_pull_write_clipboard = write_clipboard;
        let pull = PastePullService::new(
            dao.clone(),
            PullClientApi::new(client, false),
            manager.clone(),
            &config,
        )
        .with_pasteboard(pasteboard.clone());

        // Establish cursor at 9 so 10 and 11 are pulled.
        let baseline = make_text(9, "baseline");
        dao.receive_live_paste(&baseline, true).unwrap();

        pull.pull_device("phone").await;

        let notes_icon = SourceIcon::new(&storage, "phone", "Notes").unwrap();
        let safari_icon = SourceIcon::new(&storage, "phone", "Safari").unwrap();
        wait_until(|| {
            notes_icon.is_cached().unwrap_or(false) && safari_icon.is_cached().unwrap_or(false)
        })
        .await;
        assert_eq!(notes_icon.read().unwrap(), b"notes-icon");
        assert_eq!(safari_icon.read().unwrap(), b"safari-icon");

        if write_clipboard {
            wait_until(|| !writes.lock().unwrap().is_empty()).await;
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert_eq!(
                *writes.lock().unwrap(),
                vec![(
                    PasteboardContents {
                        representations: vec![Representation::Text("newest".into())],
                    },
                    true,
                )]
            );
        } else {
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert!(writes.lock().unwrap().is_empty());
        }

        pull.stop_downloads().await;
        pasteboard.stop();
        manager.stop();
        peer_manager.stop();
    }
}
