//! Best-effort source icon downloads after a file or image lands.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crosspaste_storage::paste::{SourceIcon, SqlPasteDao};
use tokio::task::JoinHandle;

use crate::concurrency::lock;
use crate::net::HostAndPort;
use crate::net::client_api::pull::PullClientApi;
use crate::sync::sync_handler::SyncHandler;

const MAX_ICON_PULLS: usize = 16;
const PUSH_ICON_GRACE: Duration = Duration::from_secs(1);
type IconPulls = HashMap<(String, String), JoinHandle<()>>;

#[derive(Clone)]
pub enum IconEndpoint {
    Resolved(HostAndPort),
    Live(Arc<SyncHandler>),
    AfterPush(Arc<SyncHandler>),
}

impl IconEndpoint {
    async fn address(self) -> Option<HostAndPort> {
        match self {
            Self::Resolved(address) => Some(address),
            Self::Live(handler) | Self::AfterPush(handler) => {
                if !handler.current_sync_runtime_info().allow_receive {
                    return None;
                }
                handler.get_connect_host_address().await?;
                let info = handler.current_sync_runtime_info();
                if !info.allow_receive {
                    return None;
                }
                let host = info.connect_host_address.filter(|host| !host.is_empty())?;
                let port = u16::try_from(info.port).ok().filter(|&port| port != 0)?;
                Some(HostAndPort::new(host, port))
            }
        }
    }
}

pub struct SourceIconPull {
    client: Arc<PullClientApi>,
    dao: Arc<SqlPasteDao>,
    active: Mutex<Option<IconPulls>>,
}

impl SourceIconPull {
    pub fn new(client: Arc<PullClientApi>, dao: Arc<SqlPasteDao>) -> Self {
        Self {
            client,
            dao,
            active: Mutex::new(Some(HashMap::new())),
        }
    }

    /// Schedule a best-effort icon pull for a live non-file paste when permitted.
    pub(crate) fn schedule_live(&self, peer: &str, source: String, handler: Arc<SyncHandler>) {
        let info = handler.current_sync_runtime_info();
        if !info.allow_receive || info.platform.is_extension() {
            return;
        }
        self.schedule(peer, source, IconEndpoint::Live(handler));
    }

    /// Give the sender's optional icon upload a head start, then pull on a cache miss.
    pub(crate) fn schedule_after_push(
        &self,
        peer: &str,
        source: String,
        handler: Arc<SyncHandler>,
    ) {
        let info = handler.current_sync_runtime_info();
        if !info.allow_receive || info.platform.is_extension() {
            return;
        }
        self.schedule(peer, source, IconEndpoint::AfterPush(handler));
    }

    pub(super) fn schedule(&self, peer: &str, source: String, endpoint: IconEndpoint) {
        let Some(icon) = SourceIcon::new(self.dao.user_data_path_provider(), peer, &source) else {
            tracing::debug!(peer, %source, "Skipping invalid source icon path");
            return;
        };
        let mut active = lock(&self.active);
        let Some(active) = active.as_mut() else {
            return;
        };
        active.retain(|_, task| !task.is_finished());
        let key = (peer.to_owned(), source);
        if active.contains_key(&key) {
            return;
        }
        if active.len() >= MAX_ICON_PULLS {
            tracing::debug!(peer, source = %key.1, limit = MAX_ICON_PULLS, "Source icon pull slots exhausted");
            return;
        }
        let (peer, source) = key.clone();
        let client = self.client.clone();
        active.insert(
            key,
            tokio::spawn(async move {
                if matches!(&endpoint, IconEndpoint::AfterPush(_)) {
                    tokio::time::sleep(PUSH_ICON_GRACE).await;
                }
                if let Err(error) = pull(&client, &peer, &source, endpoint, icon).await {
                    tracing::debug!(%peer, %source, %error, "Could not cache source icon");
                }
            }),
        );
    }

    pub(super) async fn stop(&self) {
        let active = lock(&self.active).take();
        if let Some(tasks) = active {
            for task in tasks.values() {
                task.abort();
            }
            for task in tasks.into_values() {
                let _ = task.await;
            }
        }
    }
}

async fn pull(
    client: &PullClientApi,
    peer: &str,
    source: &str,
    endpoint: IconEndpoint,
    icon: SourceIcon,
) -> Result<(), String> {
    let (icon, cached) =
        tokio::task::spawn_blocking(move || icon.is_cached().map(|cached| (icon, cached)))
            .await
            .map_err(|error| error.to_string())?
            .map_err(|error| error.to_string())?;
    if cached {
        return Ok(());
    }
    let Some(address) = endpoint.address().await else {
        tracing::debug!(peer, source, "No usable endpoint for source icon pull");
        return Ok(());
    };
    let bytes = client
        .pull_icon(source, peer, &address)
        .await
        .map_err(|error| format!("{error:?}"))?;
    tokio::task::spawn_blocking(move || icon.store(&bytes))
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use std::{fs, io};

    use axum::Router;
    use axum::body::{Body, Bytes};
    use axum::http::{StatusCode, header};
    use axum::routing::get;
    use crosspaste_core::paste::file_transfer_limits::MAX_ICON_SIZE;
    use crosspaste_storage::path::{AppFileType, UserDataPathProvider};
    use crosspaste_storage::sync::sync_state;
    use tokio::sync::Semaphore;

    use super::*;
    use crate::net::paste_client::PasteClient;
    use crate::sync::test_support::{Device, LOOPBACK, serve, wait_until};

    #[tokio::test]
    async fn pushed_icon_fallback_uses_a_saved_host_without_connected_state() {
        let device = Device::new("desktop");
        let info = device.know_as(
            "peer",
            30404,
            Vec::new(),
            sync_state::DISCONNECTED,
            Some(LOOPBACK),
        );
        let manager = device.sync_manager();
        let handler = Arc::new(manager.create_sync_handler(info.clone()));
        assert_eq!(
            IconEndpoint::AfterPush(handler.clone()).address().await,
            Some(HostAndPort::new(LOOPBACK, 30404))
        );
        assert_eq!(
            IconEndpoint::Live(handler.clone()).address().await,
            Some(HostAndPort::new(LOOPBACK, 30404))
        );

        let mut info = info;
        info.allow_receive = false;
        handler.update_sync_runtime_info(info);
        assert_eq!(
            IconEndpoint::AfterPush(handler.clone()).address().await,
            None
        );
        assert_eq!(IconEndpoint::Live(handler).address().await, None);
    }

    #[tokio::test]
    async fn icon_pulls_coalesce_reuse_and_repair_cache() {
        const BINARY: [(header::HeaderName, &str); 1] =
            [(header::CONTENT_TYPE, "application/octet-stream")];
        let desktop = Device::new("desktop");
        let dir = tempfile::tempdir().unwrap();
        let paths = Arc::new(UserDataPathProvider::new(dir.path().into()));
        let dao = Arc::new(SqlPasteDao::new(
            desktop.app_info,
            desktop.database,
            paths.clone(),
        ));
        let stamped = Arc::new(Semaphore::new(0));
        let release = Arc::new(Semaphore::new(0));
        let stalled = {
            let stamped = stamped.clone();
            let release = release.clone();
            move || {
                let stamped = stamped.clone();
                let release = release.clone();
                async move {
                    stamped.add_permits(1);
                    release.acquire().await.unwrap().forget();
                }
            }
        };
        let successful = {
            let stalled = stalled.clone();
            move || {
                let started = stalled();
                async move {
                    started.await;
                    (BINARY, "source icon")
                }
            }
        };
        let server = serve(
            Router::new()
                .route("/pull/icon/ok", get(successful.clone()))
                .route("/pull/icon/concurrent", get(successful))
                .route(
                    "/pull/icon/interrupted",
                    get(move || {
                        let started = stalled();
                        async move {
                            started.await;
                            let stream = futures_util::stream::iter([
                                Ok(Bytes::from_static(b"partial")),
                                Err(io::Error::other("injected transfer interruption")),
                            ]);
                            (BINARY, Body::from_stream(stream))
                        }
                    }),
                )
                .route(
                    "/pull/icon/oversized",
                    get(|| async { (BINARY, vec![0; MAX_ICON_SIZE as usize + 1]) }),
                )
                .route(
                    "/pull/icon/redirect",
                    get(|| async {
                        (
                            StatusCode::TEMPORARY_REDIRECT,
                            [(header::LOCATION, "/pull/icon/ok")],
                        )
                    }),
                ),
        )
        .await;
        let address = HostAndPort::new(LOOPBACK, server.port);
        let icons = SourceIconPull::new(
            Arc::new(PullClientApi::new(
                Arc::new(PasteClient::new("desktop".into(), desktop.secure_store)),
                false,
            )),
            dao,
        );
        let schedule = |source: &str| {
            icons.schedule(
                "peer",
                source.to_owned(),
                IconEndpoint::Resolved(address.clone()),
            )
        };
        let done = || {
            lock(&icons.active)
                .as_ref()
                .unwrap()
                .values()
                .all(JoinHandle::is_finished)
        };

        schedule("ok");
        wait_until(|| stamped.available_permits() == 1).await;
        for _ in 0..4 {
            schedule("ok");
        }
        assert_eq!(lock(&icons.active).as_ref().unwrap().len(), 1);
        stamped.try_acquire().unwrap().forget();
        release.add_permits(1);
        wait_until(done).await;
        let icon = SourceIcon::new(&paths, "peer", "ok").unwrap();
        assert_eq!(icon.read().unwrap(), b"source icon");
        schedule("ok");
        wait_until(done).await;
        assert_eq!(stamped.available_permits(), 0);

        let peer_dir = paths.resolve(AppFileType::Icon).join("peer");
        let damaged_path = peer_dir.join("ok.png");
        for size in [0, MAX_ICON_SIZE as u64 + 1] {
            fs::File::create(&damaged_path)
                .unwrap()
                .set_len(size)
                .unwrap();
            schedule("ok");
            wait_until(|| stamped.available_permits() == 1).await;
            assert_eq!(fs::metadata(&damaged_path).unwrap().len(), size);
            stamped.try_acquire().unwrap().forget();
            release.add_permits(1);
            wait_until(done).await;
            assert_eq!(icon.read().unwrap(), b"source icon");
        }

        schedule("interrupted");
        wait_until(|| stamped.available_permits() == 1).await;
        stamped.try_acquire().unwrap().forget();
        release.add_permits(1);
        wait_until(done).await;
        let icon = SourceIcon::new(&paths, "peer", "interrupted").unwrap();
        assert!(!icon.is_cached().unwrap());

        schedule("concurrent");
        wait_until(|| stamped.available_permits() == 1).await;
        stamped.try_acquire().unwrap().forget();
        let icon = SourceIcon::new(&paths, "peer", "concurrent").unwrap();
        icon.store(b"cached by another transfer").unwrap();
        release.add_permits(1);
        wait_until(done).await;
        assert_eq!(icon.read().unwrap(), b"cached by another transfer");
        schedule("oversized");
        schedule("redirect");
        wait_until(done).await;
        assert_eq!(stamped.available_permits(), 0);
        assert_eq!(peer_dir.read_dir().unwrap().count(), 2);
        icons.stop().await;
    }
}
