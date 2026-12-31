use std::sync::Arc;

use crosspaste_app::sync::sync_state;
use crosspaste_core::paste::PasteType;

use crate::devices::{
    AddDeviceOutcome, DevicesListener, DevicesService, DevicesSnapshot, DevicesSubscriptionHandle,
    PairingV3UiResult,
};
use crate::error::UiError;
use crate::model::ConnectedDeviceViewModel;

use super::AppHost;

impl AppHost {
    // MARK: - Devices & Pairing v3

    fn devices_service(&self) -> Result<Arc<DevicesService>, UiError> {
        if !self.is_running() {
            return Err(UiError::HostStopped);
        }
        self.devices
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .ok_or(UiError::HostStopped)
    }

    /// Returns the current revisioned Devices page snapshot.
    pub fn current_devices(&self) -> Result<DevicesSnapshot, UiError> {
        Ok(self.devices_service()?.current_snapshot())
    }

    /// Subscribes to live, watch-coalesced Devices page snapshots.
    pub fn subscribe_devices(
        &self,
        listener: Arc<dyn DevicesListener>,
    ) -> Result<DevicesSubscriptionHandle, UiError> {
        Ok(self.devices_service()?.subscribe(listener))
    }

    pub fn refresh_all_devices(&self) -> Result<(), UiError> {
        self.devices_service()?.refresh_all_devices();
        Ok(())
    }

    pub fn refresh_device(&self, app_instance_id: &str) -> Result<(), UiError> {
        self.devices_service()?.refresh_device(app_instance_id)
    }

    pub fn refresh_nearby_devices(&self) -> Result<(), UiError> {
        self.devices_service()?.refresh_nearby_devices();
        Ok(())
    }

    pub fn pair_nearby_device(&self, app_instance_id: &str) -> Result<(), UiError> {
        tracing::info!(
            peer = app_instance_id,
            "Initiating pairing with nearby device"
        );
        self.devices_service()?.pair_nearby_device(app_instance_id)
    }

    pub fn block_nearby_device(&self, app_instance_id: &str) -> Result<(), UiError> {
        tracing::info!(peer = app_instance_id, "Blocking nearby device");
        self.devices_service()?.block_nearby_device(app_instance_id)
    }

    pub fn unblock_device(&self, app_instance_id: &str) -> Result<bool, UiError> {
        tracing::info!(peer = app_instance_id, "Unblocking device");
        self.devices_service()?.unblock_device(app_instance_id)
    }

    pub fn add_device_manually(&self, ip: &str, port: u16) -> Result<AddDeviceOutcome, UiError> {
        tracing::info!(ip, port, "Adding device manually");
        self.devices_service()?.add_device_manually(ip, port)
    }

    pub fn update_device_note_name(
        &self,
        app_instance_id: &str,
        note_name: &str,
    ) -> Result<(), UiError> {
        self.devices_service()?
            .update_note_name(app_instance_id, note_name);
        Ok(())
    }

    pub fn update_device_allow_send(
        &self,
        app_instance_id: &str,
        allow_send: bool,
    ) -> Result<(), UiError> {
        self.devices_service()?
            .update_allow_send(app_instance_id, allow_send);
        Ok(())
    }

    pub fn update_device_allow_receive(
        &self,
        app_instance_id: &str,
        allow_receive: bool,
    ) -> Result<(), UiError> {
        self.devices_service()?
            .update_allow_receive(app_instance_id, allow_receive);
        Ok(())
    }

    pub fn remove_device(&self, app_instance_id: &str) -> Result<(), UiError> {
        tracing::info!(peer = app_instance_id, "Removing paired device");
        self.devices_service()?.remove_device(app_instance_id);
        Ok(())
    }

    pub fn to_verify_device(&self, app_instance_id: &str) -> Result<(), UiError> {
        self.devices_service()?.to_verify_device(app_instance_id);
        Ok(())
    }

    pub fn ignore_verify_device(&self, app_instance_id: &str) -> Result<(), UiError> {
        self.devices_service()?
            .ignore_verify_device(app_instance_id);
        Ok(())
    }

    pub fn pairing_v3_start(
        &self,
        peer_app_instance_id: &str,
    ) -> Result<PairingV3UiResult, UiError> {
        Ok(self
            .devices_service()?
            .pairing_v3_start(peer_app_instance_id))
    }

    pub fn pairing_v3_submit_pin(
        &self,
        session_id: &str,
        pin: &str,
    ) -> Result<PairingV3UiResult, UiError> {
        Ok(self
            .devices_service()?
            .pairing_v3_submit_pin(session_id, pin))
    }

    pub fn pairing_v3_recover(&self, session_id: &str) -> Result<PairingV3UiResult, UiError> {
        Ok(self.devices_service()?.pairing_v3_recover(session_id))
    }

    pub fn pairing_v3_restart(
        &self,
        session_id: &str,
        peer_app_instance_id: &str,
    ) -> Result<PairingV3UiResult, UiError> {
        Ok(self
            .devices_service()?
            .pairing_v3_restart(session_id, peer_app_instance_id))
    }

    pub fn pairing_v3_cancel(&self, session_id: &str) -> Result<bool, UiError> {
        Ok(self.devices_service()?.pairing_v3_cancel(session_id))
    }

    pub fn pairing_v3_reject(&self, session_id: &str) -> Result<bool, UiError> {
        Ok(self.devices_service()?.pairing_v3_reject(session_id))
    }

    pub fn pairing_v3_dismiss(&self, session_id: &str) -> Result<bool, UiError> {
        Ok(self.devices_service()?.pairing_v3_dismiss(session_id))
    }

    pub fn pairing_v3_open_acceptance_window(&self) -> Result<(), UiError> {
        self.devices_service()?.pairing_v3_open_acceptance_window();
        Ok(())
    }

    pub fn pairing_v3_renew_acceptance_window(&self) -> Result<(), UiError> {
        self.devices_service()?.pairing_v3_renew_acceptance_window();
        Ok(())
    }

    pub fn pairing_v3_close_acceptance_window(&self) -> Result<(), UiError> {
        self.devices_service()?.pairing_v3_close_acceptance_window();
        Ok(())
    }

    pub fn pairing_qr_start(&self) -> Result<(), UiError> {
        self.devices_service()?.pairing_qr_start();
        Ok(())
    }

    pub fn pairing_qr_stop(&self) -> Result<(), UiError> {
        self.devices_service()?.pairing_qr_stop();
        Ok(())
    }

    /// Returns currently `CONNECTED` paired devices for the card context menu's "Sync to" submenu.
    pub fn list_connected_devices(&self) -> Result<Vec<ConnectedDeviceViewModel>, UiError> {
        let sync_manager = {
            let guard = self
                .service_host
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let host = guard.as_ref().ok_or(UiError::HostStopped)?;
            let app = host.app().ok_or(UiError::HostStopped)?;
            app.sync_manager().clone()
        };
        let infos = sync_manager.subscribe_real_time_sync_runtime_infos();
        let connected = infos
            .borrow()
            .iter()
            .filter(|info| info.connect_state == sync_state::CONNECTED)
            .map(|info| ConnectedDeviceViewModel {
                app_instance_id: info.app_instance_id.clone(),
                display_name: info.display_name().to_owned(),
            })
            .collect();
        Ok(connected)
    }

    /// Sends a single local paste directly to a specific paired peer device ("Sync to"),
    /// routing file/image pastes through `send_file_paste` and non-file pastes through
    /// `send_paste`. Releases `service_host` before awaiting network transfer and cancels
    /// promptly if `AppHost` shuts down or migrates storage.
    pub fn sync_paste_to_device(
        &self,
        paste_id: i64,
        target_app_instance_id: String,
    ) -> Result<(), UiError> {
        let target = target_app_instance_id.trim();
        if target.is_empty() {
            return Err(UiError::InvalidInput(
                "target device id cannot be empty".into(),
            ));
        }
        let (sender, runtime, paste_type, mut host_cancel_rx) = {
            let _storage_guard = self
                .storage_lifecycle_lock
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let guard = self
                .service_host
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let host = guard.as_ref().ok_or(UiError::HostStopped)?;
            let app = host.app().ok_or(UiError::HostStopped)?;
            let runtime = host.runtime_handle().ok_or(UiError::HostStopped)?;
            let host_cancel_rx = self.host_cancel_tx.subscribe();
            if *host_cancel_rx.borrow() {
                return Err(UiError::HostStopped);
            }
            let paste = app
                .paste_service()
                .get_loaded_paste(paste_id)?
                .ok_or(UiError::PasteNotFound { paste_id })?;
            if paste.remote {
                return Err(UiError::InvalidInput(
                    "only local pastes can be sent to another device".into(),
                ));
            }
            (
                app.paste_sender(),
                runtime,
                paste.paste_type(),
                host_cancel_rx,
            )
        };
        if *host_cancel_rx.borrow() {
            return Err(UiError::HostStopped);
        }
        let target = target.to_owned();
        runtime.block_on(async move {
            tokio::select! {
                biased;
                _ = crate::subscription::wait_cancelled(&mut host_cancel_rx) => {
                    Err(UiError::HostStopped)
                }
                res = async {
                    if paste_type == PasteType::FILE || paste_type == PasteType::IMAGE {
                        sender
                            .send_file_paste(paste_id, &target)
                            .await
                            .map(|_| ())
                            .map_err(|err| UiError::SyncFailed(format!("{err:?}")))
                    } else {
                        sender
                            .send_paste(paste_id, &target)
                            .await
                            .map_err(|err| UiError::SyncFailed(format!("{err:?}")))
                    }
                } => res,
            }
        })
    }
}
