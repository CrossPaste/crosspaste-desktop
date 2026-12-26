//! Port of Kotlin `EndpointInfoFactory`: how this device describes itself to peers.

use std::sync::OnceLock;

use crosspaste_core::dto::sync::{EndpointInfo, HostInfo};
use crosspaste_core::platform::Platform;
use tokio::sync::watch;

use crate::device;

pub struct EndpointInfoFactory {
    /// The port the paste server bound, `0` until it has started (Kotlin `portFlow`).
    server_port: watch::Receiver<u16>,
    platform: Platform,
    device_id: OnceLock<String>,
    device_name: OnceLock<String>,
}

impl EndpointInfoFactory {
    pub fn new(server_port: watch::Receiver<u16>, platform: Platform) -> Self {
        Self {
            server_port,
            platform,
            device_id: OnceLock::new(),
            device_name: OnceLock::new(),
        }
    }

    pub fn with_device_id(self, device_id: impl Into<String>) -> Self {
        let _ = self.device_id.set(device_id.into());
        self
    }

    pub fn device_id(&self) -> String {
        self.device_id.get_or_init(device::device_id).clone()
    }

    pub fn device_name(&self) -> String {
        self.device_name.get_or_init(device::device_name).clone()
    }

    pub fn current_port(&self) -> u16 {
        *self.server_port.borrow()
    }

    /// Waits for the paste server to be listening, as Kotlin does.
    pub async fn create_endpoint_info(&self, host_info_list: Vec<HostInfo>) -> EndpointInfo {
        let mut server_port = self.server_port.clone();
        // An error means the server is gone (shutdown): its last port is still the best answer.
        let waited = server_port
            .wait_for(|port| *port > 0)
            .await
            .map(|port| *port);
        let port = waited.unwrap_or_else(|_| *server_port.borrow());
        self.build_endpoint_info(host_info_list, port)
    }

    /// Non-blocking variant of [`Self::create_endpoint_info`]. Returns `None` when the local
    /// server has not bound a listening port yet (`port == 0`), preventing callers holding
    /// per-device locks (such as outbound heartbeats) from stalling.
    ///
    /// Port of Kotlin `EndpointInfoFactory.createEndpointInfoIfReady` (#5353).
    pub fn create_endpoint_info_if_ready(
        &self,
        host_info_list: Vec<HostInfo>,
    ) -> Option<EndpointInfo> {
        let port = *self.server_port.borrow();
        if port == 0 {
            return None;
        }
        Some(self.build_endpoint_info(host_info_list, port))
    }

    fn build_endpoint_info(&self, host_info_list: Vec<HostInfo>, port: u16) -> EndpointInfo {
        EndpointInfo {
            device_id: self.device_id.get_or_init(device::device_id).clone(),
            device_name: self.device_name.get_or_init(device::device_name).clone(),
            platform: self.platform.clone(),
            host_info_list,
            port: i32::from(port),
        }
    }
}
