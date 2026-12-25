//! Device discovery and explicit paste sync tools (`list_devices`, `sync_paste_to_device`).

use crosspaste_storage::sync::{SyncRuntimeInfo, sync_state};
use serde_json::{Map, Value};

use crate::formatter::McpPasteItemFormatter;
use crate::protocol::CallToolResult;

use super::{McpToolProvider, optional_bool, required_non_blank_string, required_positive_i64};

impl McpToolProvider {
    pub(super) async fn list_devices(
        &self,
        arguments: Option<&Map<String, Value>>,
    ) -> CallToolResult {
        let connected_only = match optional_bool(arguments, "connected_only") {
            Ok(v) => v.unwrap_or(false),
            Err(err) => return CallToolResult::error(err),
        };

        let dao = self.sync_runtime_info_dao.clone();
        let devices =
            match tokio::task::spawn_blocking(move || dao.get_all_sync_runtime_infos()).await {
                Ok(Ok(devices)) => devices,
                Ok(Err(e)) => return CallToolResult::error(format!("Error: {e}")),
                Err(e) => return CallToolResult::error(format!("Error: {e}")),
            };

        let filtered: Vec<SyncRuntimeInfo> = if connected_only {
            devices
                .into_iter()
                .filter(|d| d.connect_state == sync_state::CONNECTED)
                .collect()
        } else {
            devices
        };

        if filtered.is_empty() {
            return if connected_only {
                CallToolResult::text("No connected devices found.")
            } else {
                CallToolResult::text("No devices found.")
            };
        }

        let mut text = format!("Devices ({}):\n\n", filtered.len());
        for device in &filtered {
            text.push_str(&format!("--- ID: {} ---\n", device.app_instance_id));
            text.push_str(&format!("Name: {}\n", device.display_name()));
            text.push_str(&format!("Platform: {}\n", device.platform.display_name()));
            text.push_str(&format!("Version: {}\n", device.app_version));
            text.push_str(&format!(
                "State: {}\n",
                connect_state_label(device.connect_state)
            ));
            text.push_str(&format!("Allow Send: {}\n", device.allow_send));
            text.push_str(&format!("Allow Receive: {}\n\n", device.allow_receive));
        }

        CallToolResult::text(text)
    }

    pub(super) async fn sync_paste_to_device(
        &self,
        arguments: Option<&Map<String, Value>>,
    ) -> CallToolResult {
        let paste_id = match required_positive_i64(arguments, "paste_id") {
            Ok(id) => id,
            Err(err) => return CallToolResult::error(err),
        };
        let device_id = match required_non_blank_string(arguments, "device_id") {
            Ok(raw) => raw.trim().to_owned(),
            Err(err) => return CallToolResult::error(err),
        };

        if device_id == self.app_info.app_instance_id {
            return CallToolResult::error("Error: cannot sync a paste to this same device.");
        }

        let paste_dao = self.paste_dao.clone();
        let sync_dao = self.sync_runtime_info_dao.clone();
        let target_device_id = device_id.clone();
        let loaded = tokio::task::spawn_blocking(move || {
            let paste = paste_dao.get_no_delete_paste_data(paste_id)?;
            let device = sync_dao.get_sync_runtime_info(&target_device_id)?;
            Ok::<_, crosspaste_storage::Error>((paste, device))
        })
        .await;

        let (paste, device) = match loaded {
            Ok(Ok(pair)) => pair,
            Ok(Err(e)) => return CallToolResult::error(format!("Error: {e}")),
            Err(e) => return CallToolResult::error(format!("Error: {e}")),
        };

        let Some(paste) = paste else {
            return CallToolResult::error(format!("No paste item found with ID: {paste_id}"));
        };
        if McpPasteItemFormatter::is_loading(&paste) {
            return CallToolResult::error(McpPasteItemFormatter::loading_message(&paste));
        }
        if paste.remote {
            return CallToolResult::error(
                "Error: only local clipboard items can be synced to another device.",
            );
        }

        let Some(device) = device else {
            return CallToolResult::error(format!(
                "Error: unknown device '{device_id}'. Use list_devices to see paired devices."
            ));
        };
        if !device.allow_send {
            return CallToolResult::error(format!(
                "Error: sending to device '{}' ({device_id}) is disabled.",
                device.display_name()
            ));
        }
        if device.connect_state != sync_state::CONNECTED {
            return CallToolResult::error(format!(
                "Error: device '{}' ({device_id}) is not connected (state: {}).",
                device.display_name(),
                connect_state_label(device.connect_state)
            ));
        }
        let is_file_type = paste.is_file_type();
        if is_file_type && device.platform.is_extension() {
            return CallToolResult::error(
                "Error: file and image pastes cannot be synced to browser extension devices.",
            );
        }

        let Some(bridge) = self.app_bridge.as_ref() else {
            return CallToolResult::error(
                "Error: device sync is unavailable in this server configuration.",
            );
        };

        match bridge
            .sync_paste_to_device(paste_id, is_file_type, &device_id)
            .await
        {
            Ok(()) => CallToolResult::text(format!(
                "Successfully synced paste item #{paste_id} (type: {}) to device '{}' ({device_id}).",
                paste.paste_type().name,
                device.display_name()
            )),
            Err(err) => CallToolResult::error(format!("Error: {err}")),
        }
    }
}

pub(super) fn connect_state_label(state: i32) -> &'static str {
    match state {
        sync_state::CONNECTED => "connected",
        sync_state::CONNECTING => "connecting",
        sync_state::DISCONNECTED => "disconnected",
        sync_state::UNMATCHED => "unmatched",
        sync_state::UNVERIFIED => "unverified",
        sync_state::INCOMPATIBLE => "incompatible",
        _ => "unknown",
    }
}
