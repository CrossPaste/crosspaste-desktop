//! Devices for the sync tests: each with its own database, key pair, and interfaces, served
//! on the loopback address when it plays the peer. Two devices on one machine differ by port.
//!
//! `::1` is used as an address that refuses at once: the servers listen on IPv4 only.

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::middleware;
use crosspaste_core::app_info::AppInfo;
use crosspaste_core::dto::sync::{EndpointInfo, HostInfo, SyncInfo};
use crosspaste_storage::Database;
use crosspaste_storage::sync::{SqlSyncRuntimeInfoDao, SyncRuntimeInfo};
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::app_info_factory::create_app_info;
use crate::endpoint_info_factory::EndpointInfoFactory;
use crate::net::network_interface::{
    DiscoverySelection, NetworkInterfaceInfo, NetworkInterfaceService,
};
use crate::net::plugin::server_encryption::server_encryption;
use crate::net::routing::sync::{SyncRouting, sync_routing};
use crate::net::sync_api::VersionRelation;
use crate::net::sync_info_factory::SyncInfoFactory;
use crate::secure::SecureStore;
use crate::sync::sync_event::ResolveCallback;
use crate::sync::sync_manager::SyncManager;
use crate::sync::sync_polling_manager::SyncPollingManager;
use crate::sync::sync_resolver::SyncResolver;

pub const LOOPBACK: &str = "127.0.0.1";
/// An address nothing answers on (the test servers are IPv4 only), refused at once.
pub const REFUSING: &str = "::1";

pub fn loopback_interface() -> NetworkInterfaceInfo {
    NetworkInterfaceInfo {
        name: "lo-test".into(),
        network_prefix_length: 8,
        host_address: LOOPBACK.into(),
        is_likely_virtual: false,
        kind: Default::default(),
    }
}

pub fn host(address: &str, last_seen: i64) -> HostInfo {
    HostInfo {
        network_prefix_length: 8,
        host_address: address.into(),
        last_seen,
    }
}

pub struct Device {
    pub app_info: AppInfo,
    pub secure_store: Arc<SecureStore>,
    pub dao: Arc<SqlSyncRuntimeInfoDao>,
    pub database: Arc<Database>,
    /// The interfaces the device sees; change them to move it or take it offline.
    pub interfaces: Arc<Mutex<Vec<NetworkInterfaceInfo>>>,
    pub network_interface_service: Arc<NetworkInterfaceService>,
    pub sync_info_factory: Arc<SyncInfoFactory>,
    pub port: watch::Sender<u16>,
}

impl Device {
    /// A device on the loopback interface. Its port reads as 1 until it serves.
    pub fn new(app_instance_id: &str) -> Self {
        let interfaces = Arc::new(Mutex::new(vec![loopback_interface()]));
        let enumerated = interfaces.clone();
        let network_interface_service = Arc::new(NetworkInterfaceService::with_enumerate(
            DiscoverySelection {
                enable_discovery: true,
                use_network_interfaces: "[]".into(),
            },
            Box::new(move || enumerated.lock().unwrap().clone()),
        ));
        let (port, port_receiver) = watch::channel(1);
        let app_info = create_app_info(app_instance_id.into());
        let database = Arc::new(Database::open_in_memory().unwrap());
        let sync_info_factory = Arc::new(SyncInfoFactory::new(
            app_info.clone(),
            EndpointInfoFactory::new(port_receiver, crate::platform_utils::platform().clone())
                .with_device_id(format!("device-{app_instance_id}")),
        ));
        Self {
            app_info,
            secure_store: Arc::new(SecureStore::in_memory()),
            dao: Arc::new(SqlSyncRuntimeInfoDao::new(database.clone())),
            database,
            interfaces,
            network_interface_service,
            sync_info_factory,
            port,
        }
    }

    pub fn id(&self) -> &str {
        &self.app_info.app_instance_id
    }

    /// Each device saves the other's key, as pairing leaves them.
    pub fn pair(&self, other: &Device) {
        self.trust(other.id(), other);
        other.trust(self.id(), self);
    }

    /// Saves `other`'s key under `app_instance_id`.
    pub fn trust(&self, app_instance_id: &str, other: &Device) {
        self.secure_store
            .save_crypt_public_key(
                app_instance_id,
                &other
                    .secure_store
                    .secure_key_pair()
                    .crypt_public_key_bytes(),
            )
            .unwrap();
    }

    pub fn trusts(&self, app_instance_id: &str) -> bool {
        self.secure_store
            .exist_crypt_public_key(app_instance_id)
            .unwrap()
    }

    pub fn sync_manager(&self) -> Arc<SyncManager> {
        super::sync_manager::test_support::sync_manager(
            self.id(),
            self.dao.clone(),
            self.secure_store.clone(),
            self.network_interface_service.clone(),
            self.sync_info_factory.clone(),
        )
    }

    /// A manager whose WebSocket sessions are those of the returned connector, so the
    /// connector's sessions feed the manager (as in `AppModule`).
    pub fn sync_manager_with_websocket(
        &self,
    ) -> (Arc<SyncManager>, crate::net::ws::WsClientConnector) {
        let connector = crate::net::ws::WsClientConnector::new(
            self.app_info.clone(),
            self.secure_store.clone(),
            Arc::default(),
        );
        let resolver = super::sync_resolver::test_support::sync_resolver_with_websocket(
            self.id(),
            self.dao.clone(),
            self.secure_store.clone(),
            self.network_interface_service.clone(),
            self.sync_info_factory.clone(),
            connector.clone(),
        );
        let manager = Arc::new(SyncManager::new(Arc::new(resolver), self.dao.clone()));
        (manager, connector)
    }

    pub fn resolver(&self) -> SyncResolver {
        super::sync_resolver::test_support::sync_resolver(
            self.id(),
            self.dao.clone(),
            self.secure_store.clone(),
            self.network_interface_service.clone(),
            self.sync_info_factory.clone(),
        )
    }

    pub fn resolver_with_websocket(
        &self,
        connector: crate::net::ws::WsClientConnector,
    ) -> SyncResolver {
        super::sync_resolver::test_support::sync_resolver_with_websocket(
            self.id(),
            self.dao.clone(),
            self.secure_store.clone(),
            self.network_interface_service.clone(),
            self.sync_info_factory.clone(),
            connector,
        )
    }

    /// Serves this device's sync routes on the loopback address; returns the port.
    pub async fn serve(&self) -> Served {
        self.serve_routes(self.sync_manager(), Router::new()).await
    }

    pub async fn serve_routes(&self, manager: Arc<SyncManager>, routes: Router) -> Served {
        let routing = Arc::new(SyncRouting {
            app_info: self.app_info.clone(),
            network_interface_service: self.network_interface_service.clone(),
            secure_store: self.secure_store.clone(),
            sync_info_factory: self.sync_info_factory.clone(),
            sync_manager: manager,
            control_challenge_store: Default::default(),
            enable_remote_show_pairing_code: true,
            config_manager: None,
            acceptance_window: Arc::new(
                crate::pairing::acceptance_window::PairingAcceptanceWindow::with_defaults(
                    crate::pairing::system_clock(),
                ),
            ),
            show_pairing_code_tx: None,
            qr_token_service: None,
            qr_rate_limiter: None,
            version_coordinator: None,
            pairing_v3_service: None,
            nearby_devices: None,
        });
        let router = sync_routing(routing)
            .merge(routes)
            .layer(middleware::from_fn_with_state(
                self.secure_store.clone(),
                server_encryption,
            ));
        let served = serve(router).await;
        self.port.send_replace(served.port);
        served
    }

    /// Records `peer` in this device's database, in `state`, as listening on `port` at
    /// `hosts`, connected (or trying to) on `connect_host`.
    pub fn know(
        &self,
        peer: &Device,
        port: u16,
        hosts: Vec<HostInfo>,
        state: i32,
        connect_host: Option<&str>,
    ) -> SyncRuntimeInfo {
        self.know_as(peer.id(), port, hosts, state, connect_host)
    }

    pub fn know_as(
        &self,
        app_instance_id: &str,
        port: u16,
        hosts: Vec<HostInfo>,
        state: i32,
        connect_host: Option<&str>,
    ) -> SyncRuntimeInfo {
        let sync_info = SyncInfo {
            app_info: create_app_info(app_instance_id.into()),
            endpoint_info: EndpointInfo {
                device_id: "device".into(),
                device_name: "Peer".into(),
                platform: crate::platform_utils::platform().clone(),
                host_info_list: Vec::new(),
                port: i32::from(port),
            },
        };
        self.dao
            .insert_or_update_sync_info(&sync_info, None)
            .unwrap();
        let info = SyncRuntimeInfo {
            host_info_list: hosts,
            connect_host_address: connect_host.map(str::to_owned),
            connect_network_prefix_length: connect_host.map(|_| 8),
            connect_state: state,
            ..self.stored(app_instance_id)
        };
        self.dao.update_connect_info(&info).unwrap();
        self.set_hosts(app_instance_id, &info.host_info_list);
        self.stored(app_instance_id)
    }

    /// Writes the host list as given: every DAO write stamps it, and a test needs to
    /// control the recency order.
    fn set_hosts(&self, app_instance_id: &str, hosts: &[HostInfo]) {
        self.database
            .connection()
            .execute(
                "UPDATE SyncRuntimeInfoEntity SET hostInfo = ? WHERE appInstanceId = ?",
                [
                    serde_json::to_string(hosts).unwrap(),
                    app_instance_id.to_owned(),
                ],
            )
            .unwrap();
    }

    pub fn stored(&self, app_instance_id: &str) -> SyncRuntimeInfo {
        self.dao
            .get_sync_runtime_info(app_instance_id)
            .unwrap()
            .expect("a known device")
    }

    pub fn state_of(&self, app_instance_id: &str) -> i32 {
        self.stored(app_instance_id).connect_state
    }
}

/// A router served on the loopback address until dropped.
pub struct Served {
    pub port: u16,
    task: JoinHandle<()>,
}

impl Drop for Served {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub async fn serve(router: Router) -> Served {
    let listener = tokio::net::TcpListener::bind((LOOPBACK, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let task = tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap();
    });
    Served { port, task }
}

/// A loopback port nothing listens on.
pub async fn closed_port() -> u16 {
    let listener = tokio::net::TcpListener::bind((LOOPBACK, 0)).await.unwrap();
    listener.local_addr().unwrap().port()
}

/// A resolve callback whose version relation and backoff the test can read.
pub struct Callback {
    pub version_relation: Arc<watch::Sender<VersionRelation>>,
    pub polling: Arc<SyncPollingManager>,
}

impl Callback {
    pub fn new() -> Self {
        Self {
            // Not EqualTo, so a test sees whether the resolver set it
            version_relation: Arc::new(watch::Sender::new(VersionRelation::LowerThan)),
            polling: Arc::new(SyncPollingManager::new()),
        }
    }

    /// As a manual resolve: no backoff.
    pub fn manual(&self) -> ResolveCallback {
        ResolveCallback::new(self.version_relation.clone(), None, None)
    }

    pub fn polling(&self) -> ResolveCallback {
        ResolveCallback::new(
            self.version_relation.clone(),
            Some(self.polling.clone()),
            None,
        )
    }

    pub fn version_relation(&self) -> VersionRelation {
        *self.version_relation.borrow()
    }
}

/// Waits (up to five seconds) until `condition` holds.
pub async fn wait_until(condition: impl Fn() -> bool) {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while !condition() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "condition not met in time"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}
