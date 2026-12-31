use std::sync::Arc;

use crate::error::UiError;
use crate::network_interfaces::{
    NetworkInterfacesListener, NetworkInterfacesService, NetworkInterfacesSnapshot,
    NetworkInterfacesSubscriptionHandle,
};
use crate::network_profile::{
    NetworkProfileListener, NetworkProfileSnapshot, NetworkProfileSubscriptionHandle,
};
use crate::settings::{
    SettingsListener, SettingsPatch, SettingsSnapshot, SettingsSubscriptionHandle,
};
use crate::shortcuts::{
    ShortcutAction, ShortcutKeyViewModel, ShortcutUpdateResult, ShortcutsListener,
    ShortcutsSnapshot, ShortcutsSubscriptionHandle,
};
use crate::sync_progress::{
    SyncProgressListener, SyncProgressService, SyncProgressSnapshot, SyncProgressSubscriptionHandle,
};

use super::AppHost;

impl AppHost {
    /// Returns the current revisioned settings snapshot.
    pub fn current_settings(&self) -> Result<SettingsSnapshot, UiError> {
        if !self.is_running() {
            return Err(UiError::HostStopped);
        }
        Ok(self.settings.current_snapshot())
    }

    /// Reconciles `enable_auto_start_up` with the live OS login-item / StartupTask state
    /// (read-only OS probe; never calls `register()` / `unregister()`) and returns the latest
    /// settings snapshot.
    pub fn refresh_launch_at_login(&self) -> Result<SettingsSnapshot, UiError> {
        if !self.is_running() {
            return Err(UiError::HostStopped);
        }
        Ok(self.settings.refresh_launch_at_login())
    }

    /// Applies a partial settings update through the abstracted [`ConfigManager`] / [`ConfigStore`]
    /// and notifies all settings subscribers.
    ///
    /// When `enable_mcp_server` or `mcp_server_port` changes, the live MCP server is started,
    /// restarted, or stopped atomically *before* committing the config, so a bind failure leaves
    /// both the running server and persisted config untouched.
    pub fn update_settings(&self, patch: SettingsPatch) -> Result<SettingsSnapshot, UiError> {
        if !self.is_running() {
            return Err(UiError::HostStopped);
        }
        if patch.enable_mcp_server.is_none() && patch.mcp_server_port.is_none() {
            return self.settings.update(patch);
        }

        if let Some(port) = patch.mcp_server_port
            && port < 1024
        {
            return Err(UiError::InvalidInput(
                "mcp_server_port must be between 1024 and 65535".into(),
            ));
        }

        let _storage_guard = self
            .storage_lifecycle_lock
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let _mcp_guard = self
            .mcp_update_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        let (mcp_server, runtime) = {
            let guard = self
                .service_host
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let host = guard.as_ref().ok_or(UiError::HostStopped)?;
            let app = host.app().ok_or(UiError::HostStopped)?;
            let runtime = host.runtime_handle().ok_or(UiError::HostStopped)?;
            (app.mcp_server().clone(), runtime)
        };

        let prev = self.settings.current_snapshot();
        let prev_running_port = mcp_server.port();
        let next_enabled = patch.enable_mcp_server.unwrap_or(prev.enable_mcp_server);
        let next_port = patch.mcp_server_port.unwrap_or(prev.mcp_server_port);

        if next_enabled {
            tracing::info!(
                port = next_port,
                "Applying MCP server start/restart from settings"
            );
            runtime
                .block_on(mcp_server.restart(i32::from(next_port)))
                .map_err(|e| {
                    tracing::warn!(port = next_port, error = %e, "MCP server failed to bind");
                    UiError::InvalidInput(format!(
                        "MCP server failed to bind 127.0.0.1:{next_port}: {e}"
                    ))
                })?;
        } else {
            tracing::info!("Stopping MCP server from settings");
            runtime.block_on(mcp_server.stop());
        }

        match self.settings.update(patch) {
            Ok(snapshot) => Ok(snapshot),
            Err(error) => {
                tracing::warn!(%error, prev_running_port, "Persisting MCP settings failed; rolling back server state");
                // Roll back the live MCP server if persisting the config failed.
                if prev_running_port != 0 {
                    let _ = runtime.block_on(mcp_server.restart(i32::from(prev_running_port)));
                } else {
                    runtime.block_on(mcp_server.stop());
                }
                Err(error)
            }
        }
    }

    /// Subscribes to live, watch-coalesced settings snapshots.
    pub fn subscribe_settings(
        &self,
        listener: Arc<dyn SettingsListener>,
    ) -> Result<SettingsSubscriptionHandle, UiError> {
        if !self.is_running() {
            return Err(UiError::HostStopped);
        }
        Ok(self.settings.subscribe(listener))
    }

    // MARK: - Network Interfaces & OS Network / Sleep-Wake Recovery

    fn network_interfaces_service(&self) -> Result<Arc<NetworkInterfacesService>, UiError> {
        if !self.is_running() {
            return Err(UiError::HostStopped);
        }
        self.network_interfaces
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .ok_or(UiError::HostStopped)
    }

    /// Returns the current sorted active IPv4 network interfaces.
    pub fn current_network_interfaces(&self) -> Result<NetworkInterfacesSnapshot, UiError> {
        Ok(self.network_interfaces_service()?.current_snapshot())
    }

    /// Subscribes to live, debounced sorted IPv4 network interface snapshots (off the UI thread).
    pub fn subscribe_network_interfaces(
        &self,
        listener: Arc<dyn NetworkInterfacesListener>,
    ) -> Result<NetworkInterfacesSubscriptionHandle, UiError> {
        Ok(self.network_interfaces_service()?.subscribe(listener))
    }

    // MARK: - Sync Transfer Progress

    fn sync_progress_service(&self) -> Result<Arc<SyncProgressService>, UiError> {
        if !self.is_running() {
            return Err(UiError::HostStopped);
        }
        self.sync_progress
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .ok_or(UiError::HostStopped)
    }

    /// Returns the current ordered list of active file/image sync transfer progress items.
    pub fn current_sync_progress(&self) -> Result<SyncProgressSnapshot, UiError> {
        Ok(self.sync_progress_service()?.current_snapshot())
    }

    /// Subscribes to live, coalesced file/image sync transfer progress snapshots.
    pub fn subscribe_sync_progress(
        &self,
        listener: Arc<dyn SyncProgressListener>,
    ) -> Result<SyncProgressSubscriptionHandle, UiError> {
        Ok(self.sync_progress_service()?.subscribe(listener))
    }

    /// Notifies the host that the OS reported a network state change (e.g. macOS `NWPathMonitor`).
    pub fn notify_network_changed(&self) -> Result<(), UiError> {
        tracing::info!("OS network change notification received");
        let guard = self
            .service_host
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let host = guard.as_ref().ok_or(UiError::HostStopped)?;
        let app = host.app().ok_or(UiError::HostStopped)?;
        app.notify_network_change();
        drop(guard);
        if let Ok(profile) = self.network_profile_service() {
            profile.notify_network_environment_changed();
        }
        Ok(())
    }

    /// Notifies the host that the machine woke from sleep (e.g. macOS `NSWorkspace.didWakeNotification`):
    /// refreshes live interfaces, forces an mDNS daemon rebuild, and triggers peer reconnection.
    pub fn notify_system_wake(&self) -> Result<(), UiError> {
        tracing::info!("OS system wake notification received");
        let guard = self
            .service_host
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let host = guard.as_ref().ok_or(UiError::HostStopped)?;
        let app = host.app().ok_or(UiError::HostStopped)?;
        app.notify_system_wake();
        drop(guard);
        if let Ok(profile) = self.network_profile_service() {
            profile.notify_network_environment_changed();
        }
        Ok(())
    }

    // MARK: - Windows Network / Firewall Diagnosis

    /// Returns the latest Windows network/firewall discovery diagnosis snapshot.
    pub fn current_network_profile(&self) -> Result<NetworkProfileSnapshot, UiError> {
        Ok(self.network_profile_service()?.current_snapshot())
    }

    /// Subscribes to live Windows network/firewall discovery diagnosis updates.
    pub fn subscribe_network_profile(
        &self,
        listener: Arc<dyn NetworkProfileListener>,
    ) -> Result<NetworkProfileSubscriptionHandle, UiError> {
        Ok(self.network_profile_service()?.subscribe(listener))
    }

    /// Triggers an asynchronous re-probe of the active Windows network profile and firewall rules.
    pub fn refresh_network_profile(&self) -> Result<(), UiError> {
        self.network_profile_service()?.trigger_refresh();
        Ok(())
    }

    /// Updates Main Window visibility (`AttentionSurface.MAIN_WINDOW`) to gate background
    /// Windows COM network/firewall polling.
    pub fn set_main_window_visible(&self, visible: bool) -> Result<(), UiError> {
        self.network_profile_service()?
            .set_main_window_visible(visible);
        Ok(())
    }

    /// Opens the network warning modal dialog when the current diagnosis is blocking.
    pub fn show_network_warning(&self) -> Result<(), UiError> {
        self.network_profile_service()?.show_warning();
        Ok(())
    }

    /// Hides the network warning modal dialog and persists the dismissed diagnosis fingerprint.
    pub fn dismiss_network_warning(&self) -> Result<(), UiError> {
        self.network_profile_service()?.dismiss_warning();
        Ok(())
    }

    /// Opens Windows Control Panel Advanced Sharing Settings (Network Discovery toggle).
    pub fn open_network_settings(&self) -> Result<(), UiError> {
        self.network_profile_service()?.open_network_settings();
        Ok(())
    }

    // MARK: - Global Shortcuts

    /// Returns the platform key catalog (81 keys with persisted `VC_*` codes, native `raw_code`,
    /// keycap labels, and modifier flags).
    pub fn shortcut_key_catalog(&self) -> Vec<ShortcutKeyViewModel> {
        self.shortcuts.key_catalog()
    }

    /// Returns the current revisioned global shortcuts snapshot.
    pub fn current_shortcuts(&self) -> Result<ShortcutsSnapshot, UiError> {
        if !self.is_running() {
            return Err(UiError::HostStopped);
        }
        Ok(self.shortcuts.current_snapshot())
    }

    /// Updates and persists a single shortcut binding to `shortcut-keys.properties`, validating
    /// against the reserved system paste shortcut and duplicate assignments.
    pub fn update_shortcut(
        &self,
        action: ShortcutAction,
        key_codes: Vec<i32>,
    ) -> Result<ShortcutUpdateResult, UiError> {
        if !self.is_running() {
            return Err(UiError::HostStopped);
        }
        self.shortcuts.update(action, &key_codes)
    }

    /// Subscribes to live, watch-coalesced global shortcut snapshots.
    pub fn subscribe_shortcuts(
        &self,
        listener: Arc<dyn ShortcutsListener>,
    ) -> Result<ShortcutsSubscriptionHandle, UiError> {
        if !self.is_running() {
            return Err(UiError::HostStopped);
        }
        Ok(self.shortcuts.subscribe(listener))
    }
}
