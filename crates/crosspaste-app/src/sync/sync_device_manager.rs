//! Port of Kotlin `SyncDeviceManager`: the per-device settings and the exit and removal
//! steps the resolver runs under the device's lock.
//!
//! Not ported: the v2 pairing helpers (`exchangeKeysForPairing`, `cancelPairing`,
//! `showToken`), deferred with the v2 fallback, and `showPairingCode`, which comes with the
//! pairing UI.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use crosspaste_core::net::ws::message_type;
use crosspaste_storage::paste::SqlPasteDao;
use crosspaste_storage::sync::{SqlSyncRuntimeInfoDao, SyncRuntimeInfo, sync_state};

use crate::net::HostAndPort;
use crate::net::client_api::sync::SyncClientApi;
use crate::net::ws::WsSessionManager;
use crate::secure::SecureStore;

type Result<T> = std::result::Result<T, crosspaste_storage::Error>;

/// How long a notice may wait for the peer's WebSocket session to write it. Kotlin only
/// buffers the frame; here the write is awaited, so a stuck session falls back to HTTP.
const WS_NOTICE_TIMEOUT: Duration = Duration::from_secs(2);

pub struct SyncDeviceManager {
    paste_dao: Arc<SqlPasteDao>,
    secure_store: Arc<SecureStore>,
    sync_client_api: Arc<SyncClientApi>,
    sync_runtime_info_dao: Arc<SqlSyncRuntimeInfoDao>,
    ws_sessions: Arc<WsSessionManager>,
    /// Blocking-pool-only gate shared with [`crate::sync::sync_manager::SyncManager`] to serialize
    /// peer-row inserts/updates against `remove_device` deletions without holding the in-memory
    /// `removing_devices` lock across SQLite I/O.
    peer_write_gate: Arc<Mutex<()>>,
}

impl SyncDeviceManager {
    pub fn new(
        paste_dao: Arc<SqlPasteDao>,
        secure_store: Arc<SecureStore>,
        sync_client_api: Arc<SyncClientApi>,
        sync_runtime_info_dao: Arc<SqlSyncRuntimeInfoDao>,
        ws_sessions: Arc<WsSessionManager>,
    ) -> Self {
        Self {
            paste_dao,
            secure_store,
            sync_client_api,
            sync_runtime_info_dao,
            ws_sessions,
            peer_write_gate: Arc::new(Mutex::new(())),
        }
    }

    /// Returns the blocking-pool gate that serializes peer storage writes against device removal.
    pub fn peer_write_gate(&self) -> Arc<Mutex<()>> {
        self.peer_write_gate.clone()
    }

    pub fn update_allow_send(&self, info: &SyncRuntimeInfo, allow_send: bool) -> Result<()> {
        self.sync_runtime_info_dao
            .update_allow_send(&SyncRuntimeInfo {
                allow_send,
                ..info.clone()
            })?;
        Ok(())
    }

    pub fn update_allow_receive(&self, info: &SyncRuntimeInfo, allow_receive: bool) -> Result<()> {
        self.sync_runtime_info_dao
            .update_allow_receive(&SyncRuntimeInfo {
                allow_receive,
                ..info.clone()
            })?;
        Ok(())
    }

    pub fn update_note_name(&self, info: &SyncRuntimeInfo, note_name: String) -> Result<()> {
        self.sync_runtime_info_dao
            .update_note_name(&SyncRuntimeInfo {
                note_name: Some(note_name),
                ..info.clone()
            })?;
        Ok(())
    }

    /// Tells a connected peer this device is going offline: over its WebSocket when there is
    /// one (extensions have no HTTP server), else over HTTP. Best effort.
    pub async fn notify_exit(&self, info: &SyncRuntimeInfo) {
        if info.connect_state != sync_state::CONNECTED {
            return;
        }
        let peer = &info.app_instance_id;
        if self
            .ws_sessions
            .send_control(peer, message_type::NOTIFY_EXIT, WS_NOTICE_TIMEOUT)
            .await
        {
            tracing::info!("notifyExit via WebSocket {peer}");
            return;
        }
        if let Some(host) = &info.connect_host_address {
            let _ = self
                .sync_client_api
                .notify_exit(peer, &HostAndPort::new(host, port(info)))
                .await;
        }
    }

    /// The peer said it is going offline.
    pub fn mark_exit(&self, info: &SyncRuntimeInfo) -> Result<()> {
        tracing::info!("markExit {}", info.app_instance_id);
        self.sync_runtime_info_dao
            .update_connect_info(&SyncRuntimeInfo {
                connect_state: sync_state::DISCONNECTED,
                ..info.clone()
            })?;
        Ok(())
    }

    /// Tells the peer (best effort), then forgets it: its WebSocket, its key, its record, and
    /// what was pulled from it. The notice goes first, because the HTTP one is authenticated
    /// with the key deleted here.
    pub async fn remove_device(&self, info: &SyncRuntimeInfo) -> Result<()> {
        let peer = &info.app_instance_id;
        let notified_via_ws = self
            .ws_sessions
            .send_control(peer, message_type::NOTIFY_REMOVE, WS_NOTICE_TIMEOUT)
            .await;
        if notified_via_ws {
            tracing::info!("notifyRemove via WebSocket {peer}");
        } else if let Some(host) = &info.connect_host_address {
            let _ = self
                .sync_client_api
                .notify_remove(peer, &HostAndPort::new(host, port(info)))
                .await;
        }

        self.ws_sessions.close_peer(peer);
        let peer_owned = peer.clone();
        let peer_write_gate = self.peer_write_gate.clone();
        let secure_store = self.secure_store.clone();
        let sync_runtime_info_dao = self.sync_runtime_info_dao.clone();
        let paste_dao = self.paste_dao.clone();
        tokio::task::spawn_blocking(move || {
            let _gate = crate::concurrency::lock(&peer_write_gate);
            secure_store.delete_crypt_public_key(&peer_owned)?;
            sync_runtime_info_dao.delete_sync_runtime_info(&peer_owned)?;
            paste_dao.delete_remote_paste_cursors(&peer_owned)
        })
        .await
        .map_err(|e| {
            crosspaste_storage::Error::ToSqlConversionFailure(Box::new(std::io::Error::other(
                format!("remove_device storage worker failed: {e}"),
            )))
        })?
    }
}

fn port(info: &SyncRuntimeInfo) -> u16 {
    u16::try_from(info.port).unwrap_or(0)
}

#[cfg(test)]
pub(crate) mod test_support {
    use std::sync::Mutex;

    use axum::Router;
    use axum::http::{StatusCode, Uri};
    use crosspaste_storage::path::UserDataPathProvider;

    use super::*;
    use crate::net::paste_client::PasteClient;
    use crate::sync::test_support::{Device, Served, serve};

    /// `device`'s device manager, with its own (unconnected) WebSocket sessions.
    pub fn device_manager(device: &Device) -> (SyncDeviceManager, Arc<SqlPasteDao>) {
        let paste_dao = Arc::new(SqlPasteDao::new(
            device.app_info.clone(),
            device.database.clone(),
            Arc::new(UserDataPathProvider::new(
                std::env::temp_dir().join(format!("crosspaste-test-unused-{}", device.id())),
            )),
        ));
        let paste_client = Arc::new(PasteClient::new(
            device.id().to_owned(),
            device.secure_store.clone(),
        ));
        let manager = SyncDeviceManager::new(
            paste_dao.clone(),
            device.secure_store.clone(),
            Arc::new(SyncClientApi::new(paste_client)),
            device.dao.clone(),
            Arc::default(),
        );
        (manager, paste_dao)
    }

    /// A peer that answers every request with 404 after `delay`, recording the paths asked.
    pub async fn recording_peer(delay: Duration) -> (Served, Arc<Mutex<Vec<String>>>) {
        let hits = Arc::new(Mutex::new(Vec::new()));
        let recorded = hits.clone();
        let router = Router::new().fallback(move |uri: Uri| {
            let recorded = recorded.clone();
            async move {
                tokio::time::sleep(delay).await;
                recorded.lock().unwrap().push(uri.path().to_owned());
                StatusCode::NOT_FOUND
            }
        });
        (serve(router).await, hits)
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::{device_manager, recording_peer};
    use super::*;
    use crate::sync::test_support::{Device, LOOPBACK, REFUSING};

    fn hits(recorded: &std::sync::Mutex<Vec<String>>) -> Vec<String> {
        recorded.lock().unwrap().clone()
    }

    #[tokio::test]
    async fn settings_are_written_to_the_device() {
        let local = Device::new("local");
        let peer = Device::new("peer");
        let info = local.know(&peer, 1, Vec::new(), sync_state::CONNECTED, None);
        let (manager, _) = device_manager(&local);

        manager.update_allow_send(&info, false).unwrap();
        manager
            .update_allow_receive(&local.stored(peer.id()), false)
            .unwrap();
        manager
            .update_note_name(&local.stored(peer.id()), "Desk".into())
            .unwrap();

        let stored = local.stored(peer.id());
        assert!(!stored.allow_send);
        assert!(!stored.allow_receive);
        assert_eq!(stored.note_name.as_deref(), Some("Desk"));
    }

    #[tokio::test]
    async fn exit_is_announced_only_to_a_connected_peer() {
        let local = Device::new("local");
        let peer = Device::new("peer");
        let (served, recorded) = recording_peer(Duration::ZERO).await;
        let (manager, _) = device_manager(&local);

        let info = local.know(
            &peer,
            served.port,
            Vec::new(),
            sync_state::DISCONNECTED,
            Some(LOOPBACK),
        );
        manager.notify_exit(&info).await;
        assert!(hits(&recorded).is_empty());

        let info = local.know(
            &peer,
            served.port,
            Vec::new(),
            sync_state::CONNECTED,
            Some(LOOPBACK),
        );
        manager.notify_exit(&info).await;
        // A peer without the challenge route gets the legacy notice.
        assert_eq!(
            hits(&recorded),
            ["/sync/control/challenge", "/sync/notifyExit"]
        );
    }

    #[tokio::test]
    async fn mark_exit_disconnects_the_device() {
        let local = Device::new("local");
        let peer = Device::new("peer");
        let info = local.know(&peer, 1, Vec::new(), sync_state::CONNECTED, Some(LOOPBACK));
        let (manager, _) = device_manager(&local);

        manager.mark_exit(&info).unwrap();

        assert_eq!(local.state_of(peer.id()), sync_state::DISCONNECTED);
    }

    fn seed_cursors(local: &Device, peer: &str) {
        let conn = local.database.connection();
        conn.execute(
            "INSERT INTO PasteRemoteCursorEntity(appInstanceId, remotePasteId) VALUES (?, 9)",
            [peer],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO PastePendingReceiveEntity(appInstanceId, remotePasteId) VALUES (?, 10)",
            [peer],
        )
        .unwrap();
    }

    fn cursor_rows(local: &Device, peer: &str) -> i64 {
        local
            .database
            .connection()
            .query_row(
                "SELECT (SELECT COUNT(*) FROM PasteRemoteCursorEntity WHERE appInstanceId = ?1)
                      + (SELECT COUNT(*) FROM PastePendingReceiveEntity WHERE appInstanceId = ?1)",
                [peer],
                |row| row.get(0),
            )
            .unwrap()
    }

    #[tokio::test]
    async fn removal_notifies_the_peer_then_forgets_it() {
        let local = Device::new("local");
        let peer = Device::new("peer");
        local.pair(&peer);
        let (served, recorded) = recording_peer(Duration::ZERO).await;
        let info = local.know(
            &peer,
            served.port,
            Vec::new(),
            sync_state::CONNECTED,
            Some(LOOPBACK),
        );
        seed_cursors(&local, peer.id());
        let (manager, _) = device_manager(&local);

        manager.remove_device(&info).await.unwrap();

        assert_eq!(
            hits(&recorded),
            ["/sync/control/challenge", "/sync/notifyRemove"]
        );
        assert!(!local.trusts(peer.id()));
        assert!(
            local
                .dao
                .get_sync_runtime_info(peer.id())
                .unwrap()
                .is_none()
        );
        assert_eq!(cursor_rows(&local, peer.id()), 0);
    }

    #[tokio::test]
    async fn removal_without_an_address_still_forgets_the_peer() {
        let local = Device::new("local");
        let peer = Device::new("peer");
        local.pair(&peer);
        let info = local.know(&peer, 1, Vec::new(), sync_state::CONNECTED, None);
        let (manager, _) = device_manager(&local);

        manager.remove_device(&info).await.unwrap();

        assert!(!local.trusts(peer.id()));
        assert!(
            local
                .dao
                .get_sync_runtime_info(peer.id())
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn an_unreachable_peer_does_not_block_removal() {
        let local = Device::new("local");
        let peer = Device::new("peer");
        local.pair(&peer);
        let info = local.know(&peer, 1, Vec::new(), sync_state::CONNECTED, Some(REFUSING));
        let (manager, _) = device_manager(&local);

        manager.remove_device(&info).await.unwrap();

        assert!(
            local
                .dao
                .get_sync_runtime_info(peer.id())
                .unwrap()
                .is_none()
        );
    }
}
