//! Adapter bridging [`crosspaste_app::account::AccountDeviceRegistry`] into
//! [`crate::devices::CloudDeviceSource`] for [`crate::devices::DevicesService`].

use std::sync::Arc;

use crosspaste_app::account::{
    AccountDeviceRegistry, CloudAccountDevice as AppCloudAccountDevice,
    CloudDevicesSnapshot as AppCloudDevicesSnapshot, CloudLinkState as AppCloudLinkState,
    CloudSession, CloudSessionSnapshot, CloudSessionState,
};
use tokio::runtime::Handle;
use tokio::sync::watch;

use super::models::{CloudAccountDevice, CloudDeviceSource, CloudDevicesState, CloudLinkState};

/// Live [`CloudDeviceSource`] backed by [`AccountDeviceRegistry`] and [`CloudSession`].
pub struct AccountRegistryCloudDeviceSource {
    registry: Arc<AccountDeviceRegistry>,
    cloud_session: Arc<CloudSession>,
    runtime: Handle,
}

impl AccountRegistryCloudDeviceSource {
    pub fn new(
        registry: Arc<AccountDeviceRegistry>,
        cloud_session: Arc<CloudSession>,
        runtime: Handle,
    ) -> Arc<Self> {
        Arc::new(Self {
            registry,
            cloud_session,
            runtime,
        })
    }
}

impl CloudDeviceSource for AccountRegistryCloudDeviceSource {
    fn current_state(&self) -> CloudDevicesState {
        map_snapshot(
            &self.registry.current_snapshot(),
            &self.cloud_session.current_snapshot(),
        )
    }

    fn subscribe(&self) -> Option<watch::Receiver<CloudDevicesState>> {
        let mut upstream = self.registry.subscribe();
        let mut session_rx = self.cloud_session.subscribe();
        let initial = map_snapshot(
            &upstream.borrow_and_update(),
            &session_rx.borrow_and_update(),
        );
        let (tx, rx) = watch::channel(initial);
        self.runtime.spawn(async move {
            loop {
                tokio::select! {
                    res = upstream.changed() => {
                        if res.is_err() {
                            break;
                        }
                    }
                    res = session_rx.changed() => {
                        if res.is_err() {
                            break;
                        }
                    }
                }
                let next = map_snapshot(
                    &upstream.borrow_and_update(),
                    &session_rx.borrow_and_update(),
                );
                if tx.send(next).is_err() {
                    break;
                }
            }
        });
        Some(rx)
    }

    fn set_allow_receive(&self, app_instance_id: &str, allow_receive: bool) {
        let registry = Arc::clone(&self.registry);
        let peer_id = app_instance_id.to_owned();
        self.runtime.spawn(async move {
            let _ = registry.set_allow_receive(&peer_id, allow_receive).await;
        });
    }

    fn refresh_devices(&self) {
        self.registry.trigger_refresh_now();
    }

    fn find_device(&self, app_instance_id: &str) -> Option<CloudAccountDevice> {
        self.registry
            .find_device(app_instance_id)
            .map(|d| map_device(&d))
    }
}

fn map_link_state(state: AppCloudLinkState) -> CloudLinkState {
    match state {
        AppCloudLinkState::Disconnected => CloudLinkState::Disconnected,
        AppCloudLinkState::Connecting => CloudLinkState::Connecting,
        AppCloudLinkState::Connected => CloudLinkState::Connected,
    }
}

fn map_device(device: &AppCloudAccountDevice) -> CloudAccountDevice {
    let mut model = CloudAccountDevice::from_wire_platform(
        device.app_instance_id.clone(),
        device.device_id.clone(),
        device.device_name.clone(),
        &device.platform,
        String::new(),
        String::new(),
    );
    model.last_seen_at = device.last_seen_at;
    model.is_current = device.is_current;
    model.is_owner = device.is_owner;
    model.allow_receive = device.allow_receive;
    model
}

fn map_snapshot(
    snapshot: &AppCloudDevicesSnapshot,
    session: &CloudSessionSnapshot,
) -> CloudDevicesState {
    let signed_in = matches!(session.state, CloudSessionState::SignedIn { .. });
    CloudDevicesState {
        devices: snapshot.devices.iter().map(map_device).collect(),
        link_state: map_link_state(snapshot.link_state),
        presence: snapshot.presence.clone(),
        signed_in,
        has_cloud_entitlement: signed_in && session.entitlement.has_cloud(),
    }
}
