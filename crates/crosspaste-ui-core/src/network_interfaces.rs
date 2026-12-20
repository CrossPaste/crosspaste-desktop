//! Live observable network interface list for native Network Settings UI.
//!
//! Port of Kotlin `DesktopNetworkInterfaceService.allNetworkInterfaces`:
//! - Enumerates sorted active IPv4 interfaces off the UI thread immediately on subscribe.
//! - Re-enumerates on OS network-change notifications (debounced by 500 ms to collapse flap
//!   bursts) and delivers a new snapshot only when the sorted interface list actually changes.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crosspaste_app::net::network_interface::{NetworkInterfaceInfo, NetworkInterfaceService};
use tokio::runtime::Handle;
use tokio::sync::watch;

/// Matches Kotlin `DesktopNetworkInterfaceService.NETWORK_CHANGE_DEBOUNCE`.
const NETWORK_CHANGE_DEBOUNCE: Duration = Duration::from_millis(500);

/// Display model for a single active IPv4 network interface (Kotlin `NetworkInterfaceInfo`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkInterfaceViewModel {
    pub name: String,
    pub host_address: String,
    pub network_prefix_length: i16,
    pub is_likely_virtual: bool,
}

impl From<NetworkInterfaceInfo> for NetworkInterfaceViewModel {
    fn from(info: NetworkInterfaceInfo) -> Self {
        Self {
            name: info.name,
            host_address: info.host_address,
            network_prefix_length: info.network_prefix_length,
            is_likely_virtual: info.is_likely_virtual,
        }
    }
}

/// Revisioned snapshot of currently available sorted IPv4 network interfaces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkInterfacesSnapshot {
    pub revision: u64,
    pub interfaces: Vec<NetworkInterfaceViewModel>,
}

/// Callback receiving distinct, debounced [`NetworkInterfacesSnapshot`] updates.
pub trait NetworkInterfacesListener: Send + Sync + 'static {
    fn on_snapshot(&self, snapshot: NetworkInterfacesSnapshot);
}

/// Active network-interfaces subscription. Dropping or calling [`Self::cancel`] stops delivery.
pub struct NetworkInterfacesSubscriptionHandle {
    cancelled: Arc<AtomicBool>,
    cancel_tx: Option<watch::Sender<bool>>,
}

impl NetworkInterfacesSubscriptionHandle {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        if let Some(tx) = &self.cancel_tx {
            let _ = tx.send(true);
        }
    }
}

impl Drop for NetworkInterfacesSubscriptionHandle {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Presentation-layer facade over [`NetworkInterfaceService`].
pub struct NetworkInterfacesService {
    interfaces: Arc<NetworkInterfaceService>,
    runtime: Handle,
    debounce: Duration,
}

impl NetworkInterfacesService {
    pub fn new(interfaces: Arc<NetworkInterfaceService>, runtime: Handle) -> Self {
        Self {
            interfaces,
            runtime,
            debounce: NETWORK_CHANGE_DEBOUNCE,
        }
    }

    #[cfg(test)]
    fn with_debounce(mut self, debounce: Duration) -> Self {
        self.debounce = debounce;
        self
    }

    /// Synchronously enumerates the current sorted active IPv4 interfaces.
    pub fn current_snapshot(&self) -> NetworkInterfacesSnapshot {
        NetworkInterfacesSnapshot {
            revision: 1,
            interfaces: self.read_view_models(),
        }
    }

    /// Subscribes `listener` to immediate + debounced live network-interface snapshots off the UI
    /// thread, emitting only when the sorted interface list changes.
    pub fn subscribe(
        &self,
        listener: Arc<dyn NetworkInterfacesListener>,
    ) -> NetworkInterfacesSubscriptionHandle {
        let interfaces = self.interfaces.clone();
        let debounce = self.debounce;
        let (cancel_tx, mut cancel_rx) = watch::channel(false);
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancelled_for_task = cancelled.clone();

        self.runtime.spawn(async move {
            // Subscribe before reading the initial snapshot so an OS event arriving during
            // initial enumeration is never dropped.
            let mut change_rx = interfaces.subscribe_network_changes();
            change_rx.borrow_and_update();

            if cancelled_for_task.load(Ordering::SeqCst) {
                return;
            }

            let initial = read_view_models(&interfaces);
            let mut revision = 1u64;
            let mut last_delivered = initial.clone();
            listener.on_snapshot(NetworkInterfacesSnapshot {
                revision,
                interfaces: initial,
            });

            let mut debounce_deadline: Option<tokio::time::Instant> = None;
            loop {
                tokio::select! {
                    _ = cancel_rx.changed() => {
                        break;
                    }
                    changed = change_rx.changed() => {
                        if changed.is_err() || cancelled_for_task.load(Ordering::SeqCst) {
                            break;
                        }
                        change_rx.borrow_and_update();
                        debounce_deadline = Some(tokio::time::Instant::now() + debounce);
                    }
                    _ = async {
                        if let Some(deadline) = debounce_deadline {
                            tokio::time::sleep_until(deadline).await;
                        } else {
                            std::future::pending::<()>().await;
                        }
                    } => {
                        debounce_deadline = None;
                        if cancelled_for_task.load(Ordering::SeqCst) {
                            break;
                        }
                        let next = read_view_models(&interfaces);
                        if next != last_delivered {
                            revision = revision.wrapping_add(1);
                            last_delivered = next.clone();
                            listener.on_snapshot(NetworkInterfacesSnapshot {
                                revision,
                                interfaces: next,
                            });
                        }
                    }
                }
            }
        });

        NetworkInterfacesSubscriptionHandle {
            cancelled,
            cancel_tx: Some(cancel_tx),
        }
    }

    fn read_view_models(&self) -> Vec<NetworkInterfaceViewModel> {
        read_view_models(&self.interfaces)
    }
}

fn read_view_models(service: &NetworkInterfaceService) -> Vec<NetworkInterfaceViewModel> {
    service
        .get_sorted_network_interface_info()
        .into_iter()
        .map(NetworkInterfaceViewModel::from)
        .collect()
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use crosspaste_app::net::network_interface::{
        DiscoverySelection, NetworkInterfaceInfo, is_likely_virtual_by_name,
    };

    use super::*;

    struct CollectingListener(Mutex<Vec<NetworkInterfacesSnapshot>>);

    impl NetworkInterfacesListener for CollectingListener {
        fn on_snapshot(&self, snapshot: NetworkInterfacesSnapshot) {
            self.0.lock().unwrap().push(snapshot);
        }
    }

    #[test]
    fn delivers_initial_snapshot_and_deduplicates_unchanged_flaps() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let svc = Arc::new(NetworkInterfaceService::new(DiscoverySelection {
            enable_discovery: true,
            use_network_interfaces: "[]".into(),
        }));
        let ui_svc = NetworkInterfacesService::new(svc.clone(), rt.handle().clone())
            .with_debounce(Duration::from_millis(20));

        let listener = Arc::new(CollectingListener(Mutex::new(Vec::new())));
        let _handle = ui_svc.subscribe(listener.clone());

        std::thread::sleep(Duration::from_millis(40));
        let count_after_init = listener.0.lock().unwrap().len();
        assert_eq!(count_after_init, 1);

        // Rapid unchanged notifications should not emit duplicate snapshots.
        for _ in 0..4 {
            svc.notify_network_change();
        }
        std::thread::sleep(Duration::from_millis(60));
        assert_eq!(listener.0.lock().unwrap().len(), 1);
    }

    #[test]
    fn maps_network_interface_info_fields() {
        let info = NetworkInterfaceInfo {
            name: "utun3".into(),
            network_prefix_length: 24,
            host_address: "10.8.0.2".into(),
            is_likely_virtual: is_likely_virtual_by_name("utun3"),
            kind: Default::default(),
        };
        let vm = NetworkInterfaceViewModel::from(info);
        assert_eq!(vm.name, "utun3");
        assert_eq!(vm.host_address, "10.8.0.2");
        assert_eq!(vm.network_prefix_length, 24);
        assert!(vm.is_likely_virtual);
    }
}
