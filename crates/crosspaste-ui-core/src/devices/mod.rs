//! Devices page state, sticky online/offline grouping, nearby discovery filtering,
//! manual device addition, and Pairing v3 UI controller.
//!
//! 1:1 port of Kotlin:
//! - `com.crosspaste.ui.devices.DeviceGroups`
//! - `com.crosspaste.sync.GeneralNearbyDeviceManager` (blacklist + filtering)
//! - `com.crosspaste.ui.devices.PairingV3UiController` (`DefaultPairingV3UiController`)
//! - Device action & notification flows from `DeviceActionButton`, `NearbyDeviceActions`,
//!   and `AddDeviceDialog`.

mod cloud_source;
mod helpers;
mod models;
mod service;
#[cfg(test)]
mod tests;

pub use cloud_source::AccountRegistryCloudDeviceSource;

pub use helpers::*;
pub use models::*;
pub use service::*;

#[cfg(test)]
use crosspaste_app::net::manual_add::{fetch_manual_add_sync_info, prepare_manual_add_sync_info};
