use crosspaste_storage::Database;
use crosspaste_storage::sync::SqlSyncRuntimeInfoDao;
use tokio::sync::watch;

use super::*;
use crate::app_info_factory::create_app_info;
use crate::endpoint_info_factory::EndpointInfoFactory;
use crate::net::network_interface::{DiscoverySelection, NetworkInterfaceInfo};

/// The address the tests' fixed interface list gives this device.
pub const LOCAL_ADDRESS: &str = "127.0.0.1";

pub struct Fixture {
    pub routing: Arc<SyncRouting>,
    pub sync_runtime_info_dao: Arc<SqlSyncRuntimeInfoDao>,
    /// Publish the server's bound port here once it has started.
    pub port: watch::Sender<u16>,
}

/// The sync routes of `app_instance_id`, over an in-memory database and one fixed
/// interface on the loopback address (which the tests dial).
#[allow(dead_code)]
pub fn fixture(app_instance_id: &str, secure_store: Arc<SecureStore>) -> Fixture {
    fixture_with(app_instance_id, secure_store, true)
}

pub fn fixture_with(
    app_instance_id: &str,
    secure_store: Arc<SecureStore>,
    enable_discovery: bool,
) -> Fixture {
    fixture_with_pairing(
        app_instance_id,
        secure_store,
        enable_discovery,
        true,
        Arc::new(PairingAcceptanceWindow::with_defaults(
            crate::pairing::system_clock(),
        )),
    )
}

pub fn fixture_with_pairing(
    app_instance_id: &str,
    secure_store: Arc<SecureStore>,
    enable_discovery: bool,
    enable_remote_show_pairing_code: bool,
    acceptance_window: Arc<PairingAcceptanceWindow>,
) -> Fixture {
    fixture_with_pairing_and_db(
        app_instance_id,
        secure_store,
        Arc::new(Database::open_in_memory().unwrap()),
        enable_discovery,
        enable_remote_show_pairing_code,
        acceptance_window,
    )
}

pub fn fixture_with_pairing_and_db(
    app_instance_id: &str,
    secure_store: Arc<SecureStore>,
    database: Arc<Database>,
    enable_discovery: bool,
    enable_remote_show_pairing_code: bool,
    acceptance_window: Arc<PairingAcceptanceWindow>,
) -> Fixture {
    let dao = Arc::new(SqlSyncRuntimeInfoDao::new(database));
    let (port, port_receiver) = watch::channel(0);
    let app_info = create_app_info(app_instance_id.into());
    let interfaces = vec![NetworkInterfaceInfo {
        name: "lo-test".into(),
        network_prefix_length: 8,
        host_address: LOCAL_ADDRESS.into(),
        is_likely_virtual: false,
        kind: Default::default(),
    }];
    let network_interface_service = NetworkInterfaceService::with_enumerate(
        DiscoverySelection {
            enable_discovery,
            network_interfaces: Vec::new(),
        },
        Box::new(move || interfaces.clone()),
    );
    let endpoint_info_factory =
        EndpointInfoFactory::new(port_receiver, crate::platform_utils::platform().clone())
            .with_device_id(format!("device-{app_instance_id}"));
    let network_interface_service = Arc::new(network_interface_service);
    let sync_info_factory = Arc::new(SyncInfoFactory::new(
        app_info.clone(),
        endpoint_info_factory,
    ));
    let sync_manager = crate::sync::sync_manager::test_support::sync_manager(
        &app_info.app_instance_id,
        dao.clone(),
        secure_store.clone(),
        network_interface_service.clone(),
        sync_info_factory.clone(),
    );
    let routing = Arc::new(SyncRouting {
        app_info,
        network_interface_service,
        secure_store,
        sync_info_factory,
        sync_manager,
        control_challenge_store: ControlChallengeStore::default(),
        enable_remote_show_pairing_code,
        config_manager: None,
        acceptance_window,
        show_pairing_code_tx: None,
        qr_token_service: None,
        qr_rate_limiter: None,
        version_coordinator: None,
        pairing_v3_service: None,
        nearby_devices: None,
    });
    Fixture {
        routing,
        sync_runtime_info_dao: dao,
        port,
    }
}
