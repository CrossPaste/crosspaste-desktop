//! Kotlin `PushRouting`'s file chunk upload and completion routes.

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::post;
use crosspaste_core::dto::push::{
    FILE_PUSH_PATH, ICON_PUSH_PATH, PUSH_COMPLETE_PATH, PushCompleteResponse, headers,
};
use crosspaste_core::exception::StandardErrorCode as Code;
use crosspaste_core::paste::PasteData;
use crosspaste_core::paste::file_transfer_limits::{MAX_ICON_SIZE, MAX_SESSION_TOKEN_LENGTH};
use crosspaste_storage::paste::SourceIcon;

use super::paste::PasteRouting;
use crate::net::paste_client::HEADER_TARGET_APP_INSTANCE_ID;
use crate::net::plugin::server_encryption::{ReceiveError, receive_body};
use crate::net::response::{
    AppInstanceId, fail_response, fail_response_with, success_json, success_response,
};
use crate::sync::push_session_manager::PushSessionManager;

pub(super) fn push_routes() -> Router<Arc<PasteRouting>> {
    Router::new()
        .route(FILE_PUSH_PATH, post(upload_chunk))
        .route(PUSH_COMPLETE_PATH, post(complete))
        .route(ICON_PUSH_PATH, post(upload_icon))
}

pub(super) async fn prepare(
    sessions: Arc<PushSessionManager>,
    paste: PasteData,
    seen: BTreeSet<String>,
) -> Response {
    match tokio::task::spawn_blocking(move || sessions.prepare_with_seen(paste, seen)).await {
        Ok(Ok(response)) => success_json(response),
        Ok(Err(code)) => fail_response(code),
        Err(error) => {
            tracing::warn!(%error, "Push prepare worker failed");
            fail_response(Code::PUSH_SESSION_REJECTED)
        }
    }
}

async fn upload_chunk(
    State(routing): State<Arc<PasteRouting>>,
    AppInstanceId(peer): AppInstanceId,
    request: Request,
) -> Response {
    if !matches_target(request.headers(), &routing) {
        return fail_response(Code::NOT_MATCH_APP_INSTANCE_ID);
    }
    // Once prepared, the session token authorizes upload even if receive was disabled.
    if routing.sync_manager.get_sync_handler(&peer).is_none() {
        return fail_response(Code::NOT_FOUND_APP_INSTANCE_ID);
    }
    let (id, token) = match session_headers(request.headers()) {
        Ok(session) => session,
        Err(code) => return fail_response(code),
    };
    let Some(index) = request
        .headers()
        .get(headers::CHUNK_INDEX)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse().ok())
    else {
        return fail_response(Code::INVALID_PARAMETER);
    };
    let token = token.to_owned();
    let check = {
        let sessions = routing.push_sessions.clone();
        let peer = peer.clone();
        let token = token.clone();
        tokio::task::spawn_blocking(move || sessions.check_chunk(id, &peer, &token, index)).await
    };
    match check {
        Ok(Ok(())) => {}
        Ok(Err(code)) => return fail_response(code),
        Err(error) => {
            tracing::warn!(id, %error, "Push chunk authorization worker failed");
            return fail_response(Code::UNKNOWN_ERROR);
        }
    }
    let body = match receive_body(request).await {
        Ok(body) => body,
        Err(ReceiveError::DecryptFail) => return fail_response(Code::DECRYPT_FAIL),
        Err(ReceiveError::EncryptFail) => return fail_response(Code::ENCRYPT_FAIL),
        Err(ReceiveError::Unreadable) => return fail_response(Code::UNKNOWN_ERROR),
        Err(ReceiveError::TooLarge) => {
            return fail_response_with(
                StatusCode::PAYLOAD_TOO_LARGE,
                Code::INVALID_PARAMETER,
                "Chunk payload exceeds route limit",
            );
        }
    };
    match tokio::task::spawn_blocking(move || {
        routing
            .push_sessions
            .upload_chunk(id, &peer, &token, index, &body)
    })
    .await
    {
        Ok(Ok(())) => success_response(),
        Ok(Err(code)) => fail_response(code),
        Err(error) => {
            tracing::warn!(id, %error, "Push chunk worker failed");
            fail_response(Code::UNKNOWN_ERROR)
        }
    }
}

async fn complete(
    State(routing): State<Arc<PasteRouting>>,
    AppInstanceId(peer): AppInstanceId,
    headers: HeaderMap,
) -> Response {
    if !matches_target(&headers, &routing) {
        return fail_response(Code::NOT_MATCH_APP_INSTANCE_ID);
    }
    let (id, token) = match session_headers(&headers) {
        Ok(session) => session,
        Err(code) => return fail_response(code),
    };
    let token = token.to_owned();
    let sessions = routing.push_sessions.clone();
    let completion_peer = peer.clone();
    match tokio::task::spawn_blocking(move || sessions.complete(id, &completion_peer, &token)).await
    {
        Ok(Ok((missing_chunks, source))) => {
            if let (Some(pull), Some(source)) = (&routing.file_pull, source) {
                pull.schedule_pushed_icon(&peer, source);
            }
            success_json(PushCompleteResponse { missing_chunks })
        }
        Ok(Err(code)) => fail_response(code),
        Err(error) => {
            tracing::warn!(id, %error, "Push complete worker failed");
            fail_response(Code::PUSH_COMPLETE_FAIL)
        }
    }
}

async fn upload_icon(
    State(routing): State<Arc<PasteRouting>>,
    AppInstanceId(peer): AppInstanceId,
    Path(source): Path<String>,
    request: Request,
) -> Response {
    if !matches_target(request.headers(), &routing) {
        return fail_response(Code::NOT_MATCH_APP_INSTANCE_ID);
    }
    let Some(handler) = routing.sync_manager.get_sync_handler(&peer) else {
        return fail_response(Code::NOT_FOUND_APP_INSTANCE_ID);
    };
    // Chunks carry a token proving the receiver already allowed the transfer. The Kotlin
    // icon request carries no such proof, so apply the current receive policy to this POST.
    if !handler.current_sync_runtime_info().allow_receive {
        return fail_response(Code::SYNC_NOT_ALLOW_RECEIVE_BY_USER);
    }
    let Some(icon) = SourceIcon::new(routing.paste_dao.user_data_path_provider(), &peer, &source)
    else {
        return fail_response(Code::NOT_FOUND_SOURCE);
    };
    let body = match receive_body(request).await {
        Ok(body) if body.len() <= MAX_ICON_SIZE as usize => body,
        Ok(_) | Err(ReceiveError::TooLarge) => {
            return fail_response_with(
                StatusCode::PAYLOAD_TOO_LARGE,
                Code::INVALID_PARAMETER,
                "Icon payload exceeds route limit",
            );
        }
        Err(ReceiveError::DecryptFail) => return fail_response(Code::DECRYPT_FAIL),
        Err(ReceiveError::EncryptFail) => return fail_response(Code::ENCRYPT_FAIL),
        Err(ReceiveError::Unreadable) => return fail_response(Code::UNKNOWN_ERROR),
    };
    if body.is_empty() {
        return fail_response(Code::INVALID_PARAMETER);
    }
    match tokio::task::spawn_blocking(move || icon.store(&body)).await {
        Ok(Ok(())) => success_response(),
        Ok(Err(error)) => {
            tracing::warn!(%peer, %source, %error, "Could not store pushed source icon");
            fail_response(Code::UNKNOWN_ERROR)
        }
        Err(error) => {
            tracing::warn!(%peer, %source, %error, "Source icon write worker failed");
            fail_response(Code::UNKNOWN_ERROR)
        }
    }
}

fn matches_target(headers: &HeaderMap, routing: &PasteRouting) -> bool {
    headers
        .get(HEADER_TARGET_APP_INSTANCE_ID)
        .is_some_and(|target| target == routing.app_instance_id.as_str())
}

fn session_headers(headers: &HeaderMap) -> Result<(i64, &str), Code> {
    let id = headers
        .get(headers::PASTE_ID)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse().ok())
        .ok_or(Code::INVALID_PARAMETER)?;
    let token = headers
        .get(headers::SESSION_TOKEN)
        .and_then(|value| value.to_str().ok())
        .ok_or(Code::INVALID_PARAMETER)?;
    if token.is_empty() || token.len() > MAX_SESSION_TOKEN_LENGTH {
        return Err(Code::NOT_FOUND_PUSH_SESSION);
    }
    Ok((id, token))
}

#[cfg(test)]
mod tests {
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
    use crate::net::paste_client::PasteClient;
    use crate::net::paste_client::{HEADER_APP_INSTANCE_ID, HEADER_SECURE};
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

    fn paste<const N: usize>(
        id: i64,
        image: bool,
        entries: [(&str, FileInfoTree); N],
    ) -> PasteData {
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
        let base = external.path().canonicalize().unwrap();
        let config = AppConfig {
            max_backup_file_size: 1,
            large_file_destination_path: base.to_str().unwrap().into(),
            ..AppConfig::default()
        };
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
            let base = external.path().canonicalize().unwrap();
            let config = AppConfig {
                max_backup_file_size: 0,
                large_file_destination_path: base.to_str().unwrap().into(),
                ..AppConfig::default()
            };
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
        let base = external.path().canonicalize().unwrap();
        let unavailable = base.join("unmounted");
        let downloads = base.join("Downloads");
        let config = AppConfig {
            max_backup_file_size: 1,
            large_file_destination_path: unavailable.to_str().unwrap().into(),
            ..AppConfig::default()
        };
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
        let base = external.path().canonicalize().unwrap();
        let config = AppConfig {
            large_file_destination_path: base.to_str().unwrap().into(),
            ..AppConfig::default()
        };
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
}
