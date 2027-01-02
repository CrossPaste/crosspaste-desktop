use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::body::{Body, to_bytes};
use axum::middleware;
use crosspaste_core::net::fail::FailResponse;
use crosspaste_core::paste::{FileInfoTree, PasteItem, PasteType, create, paste_state};
use crosspaste_storage::paste::files::get_file_paths;
use crosspaste_storage::paste::{SourceIcon, SqlPasteTagDao};
use crosspaste_storage::path::UserDataPathProvider;
use crosspaste_storage::sync::{SyncRuntimeInfo, sync_state};
use tower::ServiceExt;

use super::*;
use crate::config::PasteSyncConfig;
use crate::net::HostAndPort;
use crate::net::client_api::pull::PullClientApi;
use crate::net::paste_client::{
    DEFAULT_TIMEOUT, HEADER_APP_INSTANCE_ID, HEADER_SECURE, HEADER_TARGET_APP_INSTANCE_ID,
    PasteClient, Target,
};
use crate::routing::pull::{PullRouting, pull_routing};
use crate::sync::files_index::CHUNK_SIZE;
use crate::sync::paste_pull_service::PastePullService;
use crate::sync::paste_pull_trigger::PastePullTrigger;
use crate::sync::paste_receive::bind_peer;
use crate::sync::test_support::{Device, LOOPBACK, host, wait_until};

fn dao(device: &Device) -> Arc<SqlPasteDao> {
    Arc::new(SqlPasteDao::new(
        device.app_info.clone(),
        device.database.clone(),
        Arc::new(UserDataPathProvider::new("unused".into())),
    ))
}

fn live_routes(
    device: &Device,
    manager: Arc<SyncManager>,
    store: Arc<SqlPasteDao>,
    limit: i64,
) -> Router {
    let mut config = crate::config::AppConfig::default();
    config.sync.max_non_file_paste_size_mib = limit;
    let paths = Arc::new(UserDataPathProvider::new("unused".into()));
    let sessions = Arc::new(PushSessionManager::new(
        store.clone(),
        paths,
        device.secure_store.secure_key_pair().clone(),
        &config,
    ));
    let (paste_sync, _) = PasteSyncService::new(
        device.id().into(),
        store.clone(),
        device.dao.clone(),
        Arc::new(PasteClient::new(
            device.id().into(),
            device.secure_store.clone(),
        )),
        Arc::default(),
        &config,
    );
    paste_routing(Arc::new(
        PasteRouting::new(device.id().into(), manager, store, limit, sessions)
            .with_paste_sync(Arc::new(paste_sync)),
    ))
}

fn text(id: i64, value: &str) -> PasteData {
    let item = create::text(Vec::new(), value.into(), None);
    PasteData {
        id,
        app_instance_id: "claimed-id".into(),
        hash: item.hash.clone(),
        size: item.size,
        paste_type: PasteType::TEXT.code,
        paste_appear_item: Some(PasteItem::Text(item)),
        ..PasteData::default()
    }
}

fn file() -> PasteData {
    let item = create::files(
        Vec::new(),
        None,
        vec!["file.txt".into()],
        [(
            "file.txt".into(),
            FileInfoTree::File {
                size: 5,
                hash: "hash".into(),
            },
        )]
        .into_iter()
        .collect(),
        None,
    );
    PasteData {
        id: 10,
        paste_type: PasteType::FILE.code,
        paste_appear_item: Some(PasteItem::Files(item)),
        ..PasteData::default()
    }
}

#[tokio::test]
async fn live_file_notifications_acknowledge_the_claim_and_retry_without_history_pull() {
    use StandardErrorCode as Code;
    use axum::middleware::Next;
    use crosspaste_core::dto::pull::FILE_PULL_PATH;
    use tokio::sync::{Notify, Semaphore};

    use crate::net::client_api::push::PushClientApi;
    use crate::sync::file_push_service::{FilePushService, FileSendOutcome};

    for secure in [false, true] {
        let desktop = Device::new("desktop");
        let sender = Device::new("sender");
        desktop.pair(&sender);
        let remote_root = tempfile::tempdir().unwrap();
        let local_root = tempfile::tempdir().unwrap();
        let destination = tempfile::tempdir().unwrap();
        let output = crosspaste_storage::path::normalize_windows_verbatim_path(
            &destination.path().canonicalize().unwrap(),
        );
        let remote = Arc::new(SqlPasteDao::new(
            sender.app_info.clone(),
            sender.database.clone(),
            Arc::new(UserDataPathProvider::new(remote_root.path().into())),
        ));
        let paths = Arc::new(UserDataPathProvider::new(local_root.path().into()));
        let local = Arc::new(SqlPasteDao::new(
            desktop.app_info.clone(),
            desktop.database.clone(),
            paths.clone(),
        ));
        // An upgraded peer with older history and no cursor can recover an explicitly announced file.
        local
            .create_paste_data(
                &PasteData {
                    app_instance_id: sender.id().into(),
                    remote: true,
                    ..text(0, "old history")
                },
                Some(paste_state::LOADED),
            )
            .unwrap();
        sender.know(&desktop, 1, Vec::new(), sync_state::DISCONNECTED, None);
        let sender_manager = sender.sync_manager();
        sender_manager.start();
        wait_until(|| sender_manager.get_sync_handler(desktop.id()).is_some()).await;
        let stalled = Arc::new(Notify::new());
        let gate = Arc::new(Semaphore::new(0));
        let chunks = Arc::new(AtomicUsize::new(0));
        let remote_server = sender
            .serve_routes(
                sender_manager.clone(),
                pull_routing(Arc::new(PullRouting::new(
                    sender.id().into(),
                    remote.clone(),
                    sender_manager.clone(),
                    PasteSyncConfig::default(),
                )))
                .layer(middleware::from_fn({
                    let (stalled, gate, chunks) = (stalled.clone(), gate.clone(), chunks.clone());
                    move |request: Request, next: Next| {
                        let (stalled, gate, chunks) =
                            (stalled.clone(), gate.clone(), chunks.clone());
                        async move {
                            if request.uri().path() != FILE_PULL_PATH {
                                return next.run(request).await;
                            }
                            assert_eq!(request.headers().contains_key(HEADER_SECURE), secure);
                            if chunks.fetch_add(1, Ordering::Relaxed) == 0 {
                                stalled.notify_one();
                                gate.acquire().await.unwrap().forget();
                                return fail_response(Code::NOT_FOUND_FILES_INDEX);
                            }
                            next.run(request).await
                        }
                    }
                })),
            )
            .await;
        desktop.know(
            &sender,
            remote_server.port,
            vec![host(LOOPBACK, 1)],
            sync_state::DISCONNECTED,
            None,
        );
        let manager = desktop.sync_manager();
        manager.start();
        wait_until(|| desktop.state_of(sender.id()) == sync_state::CONNECTED).await;
        let pull = Arc::new(PastePullService::new(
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
                let mut cfg = crate::config::AppConfig::default();
                cfg.sync.max_backup_file_size_mib = 1;
                cfg.sync.large_file_destination_path = destination.path().to_str().unwrap().into();
                cfg
            },
        ));
        let sessions = Arc::new(PushSessionManager::new(
            local.clone(),
            paths,
            desktop.secure_store.secure_key_pair().clone(),
            &crate::config::AppConfig::default(),
        ));
        let server = desktop
            .serve_routes(
                manager.clone(),
                paste_routing(Arc::new(
                    PasteRouting::new(
                        desktop.id().into(),
                        manager.clone(),
                        local.clone(),
                        8,
                        sessions.clone(),
                    )
                    .with_file_pull(pull.clone()),
                )),
            )
            .await;
        let client = Arc::new(PasteClient::new(
            sender.id().into(),
            sender.secure_store.clone(),
        ));
        let url = HostAndPort::new(LOOPBACK, server.port).url("sync/paste");
        let notify = |paste| {
            client.post(
                paste,
                Some(Target {
                    app_instance_id: desktop.id(),
                    secure,
                }),
                &url,
                DEFAULT_TIMEOUT,
            )
        };
        let first = vec![19; CHUNK_SIZE - 2];
        let tail = b"tail";
        remote
            .create_paste_data(
                &PasteData {
                    app_instance_id: sender.id().into(),
                    ..text(0, "old history")
                },
                Some(paste_state::LOADED),
            )
            .unwrap();
        let make_paste = |entries: &[(&str, &[u8])], image: bool| {
            for (name, data) in entries {
                fs::write(remote_root.path().join(name), data).unwrap();
            }
            let item = create::files(
                Vec::new(),
                Some(remote_root.path().to_str().unwrap().into()),
                entries.iter().map(|(name, _)| (*name).into()).collect(),
                entries
                    .iter()
                    .map(|(name, data)| {
                        (
                            (*name).into(),
                            FileInfoTree::File {
                                size: data.len() as i64,
                                hash: (*name).into(),
                            },
                        )
                    })
                    .collect(),
                image.then(|| {
                    let mut extra = serde_json::Map::new();
                    extra.insert(
                        crosspaste_core::paste::properties::SYNC_TO_DOWNLOAD.into(),
                        true.into(),
                    );
                    extra
                }),
            );
            let mut paste = PasteData {
                app_instance_id: sender.id().into(),
                source: image.then(|| "image.editor".into()),
                size: item.size,
                hash: item.hash.clone(),
                paste_type: if image {
                    PasteType::IMAGE
                } else {
                    PasteType::FILE
                }
                .code,
                paste_appear_item: Some(if image {
                    PasteItem::Images(item)
                } else {
                    PasteItem::Files(item)
                }),
                ..PasteData::default()
            };
            paste.id = remote
                .create_paste_data(&paste, Some(paste_state::LOADED))
                .unwrap();
            paste
        };
        let old_first = vec![23; CHUNK_SIZE - 1];
        let old_tail = b"old tail across a chunk boundary";
        let old = make_paste(&[("z-old.bin", &old_first), ("a-old.bin", old_tail)], false);
        let files = make_paste(&[("z.bin", &first), ("a.bin", tail)], false);
        let image = make_paste(&[("image.png", b"image")], true);
        let icon_bytes = b"image editor source icon";
        SourceIcon::new(
            remote.user_data_path_provider(),
            sender.id(),
            "image.editor",
        )
        .unwrap()
        .store(icon_bytes)
        .unwrap();
        let icon =
            SourceIcon::new(local.user_data_path_provider(), sender.id(), "image.editor").unwrap();
        assert_eq!(local.pull_after_id(sender.id()).unwrap(), None);
        let unnumbered = PasteData {
            id: -1,
            ..files.clone()
        };
        let unnumbered = notify(&unnumbered).await.unwrap();
        assert_eq!(unnumbered.status, StatusCode::BAD_REQUEST);
        assert_eq!(
            serde_json::from_slice::<FailResponse>(&unnumbered.body)
                .unwrap()
                .error_code,
            Code::SYNC_PASTE_ERROR.code()
        );
        assert_eq!(local.pull_after_id(sender.id()).unwrap(), None);
        assert_eq!(notify(&files).await.unwrap().status, StatusCode::OK);
        tokio::time::timeout(std::time::Duration::from_secs(5), stalled.notified())
            .await
            .unwrap();
        let landing = local
            .get_paste_data_list(5)
            .unwrap()
            .into_iter()
            .find(|row| row.paste_state == paste_state::LOADING)
            .unwrap();
        assert!(local.get_loaded_paste_data(landing.id).unwrap().is_none());
        let record = crosspaste_storage::paste::files::file_receive_directories(
            &landing,
            local.user_data_path_provider(),
        )
        .pop()
        .unwrap();
        assert!(local.user_data_path_provider().contains(&record) && record.is_dir());
        let partial = get_file_paths(
            landing.paste_appear_item.as_ref().unwrap(),
            local.user_data_path_provider(),
        );
        assert!(
            partial
                .iter()
                .all(|path| path.parent() == Some(output.as_path()) && path.exists())
        );
        assert_eq!(local.pull_after_id(sender.id()).unwrap(), None);
        assert!(
            local
                .reserve_pull_receipts(sender.id(), &[files.id])
                .unwrap()
                .is_empty()
        );
        assert!(
            sessions
                .prepare(PasteData {
                    remote: true,
                    ..files.clone()
                })
                .is_err()
        );
        assert_eq!(notify(&files).await.unwrap().status, StatusCode::OK);
        gate.add_permits(1);
        wait_until(|| local.get_loading_paste_data(landing.id).unwrap().is_none()).await;
        assert!(!record.exists());
        assert!(partial.iter().all(|path| !path.exists()));
        assert_eq!(
            local.pull_after_id(sender.id()).unwrap(),
            Some(files.id - 1)
        );
        assert_eq!(
            local
                .reserve_pull_receipts(sender.id(), &[files.id])
                .unwrap(),
            [files.id]
        );

        assert_eq!(notify(&files).await.unwrap().status, StatusCode::OK);
        wait_until(|| local.pull_after_id(sender.id()).unwrap() == Some(files.id)).await;
        let received = local
            .get_paste_data_list(5)
            .unwrap()
            .into_iter()
            .find(|row| row.is_file_type())
            .unwrap();
        assert_eq!(received.paste_state, paste_state::LOADED);
        let paths = get_file_paths(
            received.paste_appear_item.as_ref().unwrap(),
            local.user_data_path_provider(),
        );
        assert!(paths.iter().all(|path| path.starts_with(&output)));
        assert_eq!(fs::read(&paths[0]).unwrap(), first);
        assert_eq!(fs::read(&paths[1]).unwrap(), tail);
        assert_eq!(notify(&image).await.unwrap().status, StatusCode::OK);
        wait_until(|| local.pull_after_id(sender.id()).unwrap() == Some(image.id)).await;
        let history = || local.get_paste_data_list(10).unwrap();
        let rows = history();
        assert_eq!(rows.len(), 3);
        let image_path = |row: &PasteData| {
            let paths = get_file_paths(
                row.paste_appear_item.as_ref().unwrap(),
                local.user_data_path_provider(),
            );
            assert!(paths[0].starts_with(&output));
            paths.into_iter().next().unwrap()
        };
        let read_image = |row: &PasteData| fs::read(image_path(row)).unwrap();
        let first_image = rows.iter().find(|row| row.hash == image.hash).unwrap();
        assert_eq!(read_image(first_image), b"image");
        wait_until(|| icon.is_cached().unwrap()).await;
        assert_eq!(icon.read().unwrap(), icon_bytes);

        let tags = SqlPasteTagDao::new(desktop.database.clone());
        let mut previous_id = first_image.id;
        let mut previous_path = image_path(first_image);
        for tagged in [false, true] {
            if tagged {
                let tag = tags.create_paste_tag("Keep image", 0).unwrap();
                tags.switch_pin_paste_tag(previous_id, tag).unwrap();
            }
            assert_eq!(notify(&image).await.unwrap().status, StatusCode::OK);
            let is_new_image = |row: &PasteData| {
                row.id != previous_id
                    && row.hash == image.hash
                    && row.paste_state == paste_state::LOADED
            };
            wait_until(|| history().iter().any(is_new_image)).await;
            let rows = history();
            assert_eq!(rows.len(), if tagged { 4 } else { 3 });
            let previous = local.get_loaded_paste_data(previous_id).unwrap();
            assert_eq!(previous.is_some(), tagged);
            if let Some(previous) = previous {
                assert_eq!(read_image(&previous), b"image");
            }
            let replacement = rows.iter().find(|row| is_new_image(row)).unwrap();
            assert_eq!(read_image(replacement), b"image");
            let replacement_path = image_path(replacement);
            assert_ne!(replacement_path, previous_path);
            assert_eq!(fs::read(previous_path).unwrap(), b"image");
            previous_id = replacement.id;
            previous_path = replacement_path;
        }

        // Reject push preparation at the real route, then explicitly send an older
        // file that the receiver never saw and whose ID is below its history cursor.
        sessions.stop();
        let push = PushClientApi::new(client.clone(), secure);
        let receiver = HostAndPort::new(LOOPBACK, server.port);
        assert_eq!(
            push.prepare_push(&old, desktop.id(), &receiver)
                .await
                .unwrap_err()
                .error_code(),
            Some(Code::PUSH_SESSION_REJECTED.code())
        );
        let send = FilePushService::new(
            push,
            Arc::new(UserDataPathProvider::new(remote_root.path().into())),
        );
        let old_hash = old.hash.clone();
        assert!(old.id < image.id);
        assert_eq!(
            send.push_files(old, desktop.id(), &receiver).await,
            Ok(FileSendOutcome::PullAccepted),
        );
        wait_until(|| {
            history()
                .iter()
                .any(|row| row.hash == old_hash && row.paste_state == paste_state::LOADED)
        })
        .await;
        assert_eq!(local.pull_after_id(sender.id()).unwrap(), Some(image.id));
        let rows = history();
        assert_eq!(rows.len(), 5);
        let received = rows.iter().find(|row| row.hash == old_hash).unwrap();
        assert_eq!(received.paste_state, paste_state::LOADED);
        let paths = get_file_paths(
            received.paste_appear_item.as_ref().unwrap(),
            local.user_data_path_provider(),
        );
        assert!(paths.iter().all(|path| path.starts_with(&output)));
        assert_eq!(fs::read(&paths[0]).unwrap(), old_first);
        assert_eq!(fs::read(&paths[1]).unwrap(), old_tail);

        // An MCP-sourced file paste stays excluded from automatic history pull, yet explicit
        // send with push->pull fallback delivers its chunks to the targeted peer.
        let mcp_bytes = b"mcp-explicit-pull-fallback".to_vec();
        fs::write(remote_root.path().join("mcp-sent.bin"), &mcp_bytes).unwrap();
        let mcp_item = create::files(
            Vec::new(),
            Some(remote_root.path().to_str().unwrap().into()),
            vec!["mcp-sent.bin".into()],
            [(
                "mcp-sent.bin".into(),
                FileInfoTree::File {
                    size: mcp_bytes.len() as i64,
                    hash: "mcp-sent.bin".into(),
                },
            )]
            .into_iter()
            .collect(),
            None,
        );
        let mut mcp_paste = PasteData {
            app_instance_id: sender.id().into(),
            source: Some("MCP".into()),
            size: mcp_item.size,
            hash: mcp_item.hash.clone(),
            paste_type: PasteType::FILE.code,
            paste_appear_item: Some(PasteItem::Files(mcp_item)),
            ..PasteData::default()
        };
        mcp_paste.id = remote
            .create_paste_data(&mcp_paste, Some(paste_state::LOADED))
            .unwrap();
        assert!(
            remote
                .get_recent_paste_data_after_id(0, 50)
                .unwrap()
                .iter()
                .all(|row| row.id != mcp_paste.id)
        );
        let mcp_hash = mcp_paste.hash.clone();
        assert_eq!(
            send.push_files(mcp_paste, desktop.id(), &receiver).await,
            Ok(FileSendOutcome::PullAccepted),
        );
        wait_until(|| {
            history()
                .iter()
                .any(|row| row.hash == mcp_hash && row.paste_state == paste_state::LOADED)
        })
        .await;
        let rows = history();
        let received_mcp = rows.iter().find(|row| row.hash == mcp_hash).unwrap();
        let mcp_paths = get_file_paths(
            received_mcp.paste_appear_item.as_ref().unwrap(),
            local.user_data_path_provider(),
        );
        assert_eq!(fs::read(&mcp_paths[0]).unwrap(), mcp_bytes);

        drop(remote_server);
        manager
            .get_sync_handler(sender.id())
            .unwrap()
            .force_resolve();
        wait_until(|| desktop.state_of(sender.id()) == sync_state::DISCONNECTED).await;
        let disconnected = PasteData {
            id: image.id + 1,
            ..image.clone()
        };
        let response = notify(&disconnected).await.unwrap();
        assert_eq!(response.status, StatusCode::BAD_REQUEST);
        let failure: FailResponse = serde_json::from_slice(&response.body).unwrap();
        assert_eq!(failure.error_code, Code::SYNC_PASTE_ERROR.code());
        assert_eq!(history(), rows);
        let receipt_exists: bool = desktop
            .database
            .connection()
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM PastePendingReceiveEntity
                 WHERE appInstanceId = ? AND remotePasteId = ?)",
                (sender.id(), disconnected.id),
                |row| row.get(0),
            )
            .unwrap();
        assert!(!receipt_exists);

        let mut info = desktop.stored(sender.id());
        info.allow_receive = false;
        desktop.dao.update_allow_receive(&info).unwrap();
        wait_until(|| {
            !manager
                .get_sync_handler(sender.id())
                .unwrap()
                .current_sync_runtime_info()
                .allow_receive
        })
        .await;
        assert_eq!(
            serde_json::from_slice::<FailResponse>(&notify(&image).await.unwrap().body)
                .unwrap()
                .error_code,
            Code::SYNC_NOT_ALLOW_RECEIVE_BY_USER.code()
        );
        pull.stop_downloads().await;
        manager.stop();
        sender_manager.stop();
    }
}

async fn assert_failure(response: Response, expected: StandardErrorCode) {
    assert!(response.status().is_client_error() || response.status().is_server_error());
    let bytes = to_bytes(response.into_body(), 2048).await.unwrap();
    assert_eq!(
        serde_json::from_slice::<FailResponse>(&bytes)
            .unwrap()
            .error_code,
        expected.code()
    );
}

#[tokio::test]
async fn live_recopy_replaces_only_recent_loaded_untagged_matches() {
    let desktop = Device::new("desktop");
    desktop.know_as("phone", 1, Vec::new(), sync_state::DISCONNECTED, None);
    let store = dao(&desktop);
    let tags = SqlPasteTagDao::new(desktop.database.clone());
    let mut paste = PasteData {
        app_instance_id: "phone".into(),
        remote: true,
        ..text(10, "repeated")
    };
    store.receive_live_paste(&paste, true).unwrap();
    let first = store.get_latest_loaded_paste_data().unwrap().unwrap().id;
    store.mark_delete_paste_data(first).unwrap();
    paste.id = 11;
    store.receive_live_paste(&paste, true).unwrap();
    let recopied = store.get_latest_loaded_paste_data().unwrap().unwrap().id;
    assert!(recopied > first);
    let tag = tags.create_paste_tag("keep", 0).unwrap();
    tags.switch_pin_paste_tag(recopied, tag).unwrap();

    let other_source = store
        .create_paste_data(
            &PasteData {
                app_instance_id: desktop.id().into(),
                remote: false,
                ..paste.clone()
            },
            Some(paste_state::LOADED),
        )
        .unwrap();
    let loading = store
        .create_paste_data(&paste, Some(paste_state::LOADING))
        .unwrap();
    let old = store
        .create_paste_data(
            &PasteData {
                create_time: 1,
                ..paste.clone()
            },
            Some(paste_state::LOADED),
        )
        .unwrap();
    assert_eq!(store.reserve_pull_receipts("phone", &[12]).unwrap(), [12]);
    paste.id = 12;
    store.receive_live_paste(&paste, true).unwrap();
    let latest = store.get_latest_loaded_paste_data().unwrap().unwrap().id;
    assert!(latest > other_source);
    assert!(store.get_delete_paste_data(other_source).unwrap().is_some());
    assert!(store.get_loaded_paste_data(recopied).unwrap().is_some());
    assert!(store.get_loaded_paste_data(old).unwrap().is_some());
    assert!(store.get_loading_paste_data(loading).unwrap().is_some());
    assert_eq!(store.pull_after_id("phone").unwrap(), Some(12));

    paste.id = 13;
    desktop
        .database
        .connection()
        .execute_batch(
            "CREATE TRIGGER fail_delete_task BEFORE INSERT ON PasteTaskEntity
BEGIN SELECT RAISE(ABORT, 'injected delete task failure'); END;",
        )
        .unwrap();
    assert!(store.receive_live_paste(&paste, true).is_err());
    assert_eq!(
        store.get_latest_loaded_paste_data().unwrap().unwrap().id,
        latest
    );
    assert_eq!(store.pull_after_id("phone").unwrap(), Some(12));
    desktop
        .database
        .connection()
        .execute_batch("DROP TRIGGER fail_delete_task")
        .unwrap();
    store.receive_live_paste(&paste, true).unwrap();
    assert!(store.get_latest_loaded_paste_data().unwrap().unwrap().id > latest);
    assert!(store.get_delete_paste_data(latest).unwrap().is_some());
    let delete_tasks: i64 = desktop
        .database
        .connection()
        .query_row(
            "SELECT COUNT(*) FROM PasteTaskEntity WHERE pasteDataId IN (?, ?)",
            [other_source, latest],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(delete_tasks, 2);
}

#[test]
fn live_copy_retires_matching_history_from_another_peer() {
    let desktop = Device::new("desktop");
    for peer in ["phone", "tablet"] {
        desktop.know_as(peer, 1, Vec::new(), sync_state::DISCONNECTED, None);
    }
    let store = dao(&desktop);
    let mut paste = PasteData {
        app_instance_id: "phone".into(),
        remote: true,
        ..text(10, "shared content")
    };
    store.receive_live_paste(&paste, true).unwrap();
    let phone_copy = store.get_latest_loaded_paste_data().unwrap().unwrap().id;

    paste.app_instance_id = "tablet".into();
    paste.id = 20;
    store.receive_live_paste(&paste, true).unwrap();

    let history = store.get_paste_data_list(10).unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].app_instance_id, "tablet");
    assert!(store.get_delete_paste_data(phone_copy).unwrap().is_some());
    assert_eq!(store.pull_after_id("phone").unwrap(), Some(10));
    assert_eq!(store.pull_after_id("tablet").unwrap(), Some(20));
}

#[tokio::test]
async fn legacy_delivery_without_a_remote_id_writes_history_without_advancing_the_cursor() {
    let desktop = Device::new("desktop");
    desktop
        .secure_store
        .save_crypt_public_key(
            "phone",
            &crosspaste_crypto::SecureKeyPair::generate().crypt_public_key_bytes(),
        )
        .unwrap();
    desktop.know_as("phone", 1, Vec::new(), sync_state::DISCONNECTED, None);
    let manager = desktop.sync_manager();
    manager.start();
    wait_until(|| manager.get_sync_handler("phone").is_some()).await;
    let store = dao(&desktop);
    let router = live_routes(&desktop, manager.clone(), store.clone(), 8);
    let request = |paste: &PasteData| {
        Request::post("/sync/paste")
            .header(HEADER_APP_INSTANCE_ID, "phone")
            .header(HEADER_TARGET_APP_INSTANCE_ID, "desktop")
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(paste).unwrap()))
            .unwrap()
    };
    let response = router
        .clone()
        .oneshot(request(&text(-1, "legacy")))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(store.get_paste_data_list(10).unwrap().len(), 1);
    assert_eq!(store.pull_after_id("phone").unwrap(), None);
    let response = router
        .clone()
        .oneshot(request(&text(7, "numbered")))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let response = router
        .oneshot(request(&text(0, "legacy again")))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(store.get_paste_data_list(10).unwrap().len(), 3);
    assert_eq!(store.pull_after_id("phone").unwrap(), Some(7));
    manager.stop();
}

#[tokio::test]
async fn a_reused_live_id_with_new_content_lands_and_exact_retries_do_not_rewrite() {
    let desktop = Device::new("desktop");
    desktop
        .secure_store
        .save_crypt_public_key(
            "phone",
            &crosspaste_crypto::SecureKeyPair::generate().crypt_public_key_bytes(),
        )
        .unwrap();
    desktop.know_as("phone", 1, Vec::new(), sync_state::DISCONNECTED, None);
    let manager = desktop.sync_manager();
    manager.start();
    wait_until(|| manager.get_sync_handler("phone").is_some()).await;
    let store = dao(&desktop);
    let request = |paste: &PasteData| {
        Request::post("/sync/paste")
            .header(HEADER_APP_INSTANCE_ID, "phone")
            .header(HEADER_TARGET_APP_INSTANCE_ID, "desktop")
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(paste).unwrap()))
            .unwrap()
    };
    let send = |router: &Router, paste: &PasteData| {
        let call = router.clone().oneshot(request(paste));
        async move { call.await.unwrap().status() }
    };
    let contents = |rows: &[PasteData]| {
        let mut items: Vec<_> = rows
            .iter()
            .map(|row| serde_json::to_string(&row.paste_appear_item).unwrap())
            .collect();
        items.sort();
        items
    };
    let original = text(7, "old clipboard");
    let replacement = text(7, "new clipboard");
    let router = live_routes(&desktop, manager.clone(), store.clone(), 8);
    for paste in [&original, &replacement] {
        assert_eq!(send(&router, paste).await, StatusCode::OK);
    }
    let before = store.get_paste_data_list(10).unwrap();
    assert_eq!(before.len(), 2);
    // The running service recognizes an identical payload under the same ID.
    for paste in [&original, &replacement] {
        assert_eq!(send(&router, paste).await, StatusCode::OK);
    }
    assert_eq!(store.get_paste_data_list(10).unwrap(), before);

    // After a restart, as in Kotlin, a repeat lands again and retires its older copy.
    let restarted = live_routes(&desktop, manager.clone(), store.clone(), 8);
    assert_eq!(send(&restarted, &replacement).await, StatusCode::OK);
    let rows = store.get_paste_data_list(10).unwrap();
    assert_eq!(contents(&rows), contents(&before));
    let after_restart = text(7, "clipboard after restart");
    assert_eq!(send(&restarted, &after_restart).await, StatusCode::OK);
    let rows = store.get_paste_data_list(10).unwrap();
    assert_eq!(rows.len(), 3);
    assert!(
        rows.iter()
            .any(|row| row.paste_appear_item == after_restart.paste_appear_item)
    );
    assert_eq!(store.pull_after_id("phone").unwrap(), Some(7));
    manager.stop();
}

#[test]
fn a_live_copy_of_a_completed_history_delivery_replaces_it() {
    let desktop = Device::new("desktop");
    desktop.know_as("phone", 1, Vec::new(), sync_state::DISCONNECTED, None);
    let store = dao(&desktop);
    let mut pulled = text(7, "already in history");
    bind_peer(&mut pulled, "phone");
    assert_eq!(store.reserve_pull_receipts("phone", &[7]).unwrap(), [7]);
    store.complete_pull_receipt(&pulled, true).unwrap();
    let history = store.get_latest_loaded_paste_data().unwrap().unwrap().id;

    // Kotlin does not deduplicate live deliveries by remote ID. The same-hash
    // retirement keeps a single visible copy.
    store.receive_live_paste(&pulled, true).unwrap();
    let rows = store.get_paste_data_list(10).unwrap();
    assert_eq!(rows.len(), 1);
    assert_ne!(rows[0].id, history);
    assert!(store.get_delete_paste_data(history).unwrap().is_some());
    assert_eq!(store.pull_after_id("phone").unwrap(), Some(7));
}

#[tokio::test]
async fn live_receive_rechecks_persisted_permission_with_a_stale_handler() {
    let desktop = Device::new("desktop");
    desktop
        .secure_store
        .save_crypt_public_key(
            "phone",
            &crosspaste_crypto::SecureKeyPair::generate().crypt_public_key_bytes(),
        )
        .unwrap();
    desktop.know_as("phone", 1, Vec::new(), sync_state::DISCONNECTED, None);
    let manager = desktop.sync_manager();
    manager.start();
    wait_until(|| manager.get_sync_handler("phone").is_some()).await;
    // Bypass the DAO notification to model the gap before the watcher updates its cache.
    desktop
        .database
        .connection()
        .execute(
            "UPDATE SyncRuntimeInfoEntity SET allowReceive = 0 WHERE appInstanceId = ?",
            ["phone"],
        )
        .unwrap();
    assert!(
        manager
            .get_sync_handler("phone")
            .unwrap()
            .current_sync_runtime_info()
            .allow_receive
    );
    let store = dao(&desktop);
    let router = live_routes(&desktop, manager.clone(), store.clone(), 8);
    let request = Request::post("/sync/paste")
        .header(HEADER_APP_INSTANCE_ID, "phone")
        .header(HEADER_TARGET_APP_INSTANCE_ID, "desktop")
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_vec(&text(42, "denied")).unwrap()))
        .unwrap();
    let response = router.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_failure(response, StandardErrorCode::SYNC_NOT_ALLOW_RECEIVE_BY_USER).await;
    assert!(store.get_paste_data_list(10).unwrap().is_empty());
    let receipt_count: i64 = desktop
        .database
        .connection()
        .query_row("SELECT COUNT(*) FROM PasteRemoteCursorEntity", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(receipt_count, 0);
    manager.stop();
}

#[tokio::test]
async fn checks_target_and_permission_before_reading_the_body() {
    let desktop = Device::new("desktop");
    desktop
        .secure_store
        .save_crypt_public_key(
            "phone",
            &crosspaste_crypto::SecureKeyPair::generate().crypt_public_key_bytes(),
        )
        .unwrap();
    desktop.know_as("phone", 1, Vec::new(), sync_state::DISCONNECTED, None);
    let manager = desktop.sync_manager();
    manager.start();
    wait_until(|| manager.get_sync_handler("phone").is_some()).await;
    let router = live_routes(&desktop, manager.clone(), dao(&desktop), 8);

    for (caller, target, expected) in [
        (
            None,
            Some("desktop"),
            StandardErrorCode::NOT_FOUND_APP_INSTANCE_ID,
        ),
        (
            Some("unknown"),
            Some("elsewhere"),
            StandardErrorCode::NOT_MATCH_APP_INSTANCE_ID,
        ),
        (
            Some("phone"),
            None,
            StandardErrorCode::NOT_MATCH_APP_INSTANCE_ID,
        ),
        (
            Some("unknown"),
            Some("desktop"),
            StandardErrorCode::NOT_FOUND_APP_INSTANCE_ID,
        ),
    ] {
        let mut request = Request::post("/sync/paste");
        if let Some(caller) = caller {
            request = request.header(HEADER_APP_INSTANCE_ID, caller);
        }
        if let Some(target) = target {
            request = request.header(HEADER_TARGET_APP_INSTANCE_ID, target);
        }
        assert_failure(
            router
                .clone()
                .oneshot(request.body(Body::from("bad JSON")).unwrap())
                .await
                .unwrap(),
            expected,
        )
        .await;
    }
    let request = || {
        Request::post("/sync/paste")
            .header(HEADER_APP_INSTANCE_ID, "phone")
            .header(HEADER_TARGET_APP_INSTANCE_ID, "desktop")
            .header("content-type", "application/json")
            .body(Body::from("bad JSON"))
            .unwrap()
    };
    assert_failure(
        router.clone().oneshot(request()).await.unwrap(),
        StandardErrorCode::UNKNOWN_ERROR,
    )
    .await;
    desktop
        .dao
        .update_allow_receive(&SyncRuntimeInfo {
            allow_receive: false,
            ..desktop.stored("phone")
        })
        .unwrap();
    wait_until(|| {
        !manager
            .get_sync_handler("phone")
            .unwrap()
            .current_sync_runtime_info()
            .allow_receive
    })
    .await;
    assert_failure(
        router.oneshot(request()).await.unwrap(),
        StandardErrorCode::SYNC_NOT_ALLOW_RECEIVE_BY_USER,
    )
    .await;
    manager.stop();
}

#[tokio::test]
async fn live_delivery_waits_for_commit_and_accepts_late_records() {
    let desktop = Device::new("desktop");
    let phone = Device::new("phone");
    desktop.pair(&phone);
    desktop.know_as(phone.id(), 1, Vec::new(), sync_state::DISCONNECTED, None);
    let manager = desktop.sync_manager();
    manager.start();
    wait_until(|| manager.get_sync_handler(phone.id()).is_some()).await;
    let store = dao(&desktop);
    let routes = live_routes(&desktop, manager.clone(), store.clone(), 1);
    let server = desktop.serve_routes(manager.clone(), routes).await;
    let url = HostAndPort::new(LOOPBACK, server.port).url("sync/paste");
    let client = PasteClient::new(phone.id().into(), phone.secure_store.clone());
    let secure = Some(Target {
        app_instance_id: desktop.id(),
        secure: true,
    });
    let plain = Some(Target {
        app_instance_id: desktop.id(),
        secure: false,
    });

    desktop
        .database
        .connection()
        .execute_batch(
            "CREATE TRIGGER fail_receive BEFORE INSERT ON PasteRemoteCursorEntity
BEGIN SELECT RAISE(ABORT, 'injected receipt failure'); END;",
        )
        .unwrap();
    let result = client
        .post(&text(12, "new"), secure, &url, DEFAULT_TIMEOUT)
        .await
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<FailResponse>(&result.body)
            .unwrap()
            .error_code,
        StandardErrorCode::SYNC_PASTE_ERROR.code()
    );
    assert_eq!(store.pull_after_id(phone.id()).unwrap(), Some(0));
    assert!(store.get_paste_data_list(10).unwrap().is_empty());
    desktop
        .database
        .connection()
        .execute_batch("DROP TRIGGER fail_receive")
        .unwrap();
    let response = client
        .post(&text(12, "new"), secure, &url, DEFAULT_TIMEOUT)
        .await
        .unwrap();
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(
        phone
            .secure_store
            .get_message_processor(desktop.id())
            .unwrap()
            .decrypt(&response.body)
            .unwrap(),
        b""
    );
    for (id, content, target) in [
        (12, "new", secure),
        (11, "late", plain),
        (11, "late", plain),
    ] {
        assert_eq!(
            client
                .post(&text(id, content), target, &url, DEFAULT_TIMEOUT)
                .await
                .unwrap()
                .status,
            StatusCode::OK
        );
    }
    let rows = store.get_paste_data_list(10).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(
        rows[0].paste_appear_item,
        text(11, "late").paste_appear_item
    );
    assert!(
        rows.iter()
            .all(|row| row.remote && row.app_instance_id == phone.id())
    );
    assert_eq!(store.pull_after_id(phone.id()).unwrap(), Some(12));

    assert_eq!(
        client
            .post(&text(13, "late"), plain, &url, DEFAULT_TIMEOUT)
            .await
            .unwrap()
            .status,
        StatusCode::OK
    );
    assert_eq!(store.pull_after_id(phone.id()).unwrap(), Some(13));
    assert_eq!(store.get_paste_data_list(10).unwrap().len(), 2);

    let mut oversized = text(14, "too big");
    if let Some(PasteItem::Text(item)) = oversized.paste_appear_item.as_mut() {
        item.size = 1024 * 1024 + 1;
    }
    assert_eq!(
        client
            .post(&oversized, plain, &url, DEFAULT_TIMEOUT)
            .await
            .unwrap()
            .status,
        StatusCode::OK
    );
    assert_eq!(store.pull_after_id(phone.id()).unwrap(), Some(14));
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let corrupted = http
        .post(&url)
        .header(HEADER_APP_INSTANCE_ID, phone.id())
        .header(HEADER_TARGET_APP_INSTANCE_ID, desktop.id())
        .header(HEADER_SECURE, "1")
        .header("content-type", "application/json")
        .body("bad ciphertext")
        .send()
        .await
        .unwrap();
    assert_eq!(
        corrupted.json::<FailResponse>().await.unwrap().error_code,
        StandardErrorCode::DECRYPT_FAIL.code()
    );

    for (paste, mode, expected) in [
        (
            file(),
            "pull",
            StandardErrorCode::SYNC_PASTE_NOT_FOUND_RESOURCE,
        ),
        (
            text(15, "text"),
            "push",
            StandardErrorCode::PUSH_NOT_FILE_TYPE,
        ),
    ] {
        let response = http
            .post(&url)
            .header(HEADER_APP_INSTANCE_ID, phone.id())
            .header(HEADER_TARGET_APP_INSTANCE_ID, desktop.id())
            .header(push_headers::SYNC_MODE, mode)
            .json(&paste)
            .send()
            .await
            .unwrap();
        assert_eq!(
            response.json::<FailResponse>().await.unwrap().error_code,
            expected.code()
        );
    }
    assert_eq!(store.pull_after_id(phone.id()).unwrap(), Some(14));
    assert_eq!(store.get_paste_data_list(10).unwrap().len(), 2);
    assert!(
        store
            .reserve_pull_receipts(phone.id(), &[10])
            .unwrap()
            .is_empty()
    );
    manager.stop();
}

#[tokio::test]
async fn first_live_delivery_enables_incremental_pull_on_reconnect_for_a_legacy_peer() {
    let desktop = Device::new("desktop");
    let phone = Device::new("phone");
    desktop.pair(&phone);
    let local = dao(&desktop);
    let remote = dao(&phone);
    let mut legacy = text(1, "legacy");
    legacy.app_instance_id = phone.id().into();
    legacy.remote = true;
    local
        .create_paste_data(&legacy, Some(paste_state::LOADED))
        .unwrap();
    for (id, content) in [(1, "legacy"), (2, "live"), (3, "missed")] {
        let mut paste = text(id, content);
        paste.app_instance_id = phone.id().into();
        assert_eq!(
            remote
                .create_paste_data(&paste, Some(paste_state::LOADED))
                .unwrap(),
            id
        );
    }
    phone.know_as(desktop.id(), 1, Vec::new(), sync_state::DISCONNECTED, None);
    let phone_manager = phone.sync_manager();
    phone_manager.start();
    wait_until(|| phone_manager.get_sync_handler(desktop.id()).is_some()).await;
    let routes = pull_routing(Arc::new(PullRouting::new(
        phone.id().into(),
        remote,
        phone_manager.clone(),
        PasteSyncConfig::default(),
    )));
    let phone_server = phone
        .serve_routes(phone_manager.clone(), routes.clone())
        .await;

    desktop.know(
        &phone,
        phone_server.port,
        vec![host(LOOPBACK, 1)],
        sync_state::DISCONNECTED,
        None,
    );
    let manager = desktop.sync_manager();
    let pull_client = PullClientApi::new(
        Arc::new(PasteClient::new(
            desktop.id().into(),
            desktop.secure_store.clone(),
        )),
        true,
    );
    let pull = Arc::new(PastePullService::new(
        local.clone(),
        pull_client,
        manager.clone(),
        &crate::config::AppConfig::default(),
    ));
    manager.start();
    wait_until(|| desktop.state_of(phone.id()) == sync_state::CONNECTED).await;
    let mut trigger = PastePullTrigger::new(manager.clone(), pull.clone(), true);
    pull.pull_device(phone.id()).await;
    assert_eq!(local.get_paste_data_list(10).unwrap().len(), 1);
    assert_eq!(local.pull_after_id(phone.id()).unwrap(), None);

    let server = desktop
        .serve_routes(
            manager.clone(),
            live_routes(&desktop, manager.clone(), local.clone(), 8),
        )
        .await;
    let from_phone = PasteClient::new(phone.id().into(), phone.secure_store.clone());
    let target = Some(Target {
        app_instance_id: desktop.id(),
        secure: true,
    });
    let url = HostAndPort::new(LOOPBACK, server.port).url("sync/paste");
    let response = from_phone
        .post(&text(2, "live"), target, &url, DEFAULT_TIMEOUT)
        .await
        .unwrap();
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(local.pull_after_id(phone.id()).unwrap(), Some(2));

    drop(phone_server);
    let handler = manager.get_sync_handler(phone.id()).unwrap();
    handler.force_resolve();
    wait_until(|| handler.current_sync_runtime_info().connect_state == sync_state::DISCONNECTED)
        .await;
    trigger.start();
    let phone_server = phone.serve_routes(phone_manager.clone(), routes).await;
    desktop.know(
        &phone,
        phone_server.port,
        vec![host(LOOPBACK, 2)],
        sync_state::DISCONNECTED,
        None,
    );
    handler.force_resolve();
    wait_until(|| local.pull_after_id(phone.id()).unwrap() == Some(3)).await;
    let rows = local.get_paste_data_list(10).unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(
        rows[0].paste_appear_item,
        text(3, "missed").paste_appear_item
    );
    trigger.stop().await;
    manager.stop();
    phone_manager.stop();
}

#[tokio::test]
async fn relays_live_file_and_image_across_three_devices_via_push_and_pull_fallback() {
    use crate::config::{AppConfig, PasteSyncConfig};
    use crate::net::client_api::pull::PullClientApi;
    use crate::net::client_api::push::PushClientApi;
    use crate::net::ws::WsSessionManager;
    use crate::routing::pull::{PullRouting, pull_routing};
    use crate::sync::file_push_service::{FilePushService, FileSendOutcome};
    use crosspaste_core::dto::pull::PullFileRequest;
    use crosspaste_core::dto::sync::HostInfo;
    use crosspaste_core::paste::{FileInfoTree, PasteType, create, paste_state};
    use crosspaste_storage::paste::files::get_file_paths;

    // Three devices: A (origin) -> B (relay with enable_clipboard_relay) -> C (downstream)
    // Plus D (unauthorized 4th peer) to verify scoped pull authorization.
    let dev_a = Device::new("dev-a");
    let dev_b = Device::new("dev-b");
    let dev_c = Device::new("dev-c");
    let dev_d = Device::new("dev-d");
    dev_a.pair(&dev_b);
    dev_b.pair(&dev_c);
    dev_b.pair(&dev_d);

    let root_a = tempfile::tempdir().unwrap();
    let root_b = tempfile::tempdir().unwrap();
    let root_c = tempfile::tempdir().unwrap();
    let paths_a = Arc::new(UserDataPathProvider::new(root_a.path().into()));
    let paths_b = Arc::new(UserDataPathProvider::new(root_b.path().into()));
    let paths_c = Arc::new(UserDataPathProvider::new(root_c.path().into()));

    let dao_a = Arc::new(SqlPasteDao::new(
        dev_a.app_info.clone(),
        dev_a.database.clone(),
        paths_a.clone(),
    ));
    let dao_b = Arc::new(SqlPasteDao::new(
        dev_b.app_info.clone(),
        dev_b.database.clone(),
        paths_b.clone(),
    ));
    let dao_c = Arc::new(SqlPasteDao::new(
        dev_c.app_info.clone(),
        dev_c.database.clone(),
        paths_c.clone(),
    ));

    let mut relay_config = AppConfig::default();
    relay_config.sync.enable_clipboard_relay = true;
    relay_config.sync.enable_encrypt_sync = true;

    // Start C first so B knows C's port.
    let manager_c = dev_c.sync_manager();
    manager_c.start();
    let client_c = Arc::new(PasteClient::new(
        dev_c.id().into(),
        dev_c.secure_store.clone(),
    ));
    let pull_c = Arc::new(PastePullService::new(
        dao_c.clone(),
        PullClientApi::new(client_c.clone(), true),
        manager_c.clone(),
        &relay_config,
    ));
    let push_sessions_c = Arc::new(PushSessionManager::new(
        dao_c.clone(),
        paths_c.clone(),
        dev_c.secure_store.secure_key_pair().clone(),
        &relay_config,
    ));
    let routes_c = paste_routing(Arc::new(
        PasteRouting::new(
            dev_c.id().into(),
            manager_c.clone(),
            dao_c.clone(),
            8,
            push_sessions_c.clone(),
        )
        .with_file_pull(pull_c.clone()),
    ));
    let server_c = dev_c.serve_routes(manager_c.clone(), routes_c).await;

    // Start B (the relay) with FilePushService + PasteSyncService + PullRouting + PushSessionManager.
    let manager_b = dev_b.sync_manager();
    manager_b.start();
    let client_b = Arc::new(PasteClient::new(
        dev_b.id().into(),
        dev_b.secure_store.clone(),
    ));
    let file_push_b = Arc::new(FilePushService::new(
        PushClientApi::new(client_b.clone(), true),
        paths_b.clone(),
    ));
    let (sync_b, jobs_b) = PasteSyncService::new(
        dev_b.id().into(),
        dao_b.clone(),
        dev_b.dao.clone(),
        client_b.clone(),
        Arc::new(WsSessionManager::default()),
        &relay_config,
    );
    let sync_b = Arc::new(
        sync_b
            .with_file_push(file_push_b)
            .with_sync_manager(manager_b.clone()),
    );
    let relay_worker_b = tokio::spawn(sync_b.clone().run_sync_jobs(jobs_b));

    let push_sessions_b = Arc::new(
        PushSessionManager::new(
            dao_b.clone(),
            paths_b.clone(),
            dev_b.secure_store.secure_key_pair().clone(),
            &relay_config,
        )
        .with_sync_queue(sync_b.sync_queue().clone()),
    );

    let pull_routing_b = Arc::new(
        PullRouting::new(
            dev_b.id().into(),
            dao_b.clone(),
            manager_b.clone(),
            PasteSyncConfig::default(),
        )
        .with_encrypt_sync(true),
    );
    let routes_b = paste_routing(Arc::new(
        PasteRouting::new(
            dev_b.id().into(),
            manager_b.clone(),
            dao_b.clone(),
            8,
            push_sessions_b.clone(),
        )
        .with_paste_sync(sync_b.clone()),
    ))
    .merge(pull_routing(pull_routing_b));
    let server_b = dev_b.serve_routes(manager_b.clone(), routes_b).await;

    // Wire peer topology:
    // On B: A is on 192.168.1.2/24, C is on 127.0.0.1/8 (different subnet -> eligible for relay),
    // D is paired on 10.10.10.2/24 with allow_send = true (but not a relay target because seen/unrelated).
    dev_b.know(
        &dev_a,
        13129,
        vec![HostInfo {
            network_prefix_length: 24,
            host_address: "192.168.1.2".into(),
            last_seen: 1,
        }],
        sync_state::CONNECTED,
        Some("192.168.1.2"),
    );
    dev_b.know(
        &dev_c,
        server_c.port,
        vec![HostInfo {
            network_prefix_length: 8,
            host_address: LOOPBACK.into(),
            last_seen: 1,
        }],
        sync_state::CONNECTED,
        Some(LOOPBACK),
    );
    dev_b.know(
        &dev_d,
        13129,
        vec![HostInfo {
            network_prefix_length: 24,
            host_address: "192.168.1.99".into(),
            last_seen: 1,
        }],
        sync_state::CONNECTED,
        Some("192.168.1.99"),
    );
    dev_c.know(
        &dev_b,
        server_b.port,
        vec![HostInfo {
            network_prefix_length: 8,
            host_address: LOOPBACK.into(),
            last_seen: 1,
        }],
        sync_state::CONNECTED,
        Some(LOOPBACK),
    );
    wait_until(|| {
        manager_b.get_sync_handler(dev_a.id()).is_some()
            && manager_b.get_sync_handler(dev_c.id()).is_some()
            && manager_b.get_sync_handler(dev_d.id()).is_some()
            && manager_c.get_sync_handler(dev_b.id()).is_some()
    })
    .await;

    let push_from_a = FilePushService::new(
        PushClientApi::new(
            Arc::new(PasteClient::new(
                dev_a.id().into(),
                dev_a.secure_store.clone(),
            )),
            true,
        ),
        paths_a.clone(),
    );
    let addr_b = HostAndPort::new(LOOPBACK, server_b.port);

    // --- Case 1: Push relay (A -> B -> C via chunked FilePushService) ---
    let file_bytes: Vec<u8> = (0..(128 * 1024 + 37)).map(|i| (i % 251) as u8).collect();
    fs::write(root_a.path().join("report.bin"), &file_bytes).unwrap();
    let file_item = create::files(
        Vec::new(),
        Some(root_a.path().to_str().unwrap().into()),
        vec!["report.bin".into()],
        [(
            "report.bin".into(),
            FileInfoTree::File {
                size: file_bytes.len() as i64,
                hash: "report-hash".into(),
            },
        )]
        .into_iter()
        .collect(),
        None,
    );
    let mut paste_1 = PasteData {
        app_instance_id: dev_a.id().into(),
        paste_type: PasteType::FILE.code,
        size: file_item.size,
        hash: file_item.hash.clone(),
        paste_appear_item: Some(PasteItem::Files(file_item)),
        ..PasteData::default()
    };
    paste_1.id = dao_a
        .create_paste_data(&paste_1, Some(paste_state::LOADED))
        .unwrap();
    let hash_1 = paste_1.hash.clone();

    assert_eq!(
        push_from_a
            .push_files(paste_1, dev_b.id(), &addr_b)
            .await
            .unwrap(),
        FileSendOutcome::Pushed
    );

    wait_until(|| {
        dao_c
            .get_paste_data_list(10)
            .unwrap()
            .iter()
            .any(|row| row.hash == hash_1 && row.paste_state == paste_state::LOADED)
    })
    .await;
    let landed_c_1 = dao_c
        .get_paste_data_list(10)
        .unwrap()
        .into_iter()
        .find(|row| row.hash == hash_1)
        .unwrap();
    let landed_paths_1 = get_file_paths(
        landed_c_1.paste_appear_item.as_ref().unwrap(),
        dao_c.user_data_path_provider(),
    );
    assert_eq!(fs::read(&landed_paths_1[0]).unwrap(), file_bytes);

    // --- Case 2: Pull-fallback relay with scoped authorization ---
    // Stop C's push receiver so B's prepare_push gets PUSH_SESSION_REJECTED and falls back
    // to scoped pull grant + notify_file_pull -> C pulls chunks from B's /pull/file.
    push_sessions_c.stop();
    let image_bytes = b"\x89PNG\r\n\x1a\nrelayed-image-bytes-1234567890".to_vec();
    fs::write(root_a.path().join("shot.png"), &image_bytes).unwrap();
    let image_item = create::files(
        Vec::new(),
        Some(root_a.path().to_str().unwrap().into()),
        vec!["shot.png".into()],
        [(
            "shot.png".into(),
            FileInfoTree::File {
                size: image_bytes.len() as i64,
                hash: "shot-hash".into(),
            },
        )]
        .into_iter()
        .collect(),
        None,
    );
    let mut paste_2 = PasteData {
        app_instance_id: dev_a.id().into(),
        paste_type: PasteType::IMAGE.code,
        size: image_item.size,
        hash: image_item.hash.clone(),
        paste_appear_item: Some(PasteItem::Images(image_item)),
        ..PasteData::default()
    };
    paste_2.id = dao_a
        .create_paste_data(&paste_2, Some(paste_state::LOADED))
        .unwrap();
    let hash_2 = paste_2.hash.clone();

    assert_eq!(
        push_from_a
            .push_files(paste_2, dev_b.id(), &addr_b)
            .await
            .unwrap(),
        FileSendOutcome::Pushed
    );

    wait_until(|| {
        dao_c
            .get_paste_data_list(10)
            .unwrap()
            .iter()
            .any(|row| row.hash == hash_2 && row.paste_state == paste_state::LOADED)
    })
    .await;
    let landed_c_2 = dao_c
        .get_paste_data_list(10)
        .unwrap()
        .into_iter()
        .find(|row| row.hash == hash_2)
        .unwrap();
    let landed_paths_2 = get_file_paths(
        landed_c_2.paste_appear_item.as_ref().unwrap(),
        dao_c.user_data_path_provider(),
    );
    assert_eq!(fs::read(&landed_paths_2[0]).unwrap(), image_bytes);

    // Unauthorized peer D (which was NOT granted pull access for B's relayed remote paste)
    // must be denied by B's /pull/file!
    let relayed_on_b = dao_b
        .get_paste_data_list(10)
        .unwrap()
        .into_iter()
        .find(|row| row.hash == hash_2)
        .unwrap();
    let pull_from_d = PullClientApi::new(
        Arc::new(PasteClient::new(
            dev_d.id().into(),
            dev_d.secure_store.clone(),
        )),
        true,
    );
    let d_err = pull_from_d
        .pull_file_chunk(
            &PullFileRequest {
                id: relayed_on_b.id,
                chunk_index: 0,
            },
            dev_b.id(),
            &addr_b,
            image_bytes.len(),
        )
        .await
        .unwrap_err();
    assert_eq!(
        d_err.error_code(),
        Some(StandardErrorCode::NOT_FOUND_FILES_INDEX.code())
    );

    relay_worker_b.abort();
    pull_c.stop_downloads().await;
    manager_b.stop();
    manager_c.stop();
}

#[tokio::test]
async fn encrypted_live_paste_enforcement_rejects_plaintext_and_client_retries_and_caches() {
    use crate::config::AppConfig;
    use crate::net::ws::WsSessionManager;

    let receiver = Device::new("receiver");
    let sender = Device::new("sender");
    receiver.pair(&sender);
    receiver.know_as(sender.id(), 1, Vec::new(), sync_state::CONNECTED, None);

    let recv_dao = dao(&receiver);
    let recv_manager = receiver.sync_manager();
    recv_manager.start();
    wait_until(|| recv_manager.get_sync_handler(sender.id()).is_some()).await;

    let plaintext_hits = Arc::new(AtomicUsize::new(0));
    let plaintext_hits_counter = plaintext_hits.clone();
    let sessions = Arc::new(PushSessionManager::new(
        recv_dao.clone(),
        Arc::new(UserDataPathProvider::new("unused".into())),
        receiver.secure_store.secure_key_pair().clone(),
        &AppConfig::default(),
    ));
    let routes = paste_routing(Arc::new(
        PasteRouting::new(
            receiver.id().into(),
            recv_manager.clone(),
            recv_dao.clone(),
            8,
            sessions,
        )
        .with_encrypt_sync(true),
    ))
    .layer(middleware::from_fn(
        move |req: Request, next: axum::middleware::Next| {
            let hits = plaintext_hits_counter.clone();
            async move {
                if req.headers().get(HEADER_SECURE).is_none() {
                    hits.fetch_add(1, Ordering::SeqCst);
                }
                next.run(req).await
            }
        },
    ));
    let server = receiver.serve_routes(recv_manager.clone(), routes).await;

    // 1. Direct unencrypted POST /sync/paste is rejected with DECRYPT_FAIL and stores nothing.
    let plain_http = reqwest::Client::builder().no_proxy().build().unwrap();
    let resp = plain_http
        .post(HostAndPort::new(LOOPBACK, server.port).url("sync/paste"))
        .header(HEADER_APP_INSTANCE_ID, sender.id())
        .header(HEADER_TARGET_APP_INSTANCE_ID, receiver.id())
        .json(&text(1, "unencrypted-attack"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        resp.json::<FailResponse>().await.unwrap().error_code,
        StandardErrorCode::DECRYPT_FAIL.code()
    );
    assert!(recv_dao.get_paste_data_list(10).unwrap().is_empty());

    // 2. PasteSyncService with local enable_encrypt_sync = false retries encrypted once on
    //    DECRYPT_FAIL, caches the peer on PasteClient, and skips plaintext on subsequent sends.
    plaintext_hits.store(0, Ordering::SeqCst);
    sender.know(
        &receiver,
        server.port,
        Vec::new(),
        sync_state::CONNECTED,
        Some(LOOPBACK),
    );
    let sender_dao = dao(&sender);
    let mut sender_cfg = AppConfig::default();
    sender_cfg.sync.enable_encrypt_sync = false;
    let sender_client = Arc::new(PasteClient::new(
        sender.id().into(),
        sender.secure_store.clone(),
    ));
    let (sender_sync, _jobs) = PasteSyncService::new(
        sender.id().into(),
        sender_dao.clone(),
        sender.dao.clone(),
        sender_client,
        Arc::new(WsSessionManager::default()),
        &sender_cfg,
    );
    let first_id = sender_dao
        .create_paste_data(
            &PasteData {
                app_instance_id: sender.id().into(),
                ..text(10, "first-secret")
            },
            Some(paste_state::LOADED),
        )
        .unwrap();
    let second_id = sender_dao
        .create_paste_data(
            &PasteData {
                app_instance_id: sender.id().into(),
                ..text(11, "second-secret")
            },
            Some(paste_state::LOADED),
        )
        .unwrap();

    sender_sync
        .send_local(first_id, receiver.id())
        .await
        .unwrap();
    assert_eq!(
        plaintext_hits.load(Ordering::SeqCst),
        1,
        "first live paste tries plaintext once then retries encrypted"
    );

    sender_sync
        .send_local(second_id, receiver.id())
        .await
        .unwrap();
    assert_eq!(
        plaintext_hits.load(Ordering::SeqCst),
        1,
        "cached encrypted peer must skip plaintext round-trip on subsequent live pastes"
    );
    assert_eq!(recv_dao.get_paste_data_list(10).unwrap().len(), 2);

    // 3. Large (1 MiB) live text paste from an uncached PasteSyncService must also reliably
    //    receive DECRYPT_FAIL (bounded server drain avoids TCP RST) and retry encrypted.
    let uncached_sender_client = Arc::new(PasteClient::new(
        sender.id().into(),
        sender.secure_store.clone(),
    ));
    let (uncached_sender_sync, _jobs2) = PasteSyncService::new(
        sender.id().into(),
        sender_dao.clone(),
        sender.dao.clone(),
        uncached_sender_client.clone(),
        Arc::new(WsSessionManager::default()),
        &sender_cfg,
    );
    let large_text_id = sender_dao
        .create_paste_data(
            &PasteData {
                app_instance_id: sender.id().into(),
                ..text(12, &"L".repeat(1024 * 1024))
            },
            Some(paste_state::LOADED),
        )
        .unwrap();
    uncached_sender_sync
        .send_local(large_text_id, receiver.id())
        .await
        .unwrap();
    assert_eq!(recv_dao.get_paste_data_list(10).unwrap().len(), 3);

    // 4. Once HTTP has cached that `receiver` requires encryption, falling back to an
    //    authenticated v3 `ws://` session (and reusing the cached reverse channel) must send
    //    encrypted WebSocket PASTE_PUSH frames (`header.encrypted == true`).
    use crate::net::ws::{WsClientConnector, ws_routing};
    use crosspaste_core::net::ws::{
        WsAuthChallenge, WsAuthProof, WsEnvelopeHeader, capability, message_type,
    };
    use crosspaste_crypto::pairing::CanonicalWriter;
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message as TMsg;

    let sender_ws_sessions = Arc::new(WsSessionManager::default());
    let sender_ws_connector = WsClientConnector::new(
        sender.app_info.clone(),
        sender.secure_store.clone(),
        sender_ws_sessions.clone(),
    );
    let sender_ws_server = crate::sync::test_support::serve(ws_routing(sender_ws_connector)).await;

    let (mut ws_socket, _) = tokio_tungstenite::connect_async(format!(
        "ws://{LOOPBACK}:{}/ws/sync?appInstanceId={}&targetAppInstanceId={}&authVersion=1",
        sender_ws_server.port,
        receiver.id(),
        sender.id(),
    ))
    .await
    .unwrap();
    let recv_processor = receiver
        .secure_store
        .get_message_processor(sender.id())
        .unwrap();
    let session_id = {
        let Some(Ok(TMsg::Text(_))) = ws_socket.next().await else {
            panic!("expected challenge header");
        };
        let Some(Ok(TMsg::Binary(body))) = ws_socket.next().await else {
            panic!("expected challenge body");
        };
        let challenge: WsAuthChallenge = serde_json::from_slice(&body).unwrap();
        let client_input = CanonicalWriter::new("crosspaste-ws-handshake-v1")
            .string(1, "client-proof")
            .string(2, receiver.id())
            .string(3, sender.id())
            .string(4, &challenge.session_id)
            .bytes(5, &challenge.nonce)
            .build();
        let proof = WsAuthProof {
            authentication_code: recv_processor.authentication_code(&client_input).to_vec(),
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
        // Read AUTH_ACK (2 frames).
        let _ = ws_socket.next().await.unwrap().unwrap();
        let _ = ws_socket.next().await.unwrap().unwrap();
        challenge.session_id
    };
    wait_until(|| sender_ws_sessions.is_connected(receiver.id())).await;

    // Stop the receiver's HTTP server and bind an unreachable port so `send_local` falls back
    // to WS while `uncached_sender_client` already has `receiver` cached as requiring encryption.
    drop(server);
    let dead_listener = std::net::TcpListener::bind((LOOPBACK, 0)).unwrap();
    let dead_port = dead_listener.local_addr().unwrap().port();
    drop(dead_listener);
    sender.know(
        &receiver,
        dead_port,
        Vec::new(),
        sync_state::CONNECTED,
        Some(LOOPBACK),
    );
    let (ws_fallback_sync, _jobs3) = PasteSyncService::new(
        sender.id().into(),
        sender_dao.clone(),
        sender.dao.clone(),
        uncached_sender_client,
        sender_ws_sessions.clone(),
        &sender_cfg,
    );
    let ws_paste_1 = sender_dao
        .create_paste_data(
            &PasteData {
                app_instance_id: sender.id().into(),
                ..text(13, "ws-fallback-secret-1")
            },
            Some(paste_state::LOADED),
        )
        .unwrap();
    let ws_paste_2 = sender_dao
        .create_paste_data(
            &PasteData {
                app_instance_id: sender.id().into(),
                ..text(14, "ws-cached-secret-2")
            },
            Some(paste_state::LOADED),
        )
        .unwrap();

    // Expect two WS PASTE_PUSH deliveries: first via HTTP->WS fallback, second via cached reverse WS.
    let recv_id = receiver.id().to_owned();
    let send_id = sender.id().to_owned();
    let responder_task = tokio::spawn(async move {
        let mut encrypted_flags = Vec::new();
        for idx in 0..2i64 {
            let Some(Ok(TMsg::Text(hdr_json))) = ws_socket.next().await else {
                panic!("expected PASTE_PUSH header");
            };
            let hdr: WsEnvelopeHeader = serde_json::from_str(&hdr_json).unwrap();
            assert_eq!(hdr.kind, message_type::PASTE_PUSH);
            encrypted_flags.push(hdr.encrypted);
            let Some(Ok(TMsg::Binary(payload))) = ws_socket.next().await else {
                panic!("expected PASTE_PUSH payload");
            };
            assert!(
                recv_processor.decrypt(&payload).is_ok(),
                "WS payload must decrypt with shared key"
            );
            let mut ack = WsEnvelopeHeader::new(message_type::PASTE_PUSH_ACK);
            ack.request_id = hdr.request_id.clone();
            ack.auth_session_id = Some(session_id.clone());
            ack.auth_sequence = Some(idx);
            let mac_input = CanonicalWriter::new("crosspaste-ws-envelope-v1")
                .string(1, &session_id)
                .long(2, idx)
                .string(3, &recv_id)
                .string(4, &send_id)
                .string(5, &ack.kind)
                .int(6, 0)
                .string(7, ack.request_id.as_deref().unwrap_or_default())
                .bytes(8, &[])
                .build();
            ack.authentication_code = Some(recv_processor.authentication_code(&mac_input).to_vec());
            ws_socket
                .send(TMsg::Text(serde_json::to_string(&ack).unwrap().into()))
                .await
                .unwrap();
        }
        encrypted_flags
    });

    ws_fallback_sync
        .send_local(ws_paste_1, receiver.id())
        .await
        .unwrap();
    ws_fallback_sync
        .send_local(ws_paste_2, receiver.id())
        .await
        .unwrap();
    let flags = responder_task.await.unwrap();
    assert_eq!(
        flags,
        vec![true, true],
        "both HTTP->WS fallback and cached reverse-channel WS must encrypt frames for cached encrypted peer"
    );

    sender_ws_sessions.stop().await;
    recv_manager.stop();
}

/// Regression tests for `#5355` client non-TLS retry guards and per-peer cache hygiene:
/// 1. When the local client does NOT hold the peer's paired crypt public key
///    (`can_retry_encrypted_plaintext == false`), receiving `DECRYPT_FAIL` on non-TLS must NOT
///    issue an encrypted retry and must NOT cache the peer (1 request total across
///    `PasteSyncService`, `PullClientApi::pull_icon`, and `PushClientApi::prepare_push`).
/// 2. When the local client holds a key, but the server revoked the peer's credentials (or keys
///    diverged), each API attempts at most 1 plaintext + 1 encrypted retry, returns the error,
///    and does NOT poison `PasteClient::encrypted_peers`.
/// 3. `invalidate_peer_tls_pool` and `SecureStore::delete_crypt_public_key` evict cached
///    `peer_requires_encrypt_sync` entries.
#[tokio::test]
async fn non_tls_retry_requires_local_key_bounds_revoked_peer_and_evicts_cache() {
    use crate::config::AppConfig;
    use crate::net::client_api::push::PushClientApi;
    use crate::net::ws::WsSessionManager;

    let receiver = Device::new("receiver");
    let sender = Device::new("sender");
    receiver.pair(&sender);
    receiver.know_as(sender.id(), 1, Vec::new(), sync_state::CONNECTED, None);

    let recv_storage = tempfile::tempdir().unwrap();
    let recv_paths = Arc::new(UserDataPathProvider::new(recv_storage.path().into()));
    let recv_dao = Arc::new(SqlPasteDao::new(
        receiver.app_info.clone(),
        receiver.database.clone(),
        recv_paths.clone(),
    ));
    SourceIcon::new(&recv_paths, receiver.id(), "RetryIcon")
        .unwrap()
        .store(b"retry-icon-bytes")
        .unwrap();

    let recv_manager = receiver.sync_manager();
    recv_manager.start();
    wait_until(|| recv_manager.get_sync_handler(sender.id()).is_some()).await;

    let total_hits = Arc::new(AtomicUsize::new(0));
    let secure_hits = Arc::new(AtomicUsize::new(0));
    let total_hits_mw = total_hits.clone();
    let secure_hits_mw = secure_hits.clone();

    let sessions = Arc::new(PushSessionManager::new(
        recv_dao.clone(),
        recv_paths.clone(),
        receiver.secure_store.secure_key_pair().clone(),
        &AppConfig::default(),
    ));
    let routes = paste_routing(Arc::new(
        PasteRouting::new(
            receiver.id().into(),
            recv_manager.clone(),
            recv_dao.clone(),
            8,
            sessions,
        )
        .with_encrypt_sync(true),
    ))
    .merge(pull_routing(Arc::new(
        PullRouting::new(
            receiver.id().into(),
            recv_dao.clone(),
            recv_manager.clone(),
            PasteSyncConfig::default(),
        )
        .with_encrypt_sync(true),
    )))
    .layer(middleware::from_fn(
        move |req: Request, next: axum::middleware::Next| {
            let total = total_hits_mw.clone();
            let secure = secure_hits_mw.clone();
            async move {
                total.fetch_add(1, Ordering::SeqCst);
                if req.headers().get(HEADER_SECURE).is_some() {
                    secure.fetch_add(1, Ordering::SeqCst);
                }
                next.run(req).await
            }
        },
    ));
    let server = receiver.serve_routes(recv_manager.clone(), routes).await;
    let addr = HostAndPort::new(LOOPBACK, server.port);

    // 1. Keyless local client: receives DECRYPT_FAIL over non-TLS, must NOT retry encrypted and
    //    must NOT cache the peer.
    let keyless_sender = Device::new(sender.id());
    keyless_sender.know(
        &receiver,
        server.port,
        Vec::new(),
        sync_state::CONNECTED,
        Some(LOOPBACK),
    );
    let keyless_client = Arc::new(PasteClient::new(
        sender.id().into(),
        keyless_sender.secure_store.clone(),
    ));
    let keyless_dao = dao(&keyless_sender);
    let keyless_paste_id = keyless_dao
        .create_paste_data(
            &PasteData {
                app_instance_id: sender.id().into(),
                ..text(1, "keyless-no-retry")
            },
            Some(paste_state::LOADED),
        )
        .unwrap();
    let mut cfg = AppConfig::default();
    cfg.sync.enable_encrypt_sync = false;
    let (keyless_sync, _jobs) = PasteSyncService::new(
        sender.id().into(),
        keyless_dao,
        keyless_sender.dao.clone(),
        keyless_client.clone(),
        Arc::new(WsSessionManager::default()),
        &cfg,
    );
    let keyless_pull = PullClientApi::new(keyless_client.clone(), false);
    let keyless_push = PushClientApi::new(keyless_client.clone(), false);

    total_hits.store(0, Ordering::SeqCst);
    secure_hits.store(0, Ordering::SeqCst);
    let err = keyless_sync
        .send_local(keyless_paste_id, receiver.id())
        .await
        .unwrap_err();
    assert_eq!(
        err.error_code(),
        Some(StandardErrorCode::DECRYPT_FAIL.code())
    );
    assert_eq!(total_hits.load(Ordering::SeqCst), 1);
    assert_eq!(secure_hits.load(Ordering::SeqCst), 0);
    assert!(!keyless_client.peer_requires_encrypt_sync(receiver.id()));

    total_hits.store(0, Ordering::SeqCst);
    secure_hits.store(0, Ordering::SeqCst);
    let err = keyless_pull
        .pull_icon("RetryIcon", receiver.id(), &addr)
        .await
        .unwrap_err();
    assert_eq!(
        err.error_code(),
        Some(StandardErrorCode::DECRYPT_FAIL.code())
    );
    assert_eq!(total_hits.load(Ordering::SeqCst), 1);
    assert_eq!(secure_hits.load(Ordering::SeqCst), 0);
    assert!(!keyless_client.peer_requires_encrypt_sync(receiver.id()));

    total_hits.store(0, Ordering::SeqCst);
    secure_hits.store(0, Ordering::SeqCst);
    let err = keyless_push
        .prepare_push(&file(), receiver.id(), &addr)
        .await
        .unwrap_err();
    assert_eq!(
        err.error_code(),
        Some(StandardErrorCode::DECRYPT_FAIL.code())
    );
    assert_eq!(total_hits.load(Ordering::SeqCst), 1);
    assert_eq!(secure_hits.load(Ordering::SeqCst), 0);
    assert!(!keyless_client.peer_requires_encrypt_sync(receiver.id()));

    // 2. Cache eviction via `invalidate_peer_tls_pool` and `delete_crypt_public_key`.
    let paired_client = Arc::new(PasteClient::new(
        sender.id().into(),
        sender.secure_store.clone(),
    ));
    let paired_pull = PullClientApi::new(paired_client.clone(), false);
    assert_eq!(
        paired_pull
            .pull_icon("RetryIcon", receiver.id(), &addr)
            .await
            .unwrap(),
        b"retry-icon-bytes"
    );
    assert!(paired_client.peer_requires_encrypt_sync(receiver.id()));
    paired_client.invalidate_peer_tls_pool(receiver.id());
    assert!(!paired_client.peer_requires_encrypt_sync(receiver.id()));

    // Re-populate cache, then delete local crypt key: transport_revision pruning clears cache.
    assert_eq!(
        paired_pull
            .pull_icon("RetryIcon", receiver.id(), &addr)
            .await
            .unwrap(),
        b"retry-icon-bytes"
    );
    assert!(paired_client.peer_requires_encrypt_sync(receiver.id()));
    sender
        .secure_store
        .delete_crypt_public_key(receiver.id())
        .unwrap();
    assert!(!paired_client.peer_requires_encrypt_sync(receiver.id()));

    // Restore sender's key for receiver, then revoke sender's key on the SERVER side so every
    // request deterministically returns DECRYPT_FAIL (both plaintext and encrypted).
    sender
        .secure_store
        .save_crypt_public_key(
            receiver.id(),
            &receiver
                .secure_store
                .secure_key_pair()
                .crypt_public_key_bytes(),
        )
        .unwrap();
    receiver
        .secure_store
        .delete_crypt_public_key(sender.id())
        .unwrap();

    // 3. Bounded retry (1 plaintext + 1 encrypted) without poisoning `encrypted_peers`.
    let paired_push = PushClientApi::new(paired_client.clone(), false);
    sender.know(
        &receiver,
        server.port,
        Vec::new(),
        sync_state::CONNECTED,
        Some(LOOPBACK),
    );
    let sender_dao = dao(&sender);
    let sender_paste_id = sender_dao
        .create_paste_data(
            &PasteData {
                app_instance_id: sender.id().into(),
                ..text(2, "revoked-on-server")
            },
            Some(paste_state::LOADED),
        )
        .unwrap();
    let (paired_sync, _jobs2) = PasteSyncService::new(
        sender.id().into(),
        sender_dao,
        sender.dao.clone(),
        paired_client.clone(),
        Arc::new(WsSessionManager::default()),
        &cfg,
    );

    total_hits.store(0, Ordering::SeqCst);
    secure_hits.store(0, Ordering::SeqCst);
    let err = paired_sync
        .send_local(sender_paste_id, receiver.id())
        .await
        .unwrap_err();
    assert_eq!(
        err.error_code(),
        Some(StandardErrorCode::DECRYPT_FAIL.code())
    );
    assert_eq!(total_hits.load(Ordering::SeqCst), 2);
    assert_eq!(secure_hits.load(Ordering::SeqCst), 1);
    assert!(!paired_client.peer_requires_encrypt_sync(receiver.id()));

    total_hits.store(0, Ordering::SeqCst);
    secure_hits.store(0, Ordering::SeqCst);
    let err = paired_pull
        .pull_icon("RetryIcon", receiver.id(), &addr)
        .await
        .unwrap_err();
    assert_eq!(
        err.error_code(),
        Some(StandardErrorCode::DECRYPT_FAIL.code())
    );
    assert_eq!(total_hits.load(Ordering::SeqCst), 2);
    assert_eq!(secure_hits.load(Ordering::SeqCst), 1);
    assert!(!paired_client.peer_requires_encrypt_sync(receiver.id()));

    total_hits.store(0, Ordering::SeqCst);
    secure_hits.store(0, Ordering::SeqCst);
    let err = paired_push
        .prepare_push(&file(), receiver.id(), &addr)
        .await
        .unwrap_err();
    assert_eq!(
        err.error_code(),
        Some(StandardErrorCode::DECRYPT_FAIL.code())
    );
    assert_eq!(total_hits.load(Ordering::SeqCst), 2);
    assert_eq!(secure_hits.load(Ordering::SeqCst), 1);
    assert!(!paired_client.peer_requires_encrypt_sync(receiver.id()));

    recv_manager.stop();
}
