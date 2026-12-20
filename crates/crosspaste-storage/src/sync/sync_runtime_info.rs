//! Port of Kotlin `SyncRuntimeInfo`. Kotlin marks it `@Serializable`, but nothing serializes it
//! (only its `hostInfoList` is stored as JSON), so this one is a plain struct.

use crosspaste_core::dto::sync::{HostInfo, SyncInfo};
use crosspaste_core::platform::Platform;
use crosspaste_core::time::now_epoch_millis;

use super::sync_state;

#[derive(Debug, Clone, PartialEq)]
pub struct SyncRuntimeInfo {
    pub app_instance_id: String,
    pub app_version: String,
    pub user_name: String,
    pub device_id: String,
    pub device_name: String,
    pub platform: Platform,
    pub host_info_list: Vec<HostInfo>,
    pub port: i32,
    pub note_name: Option<String>,
    pub connect_network_prefix_length: Option<i16>,
    pub connect_host_address: Option<String>,
    pub connect_state: i32,
    pub allow_send: bool,
    pub allow_receive: bool,
    pub create_time: i64,
    pub modify_time: i64,
}

impl SyncRuntimeInfo {
    /// Kotlin `createSyncRuntimeInfo`: a disconnected record of a newly seen device.
    pub fn from_sync_info(sync_info: &SyncInfo) -> Self {
        let now = now_epoch_millis();
        Self {
            app_instance_id: sync_info.app_info.app_instance_id.clone(),
            app_version: sync_info.app_info.app_version.clone(),
            user_name: sync_info.app_info.user_name.clone(),
            device_id: sync_info.endpoint_info.device_id.clone(),
            device_name: sync_info.endpoint_info.device_name.clone(),
            platform: sync_info.endpoint_info.platform.clone(),
            host_info_list: sync_info.endpoint_info.host_info_list.clone(),
            port: sync_info.endpoint_info.port,
            note_name: None,
            connect_network_prefix_length: None,
            connect_host_address: None,
            connect_state: sync_state::DISCONNECTED,
            allow_send: true,
            allow_receive: true,
            create_time: now,
            modify_time: now,
        }
    }

    /// Kotlin `getDeviceDisplayName`: the user's note wins over the advertised name.
    pub fn display_name(&self) -> &str {
        self.note_name.as_deref().unwrap_or(&self.device_name)
    }

    /// Whether `sync_info` describes the device differently from this record.
    pub fn diff_sync_info(&self, sync_info: &SyncInfo) -> bool {
        let app_info = &sync_info.app_info;
        let endpoint_info = &sync_info.endpoint_info;
        self.port != endpoint_info.port
            || !host_info_list_equal(&self.host_info_list, &endpoint_info.host_info_list)
            || self.app_instance_id != app_info.app_instance_id
            || self.app_version != app_info.app_version
            || self.user_name != app_info.user_name
            || self.device_id != endpoint_info.device_id
            || self.device_name != endpoint_info.device_name
            || self.platform != endpoint_info.platform
    }
}

/// Kotlin `hostInfoListEqual`: the same (address, prefix) pairs, in any order. `last_seen` is
/// left out: it is a local recency stamp refreshed on every merge, so counting it would make
/// every re-advertisement a change. The prefix counts: it feeds address selection and the
/// same-subnet checks.
pub fn host_info_list_equal(list: &[HostInfo], other: &[HostInfo]) -> bool {
    if list.len() != other.len() {
        return false;
    }
    sorted_keys(list) == sorted_keys(other)
}

fn sorted_keys(hosts: &[HostInfo]) -> Vec<(&str, i16)> {
    let mut keys: Vec<(&str, i16)> = hosts
        .iter()
        .map(|h| (h.host_address.as_str(), h.network_prefix_length))
        .collect();
    keys.sort_unstable();
    keys
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(prefix: i16, address: &str, last_seen: i64) -> HostInfo {
        HostInfo {
            network_prefix_length: prefix,
            host_address: address.into(),
            last_seen,
        }
    }

    #[test]
    fn host_lists_compare_by_address_and_prefix_in_any_order() {
        let a = [host(24, "10.0.0.1", 1), host(24, "10.0.0.2", 2)];
        let reordered = [host(24, "10.0.0.2", 9), host(24, "10.0.0.1", 9)];
        assert!(host_info_list_equal(&a, &reordered));
        assert!(!host_info_list_equal(&a, &[host(24, "10.0.0.1", 1)]));
        assert!(!host_info_list_equal(
            &[host(24, "10.0.0.1", 1)],
            &[host(32, "10.0.0.1", 1)]
        ));
    }
}
