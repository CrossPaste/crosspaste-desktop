//! Port of Kotlin `db/sync`: the devices this one syncs with (`SqlSyncRuntimeInfoDao`, with
//! its single-implementation `SyncRuntimeInfoDao` interface), their runtime record
//! (`SyncRuntimeInfo`), `ConnectInfo`, and `SyncState`.
//!
//! Kotlin's `ChangeType` is not ported: nothing in Kotlin uses it.

mod sync_runtime_info;
mod sync_runtime_info_dao;

pub use sync_runtime_info::{SyncRuntimeInfo, host_info_list_equal};
pub use sync_runtime_info_dao::SqlSyncRuntimeInfoDao;

/// Kotlin `SyncState`.
pub mod sync_state {
    pub const CONNECTED: i32 = 0;
    pub const CONNECTING: i32 = 1;
    pub const DISCONNECTED: i32 = 2;
    pub const UNMATCHED: i32 = 3;
    pub const UNVERIFIED: i32 = 4;
    pub const INCOMPATIBLE: i32 = 5;
}

/// Kotlin `ConnectInfo`: the address a connection to the device was made on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectInfo {
    pub network_prefix_length: i16,
    pub host_address: String,
}
