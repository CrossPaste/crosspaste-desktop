//! Port of Kotlin `SyncInfoFactory`: this device's [`SyncInfo`] for the given addresses.

use crosspaste_core::app_info::AppInfo;
use crosspaste_core::dto::sync::{HostInfo, SyncInfo};

use crate::endpoint_info_factory::EndpointInfoFactory;

pub struct SyncInfoFactory {
    app_info: AppInfo,
    endpoint_info_factory: EndpointInfoFactory,
}

impl SyncInfoFactory {
    pub fn new(app_info: AppInfo, endpoint_info_factory: EndpointInfoFactory) -> Self {
        Self {
            app_info,
            endpoint_info_factory,
        }
    }

    pub fn app_instance_id(&self) -> &str {
        &self.app_info.app_instance_id
    }

    pub fn device_id(&self) -> String {
        self.endpoint_info_factory.device_id()
    }

    pub fn device_name(&self) -> String {
        self.endpoint_info_factory.device_name()
    }

    pub fn current_port(&self) -> u16 {
        self.endpoint_info_factory.current_port()
    }

    pub async fn create_sync_info(&self, host_info_list: Vec<HostInfo>) -> SyncInfo {
        SyncInfo {
            app_info: self.app_info.clone(),
            endpoint_info: self
                .endpoint_info_factory
                .create_endpoint_info(host_info_list)
                .await,
        }
    }

    /// Non-blocking variant of [`Self::create_sync_info`]. Returns `None` when the local
    /// inbound server has not yet bound a listening port (`port == 0`).
    ///
    /// Port of Kotlin `SyncInfoFactory.createSyncInfoIfReady` (#5353).
    pub fn create_sync_info_if_ready(&self, host_info_list: Vec<HostInfo>) -> Option<SyncInfo> {
        self.endpoint_info_factory
            .create_endpoint_info_if_ready(host_info_list)
            .map(|endpoint_info| SyncInfo {
                app_info: self.app_info.clone(),
                endpoint_info,
            })
    }
}
