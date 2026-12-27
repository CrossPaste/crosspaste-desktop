use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use crosspaste_core::dto::push::ICON_PUSH_PREFIX;
use crosspaste_core::dto::push::PushPrepareResponse;
use crosspaste_core::net::fail::FailResponse;
use crosspaste_core::paste::{FileInfoTree, PasteItem, PasteType, create};
use crosspaste_storage::paste::SqlPasteDao;
use crosspaste_storage::paste::files::get_file_paths;
use crosspaste_storage::path::{AppFileType, UserDataPathProvider};
use crosspaste_storage::sync::{SyncRuntimeInfo, sync_state};
use serde::de::DeserializeOwned;

use super::*;
use crate::config::{AppConfig, PasteSyncConfig};
use crate::net::HostAndPort;
use crate::net::client_api::pull::PullClientApi;
use crate::net::client_api::push::PushClientApi;
use crate::net::paste_client::{
    HEADER_APP_INSTANCE_ID, HEADER_SECURE, HEADER_TARGET_APP_INSTANCE_ID, PasteClient,
};
use crate::routing::paste::paste_routing;
use crate::routing::pull::{PullRouting, pull_routing};
use crate::sync::file_push_service::{FilePushService, FileSendOutcome};
use crate::sync::files_index::CHUNK_SIZE;
use crate::sync::paste_pull_service::PastePullService;
use crate::sync::test_support::{Device, LOOPBACK, Served, host, wait_until};

struct Fixture {
    desktop: Device,
    phone: Device,
    _storage: tempfile::TempDir,
    paths: Arc<UserDataPathProvider>,
    dao: Arc<SqlPasteDao>,
    sessions: Arc<PushSessionManager>,
    manager: Arc<crate::sync::sync_manager::SyncManager>,
    server: Served,
    client: reqwest::Client,
    secure: bool,
    icon_uploads: Arc<AtomicUsize>,
    pull: Arc<PastePullService>,
}

impl Fixture {
    async fn new(secure: bool) -> Self {
        Self::with_icon_uploads(secure, false).await
    }

    async fn with_icon_uploads(secure: bool, reject_icon: bool) -> Self {
        Self::with_config(secure, reject_icon, &AppConfig::default(), None).await
    }

    async fn with_config(
        secure: bool,
        reject_icon: bool,
        config: &AppConfig,
        downloads: Option<PathBuf>,
    ) -> Self {
        let desktop = Device::new("desktop");
        let phone = Device::new("phone");
        desktop.pair(&phone);
        desktop
            .secure_store
            .save_crypt_public_key(
                "tablet",
                &crosspaste_crypto::SecureKeyPair::generate().crypt_public_key_bytes(),
            )
            .unwrap();
        for peer in [phone.id(), "tablet"] {
            desktop.know_as(peer, 1, Vec::new(), sync_state::DISCONNECTED, None);
        }
        let storage = tempfile::tempdir().unwrap();
        let paths = Arc::new(UserDataPathProvider::new(storage.path().to_path_buf()));
        let dao = Arc::new(SqlPasteDao::new(
            desktop.app_info.clone(),
            desktop.database.clone(),
            paths.clone(),
        ));
        let sessions = PushSessionManager::new(
            dao.clone(),
            paths.clone(),
            desktop.secure_store.secure_key_pair().clone(),
            config,
        );
        let sessions = Arc::new(match downloads {
            Some(downloads) => sessions.with_downloads(downloads),
            None => sessions,
        });
        let manager = desktop.sync_manager();
        manager.start();
        wait_until(|| {
            manager.get_sync_handler("tablet").is_some()
                && manager.get_sync_handler(phone.id()).is_some()
        })
        .await;
        let pull = Arc::new(PastePullService::new(
            dao.clone(),
            PullClientApi::new(
                Arc::new(PasteClient::new(
                    desktop.id().into(),
                    desktop.secure_store.clone(),
                )),
                secure,
            ),
            manager.clone(),
            &crate::config::AppConfig::default(),
        ));
        let icon_uploads = Arc::new(AtomicUsize::new(0));
        let routes = paste_routing(Arc::new(
            PasteRouting::new(
                desktop.id().into(),
                manager.clone(),
                dao.clone(),
                8,
                sessions.clone(),
            )
            .with_file_pull(pull.clone()),
        ))
        .layer(axum::middleware::from_fn({
            let icon_uploads = icon_uploads.clone();
            move |request: Request, next: axum::middleware::Next| {
                let icon_uploads = icon_uploads.clone();
                async move {
                    if request.uri().path().starts_with(ICON_PUSH_PREFIX) {
                        icon_uploads.fetch_add(1, Ordering::Relaxed);
                        if reject_icon {
                            return fail_response(Code::UNKNOWN_ERROR);
                        }
                    }
                    next.run(request).await
                }
            }
        }));
        let server = desktop.serve_routes(manager.clone(), routes).await;
        Self {
            desktop,
            phone,
            _storage: storage,
            paths,
            dao,
            sessions,
            manager,
            server,
            client: reqwest::Client::builder().no_proxy().build().unwrap(),
            secure,
            icon_uploads,
            pull,
        }
    }

    fn request(&self, path: &str, peer: &str) -> reqwest::RequestBuilder {
        let request = self
            .client
            .post(HostAndPort::new(LOOPBACK, self.server.port).url(path))
            .header(HEADER_APP_INSTANCE_ID, peer)
            .header(HEADER_TARGET_APP_INSTANCE_ID, self.desktop.id());
        if self.secure {
            request.header(HEADER_SECURE, "1")
        } else {
            request
        }
    }

    fn body(
        &self,
        request: reqwest::RequestBuilder,
        body: Vec<u8>,
        content_type: &str,
    ) -> reqwest::RequestBuilder {
        if self.secure {
            let processor = self
                .phone
                .secure_store
                .get_message_processor(self.desktop.id())
                .unwrap();
            // Kotlin sends one encrypted request body with JSON content type, including
            // binary chunks. Length-prefixed records are only for binary responses.
            request
                .header("content-type", "application/json")
                .body(processor.encrypt(&body))
        } else {
            request.header("content-type", content_type).body(body)
        }
    }

    async fn decode<T: DeserializeOwned>(&self, response: reqwest::Response) -> T {
        assert_eq!(response.status(), StatusCode::OK);
        let body = response.bytes().await.unwrap();
        let body = if self.secure {
            self.phone
                .secure_store
                .get_message_processor(self.desktop.id())
                .unwrap()
                .decrypt(&body)
                .unwrap()
        } else {
            body.to_vec()
        };
        serde_json::from_slice(&body).unwrap()
    }

    async fn prepare(&self, paste: &PasteData) -> reqwest::Response {
        self.body(
            self.request("sync/paste", self.phone.id())
                .header(headers::SYNC_MODE, headers::SYNC_MODE_PUSH),
            serde_json::to_vec(paste).unwrap(),
            "application/json",
        )
        .send()
        .await
        .unwrap()
    }

    async fn chunk(
        &self,
        session: &PushPrepareResponse,
        index: i32,
        bytes: Vec<u8>,
    ) -> reqwest::Response {
        self.body(
            self.request("sync/file/push", self.phone.id())
                .header(headers::PASTE_ID, session.paste_id)
                .header(headers::SESSION_TOKEN, &session.session_token)
                .header(headers::CHUNK_INDEX, index),
            bytes,
            "application/octet-stream",
        )
        .send()
        .await
        .unwrap()
    }

    async fn complete(&self, id: i64, token: &str, peer: &str) -> reqwest::Response {
        self.request("sync/paste/push/complete", peer)
            .header(headers::PASTE_ID, id)
            .header(headers::SESSION_TOKEN, token)
            .send()
            .await
            .unwrap()
    }

    fn file_paths(&self, id: i64) -> Vec<PathBuf> {
        let paste = self.dao.get_no_delete_paste_data(id).unwrap().unwrap();
        get_file_paths(paste.paste_appear_item.as_ref().unwrap(), &self.paths)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.manager.stop();
    }
}

fn file(size: usize) -> FileInfoTree {
    FileInfoTree::File {
        size: size as i64,
        hash: format!("file-{size}"),
    }
}

fn paste<const N: usize>(id: i64, image: bool, entries: [(&str, FileInfoTree); N]) -> PasteData {
    let item = create::files(
        Vec::new(),
        None,
        entries
            .iter()
            .map(|(name, _)| format!("sender\\old-coordinate\\{name}"))
            .collect(),
        entries
            .into_iter()
            .map(|(name, tree)| (name.into(), tree))
            .collect(),
        None,
    );
    let paste_type = if image {
        PasteType::IMAGE
    } else {
        PasteType::FILE
    };
    PasteData {
        id,
        app_instance_id: "phone".into(),
        remote: true,
        size: item.size,
        hash: item.hash.clone(),
        paste_type: paste_type.code,
        paste_appear_item: Some(if image {
            PasteItem::Images(item)
        } else {
            PasteItem::Files(item)
        }),
        ..PasteData::default()
    }
}

async fn assert_error(response: reqwest::Response, code: Code) {
    assert!(!response.status().is_success());
    assert_eq!(
        response.json::<FailResponse>().await.unwrap().error_code,
        code.code()
    );
}

#[tokio::test]
async fn rust_sender_transfers_plain_files_and_secure_images() {
    for secure in [false, true] {
        let receiver = Fixture::new(secure).await;
        let storage = tempfile::tempdir().unwrap();
        let paths = Arc::new(UserDataPathProvider::new(storage.path().into()));
        let service = FilePushService::new(
            PushClientApi::new(
                Arc::new(PasteClient::new(
                    receiver.phone.id().into(),
                    receiver.phone.secure_store.clone(),
                )),
                secure,
            ),
            paths.clone(),
        );
        let expected: Vec<_> = (0..CHUNK_SIZE + 37).map(|i| (i % 251) as u8).collect();
        let extra = b"cross-file boundary";
        fs::write(storage.path().join("z-first.bin"), &expected).unwrap();
        fs::create_dir(storage.path().join("nested")).unwrap();
        fs::write(storage.path().join("nested/a"), extra).unwrap();
        fs::write(storage.path().join("nested/z"), []).unwrap();
        let mut source = paste(
            42,
            secure,
            [
                ("z-first.bin", file(expected.len())),
                (
                    "nested",
                    FileInfoTree::Dir {
                        tree: [("z".into(), file(0)), ("a".into(), file(extra.len()))]
                            .into_iter()
                            .collect(),
                        size: extra.len() as i64,
                        hash: "nested".into(),
                    },
                ),
            ],
        );
        let (PasteItem::Files(files) | PasteItem::Images(files)) =
            source.paste_appear_item.as_mut().unwrap()
        else {
            unreachable!()
        };
        files.base_path = Some(storage.path().to_str().unwrap().into());
        files.relative_path_list = vec!["z-first.bin".into(), "nested".into()];
        source.remote = false;
        let app = "File App % é";
        let icon_bytes = b"source icon bytes";
        source.source = Some(app.into());
        SourceIcon::new(&paths, receiver.phone.id(), app)
            .unwrap()
            .store(icon_bytes)
            .unwrap();
        let address = HostAndPort::new(LOOPBACK, receiver.server.port);

        service
            .push_files(source, receiver.desktop.id(), &address)
            .await
            .unwrap();

        let row = receiver
            .dao
            .get_latest_loaded_paste_data()
            .unwrap()
            .unwrap();
        assert_eq!(
            row.paste_type,
            if secure {
                PasteType::IMAGE.code
            } else {
                PasteType::FILE.code
            }
        );
        assert!(row.remote);
        assert_eq!(row.app_instance_id, receiver.phone.id());
        assert_eq!(
            receiver.dao.pull_after_id(receiver.phone.id()).unwrap(),
            Some(42)
        );
        let files = receiver.file_paths(row.id);
        assert_eq!(fs::read(&files[0]).unwrap(), expected);
        assert_eq!(fs::read(files[1].join("a")).unwrap(), extra);
        assert_eq!(fs::read(files[1].join("z")).unwrap(), b"");
        assert_eq!(receiver.icon_uploads.load(Ordering::Relaxed), 1);
        let cached = SourceIcon::new(&receiver.paths, receiver.phone.id(), app).unwrap();
        assert_eq!(cached.read().unwrap(), icon_bytes);
        receiver.pull.stop_downloads().await;
    }
}

#[tokio::test]
async fn pushed_files_settle_when_the_icon_upload_fails_and_get_repairs_the_cache() {
    for secure in [false, true] {
        let receiver = Fixture::with_icon_uploads(secure, true).await;
        let storage = tempfile::tempdir().unwrap();
        let paths = Arc::new(UserDataPathProvider::new(storage.path().into()));
        let dao = Arc::new(SqlPasteDao::new(
            receiver.phone.app_info.clone(),
            receiver.phone.database.clone(),
            paths.clone(),
        ));
        let app = "fallback.editor";
        let icon_bytes = b"icon served by GET";
        SourceIcon::new(&paths, receiver.phone.id(), app)
            .unwrap()
            .store(icon_bytes)
            .unwrap();
        let manager = receiver.phone.sync_manager();
        let callback = receiver
            .phone
            .serve_routes(
                manager.clone(),
                pull_routing(Arc::new(PullRouting::new(
                    receiver.phone.id().into(),
                    dao,
                    manager.clone(),
                    PasteSyncConfig::default(),
                ))),
            )
            .await;
        receiver.desktop.know(
            &receiver.phone,
            callback.port,
            vec![host(LOOPBACK, 1)],
            sync_state::CONNECTED,
            Some(LOOPBACK),
        );
        receiver.phone.know(
            &receiver.desktop,
            receiver.server.port,
            vec![host(LOOPBACK, 1)],
            sync_state::CONNECTED,
            Some(LOOPBACK),
        );
        manager.start();
        wait_until(|| manager.get_sync_handler(receiver.desktop.id()).is_some()).await;
        wait_until(|| {
            let info = receiver
                .manager
                .get_sync_handler(receiver.phone.id())
                .unwrap()
                .current_sync_runtime_info();
            info.port == i32::from(callback.port) && info.connect_state == sync_state::CONNECTED
        })
        .await;

        let bytes = b"already committed file";
        fs::write(storage.path().join("one.bin"), bytes).unwrap();
        let mut data = paste(43, false, [("one.bin", file(bytes.len()))]);
        data.remote = false;
        data.source = Some(app.into());
        let Some(PasteItem::Files(item)) = data.paste_appear_item.as_mut() else {
            unreachable!()
        };
        item.base_path = Some(storage.path().to_str().unwrap().into());
        item.relative_path_list = vec!["one.bin".into()];
        let sender = FilePushService::new(
            PushClientApi::new(
                Arc::new(PasteClient::new(
                    receiver.phone.id().into(),
                    receiver.phone.secure_store.clone(),
                )),
                secure,
            ),
            paths,
        );
        assert_eq!(
            sender
                .push_files(
                    data,
                    receiver.desktop.id(),
                    &HostAndPort::new(LOOPBACK, receiver.server.port)
                )
                .await,
            Ok(FileSendOutcome::Pushed)
        );
        assert_eq!(receiver.icon_uploads.load(Ordering::Relaxed), 1);
        let loaded = receiver
            .dao
            .get_latest_loaded_paste_data()
            .unwrap()
            .unwrap();
        assert_eq!(fs::read(&receiver.file_paths(loaded.id)[0]).unwrap(), bytes);
        assert_eq!(
            receiver.dao.pull_after_id(receiver.phone.id()).unwrap(),
            Some(43)
        );
        let icon = SourceIcon::new(&receiver.paths, receiver.phone.id(), app).unwrap();
        wait_until(|| icon.is_cached().unwrap()).await;
        assert_eq!(icon.read().unwrap(), icon_bytes);
        receiver.pull.stop_downloads().await;
        manager.stop();
    }
}

#[tokio::test]
async fn prepare_requests_missing_icons_and_complete_rechecks_the_cache() {
    let f = Fixture::new(false).await;
    SourceIcon::new(&f.paths, f.phone.id(), "cached")
        .unwrap()
        .store(b"existing icon")
        .unwrap();
    let icon_dir = f.paths.resolve(AppFileType::Icon).join(f.phone.id());
    fs::write(icon_dir.join("empty.png"), []).unwrap();
    fs::write(icon_dir.join("removed.png"), b"will be removed").unwrap();
    fs::File::create(icon_dir.join("oversized.png"))
        .unwrap()
        .set_len(MAX_ICON_SIZE as u64 + 1)
        .unwrap();
    for (id, (source, need_icon, fallback)) in [
        (None, false, None),
        (Some("../bad"), false, None),
        (Some("cached"), false, None),
        (Some("missing"), true, Some("missing")),
        (Some("empty"), true, Some("empty")),
        (Some("oversized"), true, Some("oversized")),
        (Some("filled"), true, None),
        (Some("removed"), false, Some("removed")),
    ]
    .into_iter()
    .enumerate()
    {
        let data = PasteData {
            source: source.map(str::to_owned),
            ..paste(id as i64 + 1, false, [("sample.bin", file(1))])
        };
        let response: PushPrepareResponse = f.decode(f.prepare(&data).await).await;
        assert_eq!(response.need_icon, need_icon, "{source:?}");
        assert_eq!(
            f.sessions
                .complete(response.paste_id, f.phone.id(), &response.session_token),
            Ok((vec![0], None))
        );
        if source == Some("filled") {
            fs::write(icon_dir.join("filled.png"), b"cached during push").unwrap();
        }
        if source == Some("removed") {
            fs::remove_file(icon_dir.join("removed.png")).unwrap();
        }
        assert_eq!(
            f.chunk(&response, 0, vec![1]).await.status(),
            StatusCode::OK
        );
        assert_eq!(
            f.sessions
                .complete(response.paste_id, f.phone.id(), &response.session_token),
            Ok((Vec::new(), fallback.map(str::to_owned))),
            "{source:?}"
        );
    }
}

#[tokio::test]
async fn icon_upload_rejects_wrong_peer_paths_keys_and_sizes_without_writing() {
    use axum::body::{Body, Bytes, to_bytes};
    use tower::ServiceExt;

    for secure in [false, true] {
        let f = Fixture::new(secure).await;
        let path = "sync/icon/push/Editor";
        let post = |path, bytes| {
            f.body(
                f.request(path, f.phone.id()),
                bytes,
                "application/octet-stream",
            )
            .send()
        };
        assert_error(
            post("sync/icon/push/invalid%2Fname", vec![1])
                .await
                .unwrap(),
            Code::NOT_FOUND_SOURCE,
        )
        .await;
        assert_error(
            f.request(path, "unknown").send().await.unwrap(),
            Code::NOT_FOUND_APP_INSTANCE_ID,
        )
        .await;
        let wrong_target = f
            .client
            .post(HostAndPort::new(LOOPBACK, f.server.port).url(path))
            .header(HEADER_APP_INSTANCE_ID, f.phone.id())
            .header(HEADER_TARGET_APP_INSTANCE_ID, "wrong")
            .send()
            .await
            .unwrap();
        assert_error(wrong_target, Code::NOT_MATCH_APP_INSTANCE_ID).await;
        if secure {
            let wrong_key = Device::new(f.phone.id());
            wrong_key.trust(f.desktop.id(), &f.desktop);
            let wrong = wrong_key
                .secure_store
                .get_message_processor(f.desktop.id())
                .unwrap();
            let receiver = f
                .desktop
                .secure_store
                .get_message_processor(f.phone.id())
                .unwrap();
            // A CBC message from a different key can coincidentally have valid padding.
            let body = (0..32)
                .map(|_| wrong.encrypt(b"icon"))
                .find(|ciphertext| receiver.decrypt(ciphertext).is_err())
                .unwrap();
            let response = f
                .request(path, f.phone.id())
                .header("content-type", "application/json")
                .body(body)
                .send()
                .await
                .unwrap();
            assert_error(response, Code::DECRYPT_FAIL).await;
        }
        for size in [MAX_ICON_SIZE as usize + 1, MAX_ICON_SIZE as usize + 64] {
            let response = post(path, vec![1; size]).await.unwrap();
            assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
            assert_error(response, Code::INVALID_PARAMETER).await;
        }
        let empty = post(path, Vec::new()).await.unwrap();
        assert_eq!(empty.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_error(empty, Code::INVALID_PARAMETER).await;
        let icon = SourceIcon::new(&f.paths, f.phone.id(), "Editor").unwrap();
        assert!(!icon.is_cached().unwrap());
        let bytes = vec![17; MAX_ICON_SIZE as usize];
        assert_eq!(
            post(path, bytes.clone()).await.unwrap().status(),
            StatusCode::OK
        );

        let router = paste_routing(Arc::new(PasteRouting::new(
            f.desktop.id().into(),
            f.manager.clone(),
            f.dao.clone(),
            8,
            f.sessions.clone(),
        )))
        .layer(axum::middleware::from_fn_with_state(
            f.desktop.secure_store.clone(),
            crate::net::plugin::server_encryption::server_encryption,
        ));
        let interrupted_body = || {
            Body::from_stream(futures_util::stream::iter([
                Ok(Bytes::from_static(b"partial")),
                Err(std::io::Error::other("interrupted")),
            ]))
        };
        for source in ["Editor", "Interrupted"] {
            let mut request = Request::post(format!("/sync/icon/push/{source}"))
                .header(HEADER_APP_INSTANCE_ID, f.phone.id())
                .header(HEADER_TARGET_APP_INSTANCE_ID, f.desktop.id());
            if secure {
                request = request.header(HEADER_SECURE, "1");
            }
            let response = router
                .clone()
                .oneshot(request.body(interrupted_body()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        }
        assert_eq!(icon.read().unwrap(), bytes);
        assert!(
            !SourceIcon::new(&f.paths, f.phone.id(), "Interrupted")
                .unwrap()
                .is_cached()
                .unwrap()
        );
        assert_eq!(
            f.paths
                .resolve(AppFileType::Icon)
                .join(f.phone.id())
                .read_dir()
                .unwrap()
                .count(),
            1
        );

        f.desktop
            .dao
            .update_allow_receive(&SyncRuntimeInfo {
                allow_receive: false,
                ..f.desktop.stored(f.phone.id())
            })
            .unwrap();
        wait_until(|| {
            !f.manager
                .get_sync_handler(f.phone.id())
                .unwrap()
                .current_sync_runtime_info()
                .allow_receive
        })
        .await;
        let unread = futures_util::stream::poll_fn(
            |_| -> std::task::Poll<Option<Result<Bytes, std::io::Error>>> {
                panic!("disabled icon upload must not read its body")
            },
        );
        let response = router
            .oneshot(
                Request::post("/sync/icon/push/Editor")
                    .header(HEADER_APP_INSTANCE_ID, f.phone.id())
                    .header(HEADER_TARGET_APP_INSTANCE_ID, f.desktop.id())
                    .header(HEADER_SECURE, "1")
                    .body(Body::from_stream(unread))
                    .unwrap(),
            )
            .await
            .unwrap();
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        assert_eq!(
            serde_json::from_slice::<FailResponse>(&body)
                .unwrap()
                .error_code,
            Code::SYNC_NOT_ALLOW_RECEIVE_BY_USER.code()
        );
    }
}

#[tokio::test]
async fn file_push_follows_kotlin_chunk_order_and_retries_missing_or_failed_chunks() {
    let external = tempfile::tempdir().unwrap();
    let base = crosspaste_storage::path::normalize_windows_verbatim_path(
        &external.path().canonicalize().unwrap(),
    );
    let mut config = AppConfig::default();
    config.sync.max_backup_file_size_mib = 1;
    config.sync.large_file_destination_path = base.to_str().unwrap().into();
    let f = Fixture::with_config(false, false, &config, None).await;
    let directory = FileInfoTree::Dir {
        tree: [("z".into(), file(3)), ("a".into(), file(4))]
            .into_iter()
            .collect(),
        size: 7,
        hash: "directory".into(),
    };
    let paste = paste(
        20,
        false,
        [
            ("z-first.bin", file(CHUNK_SIZE - 2)),
            ("a-dir", directory),
            ("empty", file(0)),
        ],
    );
    let session: PushPrepareResponse = f.decode(f.prepare(&paste).await).await;
    assert_eq!(
        (session.chunk_count, session.chunk_size),
        (2, CHUNK_SIZE as i64)
    );
    assert!(!session.need_icon);
    assert!(
        f.dao
            .get_loading_paste_data(session.paste_id)
            .unwrap()
            .is_some()
    );
    assert_error(f.prepare(&paste).await, Code::PUSH_SESSION_REJECTED).await;

    let response = f
        .complete(session.paste_id, "bad-token", f.phone.id())
        .await;
    assert_error(response, Code::NOT_FOUND_PUSH_SESSION).await;
    let oversized_token = "x".repeat(MAX_SESSION_TOKEN_LENGTH + 1);
    let response = f
        .complete(session.paste_id, &oversized_token, f.phone.id())
        .await;
    assert_error(response, Code::NOT_FOUND_PUSH_SESSION).await;
    let response = f
        .complete(session.paste_id, &session.session_token, "tablet")
        .await;
    assert_error(response, Code::NOT_FOUND_PUSH_SESSION).await;
    assert_error(
        f.chunk(&session, 2, Vec::new()).await,
        Code::OUT_RANGE_CHUNK_INDEX,
    )
    .await;
    assert_error(
        f.chunk(&session, 1, vec![1; 6]).await,
        Code::INVALID_PARAMETER,
    )
    .await;
    let [first, directory, empty]: [PathBuf; 3] =
        f.file_paths(session.paste_id).try_into().unwrap();
    assert_eq!(first, base.join("z-first.bin"));
    let removed = directory.join("z");
    let parked = base.join("parked-slot");
    fs::rename(&removed, &parked).unwrap();
    assert_error(
        f.chunk(&session, 1, b"cdefg".to_vec()).await,
        Code::UNKNOWN_ERROR,
    )
    .await;
    let response = f
        .complete(session.paste_id, &session.session_token, f.phone.id())
        .await;
    assert_eq!(
        f.decode::<PushCompleteResponse>(response)
            .await
            .missing_chunks,
        [0, 1]
    );
    fs::rename(&parked, &removed).unwrap();
    assert_eq!(
        f.chunk(&session, 1, b"cdefg".to_vec()).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        f.chunk(&session, 1, b"xxxxx".to_vec()).await.status(),
        StatusCode::OK
    );
    let response = f
        .complete(session.paste_id, &session.session_token, f.phone.id())
        .await;
    assert_eq!(
        f.decode::<PushCompleteResponse>(response)
            .await
            .missing_chunks,
        [0]
    );

    let mut chunk = vec![42; CHUNK_SIZE - 2];
    chunk.extend_from_slice(b"ab");
    f.desktop
        .database
        .connection()
        .execute_batch(
            "CREATE TRIGGER fail_file_receipt BEFORE INSERT ON PasteRemoteCursorEntity
BEGIN SELECT RAISE(ABORT, 'injected finalize failure'); END;",
        )
        .unwrap();
    assert_error(
        f.chunk(&session, 0, chunk.clone()).await,
        Code::PUSH_COMPLETE_FAIL,
    )
    .await;
    assert!(
        f.dao
            .get_loading_paste_data(session.paste_id)
            .unwrap()
            .is_some()
    );
    assert_eq!(f.dao.pull_after_id(f.phone.id()).unwrap(), None);
    f.desktop
        .database
        .connection()
        .execute_batch("DROP TRIGGER fail_file_receipt")
        .unwrap();
    assert_eq!(
        f.chunk(&session, 0, chunk.clone()).await.status(),
        StatusCode::OK
    );
    assert_eq!(f.chunk(&session, 0, chunk).await.status(), StatusCode::OK);
    let response = f
        .complete(session.paste_id, &session.session_token, f.phone.id())
        .await;
    assert!(
        f.decode::<PushCompleteResponse>(response)
            .await
            .is_complete()
    );
    assert_error(
        f.complete(session.paste_id, "bad-token", f.phone.id())
            .await,
        Code::NOT_FOUND_PUSH_SESSION,
    )
    .await;
    assert!(
        f.dao
            .get_loaded_paste_data(session.paste_id)
            .unwrap()
            .is_some()
    );
    assert_eq!(f.dao.pull_after_id(f.phone.id()).unwrap(), Some(20));
    assert_eq!(fs::read(&first).unwrap(), vec![42; CHUNK_SIZE - 2]);
    assert_eq!(fs::read(directory.join("a")).unwrap(), b"abcd");
    assert_eq!(fs::read(removed).unwrap(), b"efg");
    assert_eq!(fs::metadata(empty).unwrap().len(), 0);

    let mut late_paste = paste.clone();
    late_paste.id -= 1;
    let late: PushPrepareResponse = f.decode(f.prepare(&late_paste).await).await;
    assert_eq!(f.dao.pull_after_id(f.phone.id()).unwrap(), Some(20));
    let mut first_chunk = vec![42; CHUNK_SIZE - 2];
    first_chunk.extend_from_slice(b"ab");
    let (first_reply, second) = tokio::join!(
        f.chunk(&late, 0, first_chunk),
        f.chunk(&late, 1, b"cdefg".to_vec()),
    );
    assert_eq!(first_reply.status(), StatusCode::OK);
    assert_eq!(second.status(), StatusCode::OK);
    let late_paths = f.file_paths(late.paste_id);
    // The same names already exist in the destination, so Kotlin's rename rule applies.
    assert_eq!(
        late_paths,
        ["z-first(1).bin", "a-dir(1)", "empty(1)"].map(|name| base.join(name))
    );
    assert_eq!(fs::read(&late_paths[0]).unwrap(), vec![42; CHUNK_SIZE - 2]);
    assert_eq!(fs::read(late_paths[1].join("a")).unwrap(), b"abcd");
    assert_eq!(fs::read(late_paths[1].join("z")).unwrap(), b"efg");
    let late_row = f.dao.get_loaded_paste_data(late.paste_id).unwrap().unwrap();
    let summary =
        crosspaste_core::paste::reader::get_text(late_row.paste_appear_item.as_ref().unwrap());
    assert_eq!(summary, "z-first(1).bin, a-dir(1), empty(1)");
    f.dao.mark_delete_paste_data(late.paste_id).unwrap();
    f.dao.delete_paste_data(late.paste_id).unwrap();
    assert!(
        f.dao
            .get_no_delete_paste_data(late.paste_id)
            .unwrap()
            .is_none()
    );
    assert_eq!(fs::read(&late_paths[0]).unwrap(), fs::read(first).unwrap());
    assert_eq!(fs::read(late_paths[1].join("z")).unwrap(), b"efg");
    assert_eq!(f.dao.pull_after_id(f.phone.id()).unwrap(), Some(20));
}

#[tokio::test]
async fn external_push_rejects_replacement_before_write_or_finalization() {
    for replace_after_write in [false, true] {
        let external = tempfile::tempdir().unwrap();
        let base = crosspaste_storage::path::normalize_windows_verbatim_path(
            &external.path().canonicalize().unwrap(),
        );
        let mut config = AppConfig::default();
        config.sync.max_backup_file_size_mib = 0;
        config.sync.large_file_destination_path = base.to_str().unwrap().into();
        let f = Fixture::with_config(false, false, &config, None).await;
        let data = paste(
            25,
            false,
            [("report.bin", file(CHUNK_SIZE)), ("tail.bin", file(1))],
        );
        let session: PushPrepareResponse = f.decode(f.prepare(&data).await).await;
        let path = &f.file_paths(session.paste_id)[0];
        assert_eq!(path, &base.join("report.bin"));

        if replace_after_write {
            assert_eq!(
                f.chunk(&session, 0, vec![17; CHUNK_SIZE]).await.status(),
                StatusCode::OK
            );
        }
        let parked = base.join("parked-slot");
        fs::rename(path, &parked).unwrap();
        let replacement = vec![91; CHUNK_SIZE];
        fs::write(path, &replacement).unwrap();
        if replace_after_write {
            assert_error(
                f.chunk(&session, 1, vec![18]).await,
                Code::PUSH_COMPLETE_FAIL,
            )
            .await;
            assert_error(
                f.complete(session.paste_id, &session.session_token, f.phone.id())
                    .await,
                Code::PUSH_COMPLETE_FAIL,
            )
            .await;
        } else {
            assert_error(
                f.chunk(&session, 0, vec![17; CHUNK_SIZE]).await,
                Code::UNKNOWN_ERROR,
            )
            .await;
            assert_eq!(
                f.decode::<PushCompleteResponse>(
                    f.complete(session.paste_id, &session.session_token, f.phone.id())
                        .await
                )
                .await
                .missing_chunks,
                [0, 1],
            );
        }
        assert_eq!(fs::read(path).unwrap(), replacement);
        assert!(
            f.dao
                .get_loaded_paste_data(session.paste_id)
                .unwrap()
                .is_none()
        );
        f.sessions.stop();
        assert_eq!(fs::read(path).unwrap(), replacement);
        assert!(
            f.dao
                .get_loading_paste_data(session.paste_id)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            f.dao.reserve_pull_receipts(f.phone.id(), &[25]).unwrap(),
            [25]
        );
    }
}

#[tokio::test]
async fn push_falls_back_to_downloads_only_above_the_backup_limit() {
    let external = tempfile::tempdir().unwrap();
    let base = crosspaste_storage::path::normalize_windows_verbatim_path(
        &external.path().canonicalize().unwrap(),
    );
    let unavailable = base.join("unmounted");
    let downloads = base.join("Downloads");
    let mut config = AppConfig::default();
    config.sync.max_backup_file_size_mib = 1;
    config.sync.large_file_destination_path = unavailable.to_str().unwrap().into();
    let push = Fixture::with_config(false, false, &config, Some(downloads.clone())).await;

    for (id, size) in [(1, CHUNK_SIZE - 1), (2, CHUNK_SIZE)] {
        let data = paste(id, false, [("threshold.bin", file(size))]);
        let session: PushPrepareResponse = push.decode(push.prepare(&data).await).await;
        let file = &push.file_paths(session.paste_id)[0];
        assert!(file.starts_with(push.paths.resolve(AppFileType::File)));
        assert_eq!(
            push.chunk(&session, 0, vec![25; size]).await.status(),
            StatusCode::OK
        );
        assert_eq!(fs::read(file).unwrap(), vec![25; size]);
    }
    assert!(!downloads.exists());

    let data = paste(3, false, [("threshold.bin", file(CHUNK_SIZE + 1))]);
    fs::write(&downloads, b"not a directory").unwrap();
    assert_error(push.prepare(&data).await, Code::PUSH_SESSION_REJECTED).await;
    assert!(
        push.dao
            .get_paste_data_list(10)
            .unwrap()
            .iter()
            .all(|row| row.paste_state != crosspaste_core::paste::paste_state::LOADING)
    );
    assert_eq!(
        push.dao
            .reserve_pull_receipts(push.phone.id(), &[3])
            .unwrap(),
        [3]
    );

    fs::remove_file(&downloads).unwrap();
    let session: PushPrepareResponse = push.decode(push.prepare(&data).await).await;
    let file = &push.file_paths(session.paste_id)[0];
    assert_eq!(file, &downloads.join("threshold.bin"));
    assert!(!unavailable.exists());
    assert_eq!(
        push.chunk(&session, 0, vec![13; CHUNK_SIZE]).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        push.chunk(&session, 1, vec![37]).await.status(),
        StatusCode::OK
    );
    let mut expected = vec![13; CHUNK_SIZE];
    expected.push(37);
    assert_eq!(fs::read(file).unwrap(), expected);
    assert_eq!(push.dao.pull_after_id(push.phone.id()).unwrap(), Some(3));
}

#[tokio::test]
async fn secure_image_push_survives_a_permission_change_and_confirms_after_restart() {
    let external = tempfile::tempdir().unwrap();
    let base = crosspaste_storage::path::normalize_windows_verbatim_path(
        &external.path().canonicalize().unwrap(),
    );
    let mut config = AppConfig::default();
    config.sync.large_file_destination_path = base.to_str().unwrap().into();
    let f = Fixture::with_config(true, false, &config, None).await;
    let bytes = b"image fixture";
    let mut paste = paste(21, true, [("clip.png", file(bytes.len()))]);
    let Some(PasteItem::Images(image)) = &mut paste.paste_appear_item else {
        unreachable!()
    };
    image.extra_info = Some(
        [(
            crosspaste_core::paste::properties::SYNC_TO_DOWNLOAD.into(),
            true.into(),
        )]
        .into_iter()
        .collect(),
    );
    let session: PushPrepareResponse = f.decode(f.prepare(&paste).await).await;
    // Drive the router directly to prove authorization runs before any body read,
    // independent of how the HTTP client handles an early response during a write.
    let router = paste_routing(Arc::new(PasteRouting::new(
        f.desktop.id().into(),
        f.manager.clone(),
        f.dao.clone(),
        8,
        f.sessions.clone(),
    )))
    .layer(axum::middleware::from_fn_with_state(
        f.desktop.secure_store.clone(),
        crate::net::plugin::server_encryption::server_encryption,
    ));
    let unread = futures_util::stream::poll_fn(
        |_| -> std::task::Poll<Option<Result<axum::body::Bytes, std::io::Error>>> {
            panic!("an unauthorized upload must not read its body")
        },
    );
    let request = Request::post(FILE_PUSH_PATH)
        .header(HEADER_APP_INSTANCE_ID, f.phone.id())
        .header(HEADER_TARGET_APP_INSTANCE_ID, f.desktop.id())
        .header(HEADER_SECURE, "1")
        .header(headers::PASTE_ID, session.paste_id)
        .header(headers::SESSION_TOKEN, "wrong-token")
        .header(headers::CHUNK_INDEX, 0)
        .body(axum::body::Body::from_stream(unread))
        .unwrap();
    let rejected = tower::ServiceExt::oneshot(router, request).await.unwrap();
    assert_eq!(rejected.status(), StatusCode::BAD_REQUEST);
    let body = axum::body::to_bytes(rejected.into_body(), 4096)
        .await
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<FailResponse>(&body)
            .unwrap()
            .error_code,
        Code::NOT_FOUND_PUSH_SESSION.code()
    );
    // A full extra block takes the ciphertext beyond the IV and padding allowance.
    let oversized = f.chunk(&session, 0, vec![0; CHUNK_SIZE + 16]).await;
    assert_eq!(oversized.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_error(oversized, Code::INVALID_PARAMETER).await;
    f.desktop
        .dao
        .update_allow_receive(&SyncRuntimeInfo {
            allow_receive: false,
            ..f.desktop.stored(f.phone.id())
        })
        .unwrap();
    let response = f.chunk(&session, 0, bytes.to_vec()).await;
    assert_eq!(response.status(), StatusCode::OK);
    let encrypted = response.bytes().await.unwrap();
    assert!(
        f.phone
            .secure_store
            .get_message_processor(f.desktop.id())
            .unwrap()
            .decrypt(&encrypted)
            .unwrap()
            .is_empty()
    );
    let response = f
        .complete(session.paste_id, &session.session_token, f.phone.id())
        .await;
    assert!(
        f.decode::<PushCompleteResponse>(response)
            .await
            .is_complete()
    );
    let path = &f.file_paths(session.paste_id)[0];
    assert_eq!(path, &base.join("clip.png"));
    assert_eq!(fs::read(path).unwrap(), bytes);

    let restarted = PushSessionManager::new(
        f.dao.clone(),
        f.paths.clone(),
        f.desktop.secure_store.secure_key_pair().clone(),
        &crate::config::AppConfig::default(),
    );
    restarted.recover_interrupted().unwrap();
    assert_eq!(
        restarted.complete(session.paste_id, f.phone.id(), &session.session_token),
        Ok((Vec::new(), None))
    );
    assert_eq!(
        restarted.complete(session.paste_id, "tablet", &session.session_token),
        Err(Code::NOT_FOUND_PUSH_SESSION)
    );
}

#[tokio::test]
async fn invalid_paths_do_not_allocate_and_interrupted_pushes_leave_receipts_retryable() {
    let f = Fixture::new(false).await;
    let directory = FileInfoTree::Dir {
        tree: [("../escape".into(), file(5))].into_iter().collect(),
        size: 5,
        hash: "unsafe".into(),
    };
    assert_error(
        f.prepare(&paste(1, false, [("dir", directory)])).await,
        Code::PUSH_SESSION_REJECTED,
    )
    .await;
    assert!(f.dao.get_paste_data_list(10).unwrap().is_empty());
    let oversized = paste(2, false, [("huge", file(1))]);
    let mut oversized = oversized;
    let Some(PasteItem::Files(files)) = oversized.paste_appear_item.as_mut() else {
        unreachable!()
    };
    let size = (crosspaste_core::paste::file_transfer_limits::MAX_SINGLE_FILE_SIZE + 1) as i64;
    files.size = size;
    files.file_info_tree_map["huge"] = FileInfoTree::File {
        size,
        hash: "huge".into(),
    };
    assert_error(f.prepare(&oversized).await, Code::PUSH_SESSION_REJECTED).await;
    assert!(f.dao.get_paste_data_list(10).unwrap().is_empty());

    let paste = paste(20, false, [("retry", file(3))]);
    let legacy_id = f
        .dao
        .create_paste_data(&paste, Some(crosspaste_core::paste::paste_state::LOADING))
        .unwrap();
    f.desktop.database.connection().execute(
        "INSERT INTO PastePendingReceiveEntity(appInstanceId, remotePasteId, localPasteId) VALUES (?, ?, ?)",
        (f.phone.id(), 19, legacy_id),
    ).unwrap();
    let legacy_file = f.file_paths(legacy_id).remove(0);
    fs::create_dir_all(legacy_file.parent().unwrap()).unwrap();
    fs::write(&legacy_file, b"old").unwrap();
    let session: PushPrepareResponse = f.decode(f.prepare(&paste).await).await;
    let file = &f.file_paths(session.paste_id)[0];
    assert!(file.exists());
    let restarted = PushSessionManager::new(
        f.dao.clone(),
        f.paths.clone(),
        f.desktop.secure_store.secure_key_pair().clone(),
        &crate::config::AppConfig::default(),
    );
    restarted.recover_interrupted().unwrap();
    assert!(!file.exists());
    assert!(
        f.dao
            .get_no_delete_paste_data(session.paste_id)
            .unwrap()
            .is_none()
    );
    assert!(f.dao.get_delete_paste_data(legacy_id).unwrap().is_some());
    assert_eq!(fs::read(legacy_file).unwrap(), b"old");
    let tasks: i64 = f
        .desktop
        .database
        .connection()
        .query_row(
            "SELECT COUNT(*) FROM PasteTaskEntity WHERE pasteDataId = ? AND taskType = ?",
            (
                legacy_id,
                crosspaste_storage::task::task_type::DELETE_PASTE_TASK,
            ),
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(tasks, 1);
    assert_eq!(
        f.dao.reserve_pull_receipts(f.phone.id(), &[19]).unwrap(),
        [19]
    );
    assert_eq!(
        f.dao.reserve_pull_receipts(f.phone.id(), &[20]).unwrap(),
        [20]
    );
    assert!(restarted.prepare(paste).is_ok());
    restarted.stop();
}

#[tokio::test]
async fn push_sanitizes_cross_os_names_and_case_collisions_preserving_sender_chunk_order() {
    let f = Fixture::new(false).await;
    // Inside `dir:1`, sender UTF-16 order puts `a:z.txt` (':' = 58) BEFORE `a_a.txt` ('_' = 95).
    // After local sanitization (`a:z.txt` -> `a_z.txt`), alphabetical order flips (`a_a.txt` <
    // `a_z.txt`), so the receiver MUST allocate slices in sender order to avoid swapping bytes.
    // On case-insensitive / normalization-insensitive OSes (macOS/Windows), `README.md` +
    // `readme.md` and NFC + NFD `café.txt` also deduplicate without failing or overwriting.
    let nfc = "caf\u{00e9}.txt";
    let nfd = "cafe\u{0301}.txt";
    let mut children = indexmap::IndexMap::new();
    children.insert("a:z.txt".into(), file(5));
    children.insert("a_a.txt".into(), file(6));
    children.insert("README.md".into(), file(5));
    children.insert("readme.md".into(), file(5));
    children.insert(nfc.into(), file(3));
    children.insert(nfd.into(), file(3));
    let total_size = 5 + 6 + 5 + 5 + 3 + 3;
    let dir_tree = FileInfoTree::Dir {
        tree: children,
        size: total_size,
        hash: "dir-hash".into(),
    };
    let incoming = paste(30, false, [("dir:1", dir_tree)]);
    let session: PushPrepareResponse = f.decode(f.prepare(&incoming).await).await;
    assert_eq!(session.chunk_count, 1);

    // Sender UTF-16 order:
    // "README.md" < "a:z.txt" < "a_a.txt" < "cafe\u{0301}.txt" (e=0x65) < "caf\u{00e9}.txt" (é=0xE9) < "readme.md"
    let payload = b"UPPERFIRSTSECONDNFDNFClower";
    assert_eq!(payload.len(), total_size as usize);
    assert_eq!(
        f.chunk(&session, 0, payload.to_vec()).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        f.complete(session.paste_id, &session.session_token, f.phone.id())
            .await
            .status(),
        StatusCode::OK
    );

    let stored = f
        .dao
        .get_loaded_paste_data(session.paste_id)
        .unwrap()
        .expect("sanitized paste should commit");
    let [dir_path]: [std::path::PathBuf; 1] = f.file_paths(session.paste_id).try_into().unwrap();
    assert_eq!(dir_path.file_name().and_then(|s| s.to_str()), Some("dir_1"));
    assert_eq!(fs::read(dir_path.join("a_z.txt")).unwrap(), b"FIRST");
    assert_eq!(fs::read(dir_path.join("a_a.txt")).unwrap(), b"SECOND");
    assert_eq!(fs::read(dir_path.join("README.md")).unwrap(), b"UPPER");
    let lower_name = if cfg!(any(windows, target_os = "macos")) {
        "readme(1).md"
    } else {
        "readme.md"
    };
    assert_eq!(fs::read(dir_path.join(lower_name)).unwrap(), b"lower");

    // Stored SQLite metadata must match the sanitized/deduplicated filenames on disk.
    let Some(PasteItem::Files(stored_files)) = stored.paste_appear_item else {
        panic!("expected Files item");
    };
    let Some(FileInfoTree::Dir { tree, .. }) = stored_files.file_info_tree_map.get("dir_1") else {
        panic!("expected dir_1 in stored file_info_tree_map");
    };
    assert!(tree.contains_key("a_z.txt"));
    assert!(tree.contains_key("a_a.txt"));
    assert!(tree.contains_key("README.md"));
    assert!(tree.contains_key(lower_name));
    assert_eq!(tree.len(), 6);
    let cafe_names: Vec<&String> = tree.keys().filter(|name| name.starts_with("caf")).collect();
    assert_eq!(cafe_names.len(), 2);
    let mut cafe_bodies: Vec<Vec<u8>> = cafe_names
        .iter()
        .map(|name| fs::read(dir_path.join(name)).unwrap())
        .collect();
    cafe_bodies.sort();
    assert_eq!(cafe_bodies, vec![b"NFC".to_vec(), b"NFD".to_vec()]);
}

#[tokio::test]
async fn encrypted_push_enforcement_rejects_plaintext_and_client_retries_and_caches() {
    use crate::config::ConfigManager;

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
    let mut cfg = AppConfig::default();
    cfg.sync.enable_encrypt_sync = true;
    let config_manager = Arc::new(ConfigManager::for_user_dir(
        recv_storage.path(),
        cfg.clone(),
    ));
    let sessions = Arc::new(PushSessionManager::new(
        recv_dao.clone(),
        recv_paths.clone(),
        receiver.secure_store.secure_key_pair().clone(),
        &cfg,
    ));
    let manager = receiver.sync_manager();
    manager.start();
    wait_until(|| manager.get_sync_handler(sender.id()).is_some()).await;

    let plaintext_hits = Arc::new(AtomicUsize::new(0));
    let plaintext_hits_counter = plaintext_hits.clone();
    let routes = paste_routing(Arc::new(
        PasteRouting::new(
            receiver.id().into(),
            manager.clone(),
            recv_dao.clone(),
            8,
            sessions.clone(),
        )
        .with_config_manager(config_manager.clone()),
    ))
    .layer(axum::middleware::from_fn(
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
    let server = receiver.serve_routes(manager.clone(), routes).await;
    let address = HostAndPort::new(LOOPBACK, server.port);

    // Prepare source file and source icon on the sender side.
    let src_storage = tempfile::tempdir().unwrap();
    let src_paths = Arc::new(UserDataPathProvider::new(src_storage.path().into()));
    let payload = b"encrypted-push-payload-bytes".to_vec();
    let src_file_dir = src_storage.path().join("src-files");
    fs::create_dir_all(&src_file_dir).unwrap();
    fs::write(src_file_dir.join("doc.bin"), &payload).unwrap();
    let files_item = create::files(
        Vec::new(),
        Some(src_file_dir.to_str().unwrap().into()),
        vec!["doc.bin".into()],
        [(
            "doc.bin".into(),
            FileInfoTree::File {
                size: payload.len() as i64,
                hash: "doc.bin".into(),
            },
        )]
        .into_iter()
        .collect(),
        None,
    );
    let mut push_paste = PasteData {
        id: 101,
        app_instance_id: sender.id().into(),
        paste_type: PasteType::FILE.code,
        size: files_item.size,
        hash: files_item.hash.clone(),
        source: Some("Notes".into()),
        paste_appear_item: Some(PasteItem::Files(files_item)),
        ..PasteData::default()
    };
    let icon_bytes = b"encrypted-push-icon".to_vec();
    SourceIcon::new(&src_paths, sender.id(), "Notes")
        .unwrap()
        .store(&icon_bytes)
        .unwrap();

    // 1. Direct plaintext requests to all 4 push routes are rejected with DECRYPT_FAIL.
    let plain_http = reqwest::Client::builder().no_proxy().build().unwrap();
    let prepare_resp = plain_http
        .post(address.url("sync/paste"))
        .header(HEADER_APP_INSTANCE_ID, sender.id())
        .header(HEADER_TARGET_APP_INSTANCE_ID, receiver.id())
        .header(headers::SYNC_MODE, headers::SYNC_MODE_PUSH)
        .json(&push_paste)
        .send()
        .await
        .unwrap();
    assert_error(prepare_resp, Code::DECRYPT_FAIL).await;

    let chunk_resp = plain_http
        .post(address.url("sync/file/push"))
        .header(HEADER_APP_INSTANCE_ID, sender.id())
        .header(HEADER_TARGET_APP_INSTANCE_ID, receiver.id())
        .header(headers::PASTE_ID, 1)
        .header(headers::SESSION_TOKEN, "tok")
        .header(headers::CHUNK_INDEX, 0)
        .body(payload.clone())
        .send()
        .await
        .unwrap();
    assert_error(chunk_resp, Code::DECRYPT_FAIL).await;

    let complete_resp = plain_http
        .post(address.url("sync/paste/push/complete"))
        .header(HEADER_APP_INSTANCE_ID, sender.id())
        .header(HEADER_TARGET_APP_INSTANCE_ID, receiver.id())
        .header(headers::PASTE_ID, 1)
        .header(headers::SESSION_TOKEN, "tok")
        .send()
        .await
        .unwrap();
    assert_error(complete_resp, Code::DECRYPT_FAIL).await;

    let icon_resp = plain_http
        .post(address.url("sync/icon/push/Notes"))
        .header(HEADER_APP_INSTANCE_ID, sender.id())
        .header(HEADER_TARGET_APP_INSTANCE_ID, receiver.id())
        .body(icon_bytes.clone())
        .send()
        .await
        .unwrap();
    assert_error(icon_resp, Code::DECRYPT_FAIL).await;
    assert!(
        !SourceIcon::new(&recv_paths, sender.id(), "Notes")
            .unwrap()
            .is_cached()
            .unwrap()
    );

    // 2. FilePushService + PushClientApi with local encrypt_sync = false transparently retries
    //    encrypted on DECRYPT_FAIL, caches peer on PasteClient, and completes prepare + chunk +
    //    complete + icon push with only 1 plaintext probe total.
    plaintext_hits.store(0, Ordering::SeqCst);
    let sender_client = Arc::new(PasteClient::new(
        sender.id().into(),
        sender.secure_store.clone(),
    ));
    let push_service = FilePushService::new(PushClientApi::new(sender_client, false), src_paths);
    let outcome = push_service
        .push_files(push_paste.clone(), receiver.id(), &address)
        .await
        .unwrap();
    assert_eq!(outcome, FileSendOutcome::Pushed);
    assert_eq!(
        plaintext_hits.load(Ordering::SeqCst),
        1,
        "only the first prepare request should probe plaintext before caching encrypted peer"
    );
    assert_eq!(
        SourceIcon::new(&recv_paths, sender.id(), "Notes")
            .unwrap()
            .read()
            .unwrap(),
        icon_bytes
    );

    // 3. Mid-session enableEncryptSync toggle: start unencrypted prepare, then flip receiver's
    //    enable_encrypt_sync = true before push_chunk, complete_push, and push_icon; fresh
    //    PushClientApi (uncached) must recover transparently on each endpoint.
    config_manager
        .update(|c| c.sync.enable_encrypt_sync = false)
        .unwrap();
    let fresh_api_chunk = PushClientApi::new(
        Arc::new(PasteClient::new(
            sender.id().into(),
            sender.secure_store.clone(),
        )),
        false,
    );
    push_paste.id = 102;
    let session = fresh_api_chunk
        .prepare_push(&push_paste, receiver.id(), &address)
        .await
        .unwrap();
    config_manager
        .update(|c| c.sync.enable_encrypt_sync = true)
        .unwrap();

    // Unencrypted direct chunk/complete with the real session token must still be rejected.
    let raw_chunk_reject = plain_http
        .post(address.url("sync/file/push"))
        .header(HEADER_APP_INSTANCE_ID, sender.id())
        .header(HEADER_TARGET_APP_INSTANCE_ID, receiver.id())
        .header(headers::PASTE_ID, session.paste_id)
        .header(headers::SESSION_TOKEN, &session.session_token)
        .header(headers::CHUNK_INDEX, 0)
        .body(payload.clone())
        .send()
        .await
        .unwrap();
    assert_error(raw_chunk_reject, Code::DECRYPT_FAIL).await;
    let raw_complete_reject = plain_http
        .post(address.url("sync/paste/push/complete"))
        .header(HEADER_APP_INSTANCE_ID, sender.id())
        .header(HEADER_TARGET_APP_INSTANCE_ID, receiver.id())
        .header(headers::PASTE_ID, session.paste_id)
        .header(headers::SESSION_TOKEN, &session.session_token)
        .send()
        .await
        .unwrap();
    assert_error(raw_complete_reject, Code::DECRYPT_FAIL).await;

    // Each uncached client transparently retries encrypted and succeeds.
    fresh_api_chunk
        .push_chunk(&session, 0, payload, receiver.id(), &address)
        .await
        .unwrap();
    let fresh_api_complete = PushClientApi::new(
        Arc::new(PasteClient::new(
            sender.id().into(),
            sender.secure_store.clone(),
        )),
        false,
    );
    let completed = fresh_api_complete
        .complete_push(&session, receiver.id(), &address)
        .await
        .unwrap();
    assert!(completed.is_complete());
    let fresh_api_icon = PushClientApi::new(
        Arc::new(PasteClient::new(
            sender.id().into(),
            sender.secure_store.clone(),
        )),
        false,
    );
    fresh_api_icon
        .push_icon(
            "MidSessionIcon",
            b"mid-icon".to_vec(),
            receiver.id(),
            &address,
        )
        .await
        .unwrap();
    assert_eq!(
        SourceIcon::new(&recv_paths, sender.id(), "MidSessionIcon")
            .unwrap()
            .read()
            .unwrap(),
        b"mid-icon"
    );

    // 4. Large (1 MiB) mid-session chunk uploads with uncached PushClientApi must reliably
    //    receive DECRYPT_FAIL (no TCP RST) and retry encrypted 30/30 times, while an invalid
    //    session token must still be rejected with zero body reads.
    let large_payload = vec![0x5Au8; 1024 * 1024];
    let large_file_dir = src_storage.path().join("large-src-files");
    fs::create_dir_all(&large_file_dir).unwrap();
    fs::write(large_file_dir.join("large.bin"), &large_payload).unwrap();
    let large_files_item = create::files(
        Vec::new(),
        Some(large_file_dir.to_str().unwrap().into()),
        vec!["large.bin".into()],
        [(
            "large.bin".into(),
            FileInfoTree::File {
                size: large_payload.len() as i64,
                hash: "large.bin".into(),
            },
        )]
        .into_iter()
        .collect(),
        None,
    );
    let large_paste = PasteData {
        id: 103,
        app_instance_id: sender.id().into(),
        paste_type: PasteType::FILE.code,
        size: large_files_item.size,
        hash: large_files_item.hash.clone(),
        paste_appear_item: Some(PasteItem::Files(large_files_item)),
        ..PasteData::default()
    };
    config_manager
        .update(|c| c.sync.enable_encrypt_sync = false)
        .unwrap();
    let large_prep = PushClientApi::new(
        Arc::new(PasteClient::new(
            sender.id().into(),
            sender.secure_store.clone(),
        )),
        false,
    );
    let large_session = large_prep
        .prepare_push(&large_paste, receiver.id(), &address)
        .await
        .unwrap();
    config_manager
        .update(|c| c.sync.enable_encrypt_sync = true)
        .unwrap();

    // Unencrypted request with a bad session token must NOT read its body before rejecting,
    // and an UNVERIFIED handler-only peer (no crypt key in SecureStore) must also be rejected
    // with zero body reads on all body-bearing POST routes.
    receiver.know_as(
        "unverified-peer",
        1,
        Vec::new(),
        sync_state::UNVERIFIED,
        None,
    );
    wait_until(|| manager.get_sync_handler("unverified-peer").is_some()).await;
    let direct_router = paste_routing(Arc::new(
        PasteRouting::new(
            receiver.id().into(),
            manager.clone(),
            recv_dao.clone(),
            8,
            sessions.clone(),
        )
        .with_config_manager(config_manager.clone()),
    ))
    .layer(axum::middleware::from_fn_with_state(
        receiver.secure_store.clone(),
        crate::net::plugin::server_encryption::server_encryption,
    ));
    let unread = || {
        axum::body::Body::from_stream(futures_util::stream::poll_fn(
            |_| -> std::task::Poll<Option<Result<axum::body::Bytes, std::io::Error>>> {
                panic!("an unauthorized unencrypted upload must not read its body")
            },
        ))
    };
    let bad_tok_req = Request::post(FILE_PUSH_PATH)
        .header(HEADER_APP_INSTANCE_ID, sender.id())
        .header(HEADER_TARGET_APP_INSTANCE_ID, receiver.id())
        .header(headers::PASTE_ID, large_session.paste_id)
        .header(headers::SESSION_TOKEN, "forged-token")
        .header(headers::CHUNK_INDEX, 0)
        .body(unread())
        .unwrap();
    let bad_tok_resp = tower::ServiceExt::oneshot(direct_router.clone(), bad_tok_req)
        .await
        .unwrap();
    assert_eq!(bad_tok_resp.status(), StatusCode::BAD_REQUEST);
    let bad_tok_body = axum::body::to_bytes(bad_tok_resp.into_body(), 4096)
        .await
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<FailResponse>(&bad_tok_body)
            .unwrap()
            .error_code,
        Code::DECRYPT_FAIL.code()
    );
    for path in [
        crosspaste_core::dto::push::PUSH_PREPARE_PATH,
        FILE_PUSH_PATH,
        "/sync/icon/push/UnreadIcon",
    ] {
        for (caller, expected_code) in [
            ("unverified-peer", Code::DECRYPT_FAIL),
            ("unpaired-stranger", Code::NOT_FOUND_APP_INSTANCE_ID),
        ] {
            for secure_hdr in [false, true] {
                let mut builder = Request::post(path)
                    .header(HEADER_APP_INSTANCE_ID, caller)
                    .header(HEADER_TARGET_APP_INSTANCE_ID, receiver.id());
                if secure_hdr {
                    builder = builder.header(HEADER_SECURE, "1");
                }
                let req = builder.body(unread()).unwrap();
                let resp = tower::ServiceExt::oneshot(direct_router.clone(), req)
                    .await
                    .unwrap();
                assert_eq!(
                    resp.status(),
                    StatusCode::BAD_REQUEST,
                    "{path} caller={caller} secure={secure_hdr}"
                );
                let body = axum::body::to_bytes(resp.into_body(), 4096).await.unwrap();
                assert_eq!(
                    serde_json::from_slice::<FailResponse>(&body)
                        .unwrap()
                        .error_code,
                    expected_code.code(),
                    "{path} caller={caller} secure={secure_hdr}"
                );
            }
        }
    }

    // 30 repeated uncached 1 MiB chunk uploads against the real PasteServer must all reliably
    // receive DECRYPT_FAIL and retry encrypted without TCP RST / UnknownError.
    for round in 0..30 {
        let uncached_chunk_api = PushClientApi::new(
            Arc::new(PasteClient::new(
                sender.id().into(),
                sender.secure_store.clone(),
            )),
            false,
        );
        uncached_chunk_api
            .push_chunk(
                &large_session,
                0,
                large_payload.clone(),
                receiver.id(),
                &address,
            )
            .await
            .unwrap_or_else(|err| panic!("1 MiB chunk retry failed on round {round}: {err:?}"));
    }

    manager.stop();
}
