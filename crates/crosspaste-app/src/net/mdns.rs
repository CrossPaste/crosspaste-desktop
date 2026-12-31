//! Kotlin desktop Bonjour advertisements and nearby-device presence over DNS-SD.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crosspaste_core::dto::sync::{HostInfo, SyncInfo};
use crosspaste_core::net::txt_record;
use indexmap::IndexMap;
use mdns_sd::{
    DaemonEvent, IfKind, Receiver, ServiceDaemon, ServiceEvent, ServiceInfo, TxtProperties,
};
use tokio::sync::{Notify, mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use super::network_interface::{NetworkInterfaceInfo, NetworkInterfaceService};
use super::sync_info_factory::SyncInfoFactory;
use crate::config::{AppConfig, ConfigManager};
use crate::device::{is_same_app_instance_id, is_self_sync_info};

/// Downstream consumer notified whenever mDNS resolves or verifies peer endpoints.
pub trait DiscoveryTarget: Send + Sync {
    fn on_discovery_refresh(&self, info: SyncInfo, source_addresses: &[IpAddr]);
}

const SERVICE_TYPE: &str = "_crosspasteService._tcp.local.";
const SERVICE_LABEL_LEN: u8 = "crosspasteService".len() as u8;
const INTERFACE_SCAN_INTERVAL: Duration = Duration::from_secs(5);
const DEVICE_RESOLVE_INTERVAL: Duration = Duration::from_secs(2);
const ACTIVE_SCAN_TIMEOUT: Duration = Duration::from_secs(3);
const TARGET_REFRESH_QUEUE_CAPACITY: usize = 64;
/// Matches Kotlin `DesktopNetworkInterfaceService.NETWORK_CHANGE_DEBOUNCE`.
const NETWORK_CHANGE_DEBOUNCE: Duration = Duration::from_millis(500);
const MANUAL_SEARCH_DURATION: Duration = Duration::from_secs(3);
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);

type NearbySnapshot = BTreeMap<String, SyncInfo>;

pub struct MdnsDiscovery {
    local_id: String,
    interfaces: Arc<NetworkInterfaceService>,
    sync_info: Arc<SyncInfoFactory>,
    config_manager: Option<Arc<ConfigManager>>,
    network_change_debounce: Duration,
    nearby: watch::Sender<NearbySnapshot>,
    searching: watch::Sender<bool>,
    active: watch::Sender<bool>,
    generation: watch::Sender<u64>,
    refresh_notify: Arc<Notify>,
    rebuild_notify: Arc<Notify>,
    target_refresh_tx: Mutex<Option<mpsc::Sender<String>>>,
    task: Mutex<Option<(oneshot::Sender<()>, JoinHandle<()>)>>,
}

impl MdnsDiscovery {
    pub fn new(
        local_id: String,
        interfaces: Arc<NetworkInterfaceService>,
        sync_info: Arc<SyncInfoFactory>,
    ) -> Self {
        Self {
            local_id,
            interfaces,
            sync_info,
            config_manager: None,
            network_change_debounce: NETWORK_CHANGE_DEBOUNCE,
            nearby: watch::Sender::default(),
            searching: watch::Sender::new(false),
            active: watch::Sender::new(false),
            generation: watch::Sender::new(0),
            refresh_notify: Arc::new(Notify::new()),
            rebuild_notify: Arc::new(Notify::new()),
            target_refresh_tx: Mutex::new(None),
            task: Mutex::new(None),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_network_change_debounce(mut self, debounce: Duration) -> Self {
        self.network_change_debounce = debounce;
        self
    }

    #[cfg(test)]
    pub(crate) fn subscribe_generation(&self) -> watch::Receiver<u64> {
        self.generation.subscribe()
    }

    /// Attaches a live [`ConfigManager`] so toggling `enableDiscovery` or changing
    /// `useNetworkInterfaces` starts, stops, or rebinds mDNS discovery immediately.
    pub fn with_config_manager(mut self, config_manager: Arc<ConfigManager>) -> Self {
        self.config_manager = Some(config_manager);
        self
    }

    /// Current presence keyed by the advertised app instance ID. Entries are unauthenticated.
    pub fn nearby_devices(&self) -> watch::Receiver<NearbySnapshot> {
        self.nearby.subscribe()
    }

    pub fn current_nearby_devices(&self) -> NearbySnapshot {
        self.nearby.borrow().clone()
    }

    pub fn subscribe_searching(&self) -> watch::Receiver<bool> {
        self.searching.subscribe()
    }

    pub fn is_searching(&self) -> bool {
        *self.searching.borrow()
    }

    /// Whether an underlying mDNS daemon is currently running and advertising/browsing.
    pub fn is_active(&self) -> bool {
        *self.active.borrow()
    }

    pub fn subscribe_active(&self) -> watch::Receiver<bool> {
        self.active.subscribe()
    }

    /// Triggers a manual mDNS re-browse without clearing already-discovered devices
    /// (matching Kotlin `PasteBonjourService.refreshAll()`).
    pub fn refresh_all(&self) {
        self.refresh_notify.notify_one();
    }

    /// Requests an active per-device mDNS lookup/verification for `app_instance_id`
    /// (matching Kotlin `DesktopPasteBonjourService.refreshTarget`). Throttled inside the
    /// discovery loop so bursts do not flood the LAN.
    pub fn refresh_target(&self, app_instance_id: &str, _host_info_list: &[HostInfo]) {
        if app_instance_id.is_empty() || is_same_app_instance_id(&self.local_id, app_instance_id) {
            return;
        }
        if let Some(tx) = self
            .target_refresh_tx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            let _ = tx.try_send(app_instance_id.to_owned());
        }
    }

    /// Forces a full mDNS daemon teardown and rebuild even if the selected interface list looks
    /// identical (for example after macOS wakes from sleep with stale multicast sockets).
    pub fn force_rebuild(&self) {
        self.rebuild_notify.notify_one();
    }

    /// Called after the paste server publishes its bound port.
    pub fn start<T: DiscoveryTarget + 'static>(&self, target: Arc<T>) {
        self.start_dyn(target);
    }

    fn start_dyn(&self, sync_manager: Arc<dyn DiscoveryTarget>) {
        let mut guard = self.task.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_some() {
            return;
        }
        let (stop, stopped) = oneshot::channel();
        let (target_refresh_tx, target_refresh_rx) = mpsc::channel(TARGET_REFRESH_QUEUE_CAPACITY);
        *self
            .target_refresh_tx
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(target_refresh_tx);
        let task = tokio::spawn(run(
            self.local_id.clone(),
            self.interfaces.clone(),
            self.sync_info.clone(),
            self.config_manager.clone(),
            self.network_change_debounce,
            self.nearby.clone(),
            self.searching.clone(),
            self.active.clone(),
            self.generation.clone(),
            self.refresh_notify.clone(),
            self.rebuild_notify.clone(),
            target_refresh_rx,
            sync_manager,
            stopped,
        ));
        *guard = Some((stop, task));
    }

    pub async fn stop(&self) {
        self.target_refresh_tx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        let taken = self.task.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some((stop, task)) = taken {
            let _ = stop.send(());
            if let Err(error) = task.await {
                tracing::warn!(%error, "Bonjour discovery task failed");
                self.nearby.send_replace(BTreeMap::new());
            }
            self.searching.send_replace(false);
            self.active.send_replace(false);
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run(
    local_id: String,
    interfaces: Arc<NetworkInterfaceService>,
    sync_info: Arc<SyncInfoFactory>,
    config_manager: Option<Arc<ConfigManager>>,
    network_change_debounce: Duration,
    nearby: watch::Sender<NearbySnapshot>,
    searching: watch::Sender<bool>,
    active_tx: watch::Sender<bool>,
    generation_tx: watch::Sender<u64>,
    refresh_notify: Arc<Notify>,
    rebuild_notify: Arc<Notify>,
    mut target_refresh_rx: mpsc::Receiver<String>,
    sync_manager: Arc<dyn DiscoveryTarget>,
    mut stopped: oneshot::Receiver<()>,
) {
    let mut scans = tokio::time::interval(INTERFACE_SCAN_INTERVAL);
    scans.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut config_rx = config_manager.as_ref().map(|cm| {
        let mut rx = cm.subscribe();
        rx.borrow_and_update();
        rx
    });
    let mut network_rx = interfaces.subscribe_network_changes();
    network_rx.borrow_and_update();
    let mut network_rx_open = true;
    let mut network_debounce_deadline: Option<tokio::time::Instant> = None;
    let mut presence = Presence::new(local_id, sync_info.device_id(), nearby);
    let mut active: Option<ActiveDiscovery> = None;
    let mut search_deadline: Option<tokio::time::Instant> = None;
    let mut device_resolve_throttle: HashMap<String, tokio::time::Instant> = HashMap::new();
    let mut last_target_scan: Option<tokio::time::Instant> = None;
    loop {
        tokio::select! {
            _ = &mut stopped => break,
            changed = wait_config_change(config_rx.as_mut()) => {
                if changed {
                    network_debounce_deadline = None;
                    if reconcile_discovery(
                        &interfaces,
                        &sync_info,
                        &mut presence,
                        &mut active,
                        &active_tx,
                        &generation_tx,
                        &searching,
                        &mut search_deadline,
                        false,
                    ).await {
                        device_resolve_throttle.clear();
                        last_target_scan = None;
                    }
                } else {
                    config_rx = None;
                }
            }
            changed = wait_network_change(&mut network_rx, network_rx_open) => {
                if changed {
                    network_debounce_deadline =
                        Some(tokio::time::Instant::now() + network_change_debounce);
                } else {
                    network_rx_open = false;
                }
            }
            _ = async {
                if let Some(deadline) = network_debounce_deadline {
                    tokio::time::sleep_until(deadline).await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {
                network_debounce_deadline = None;
                if reconcile_discovery(
                    &interfaces,
                    &sync_info,
                    &mut presence,
                    &mut active,
                    &active_tx,
                    &generation_tx,
                    &searching,
                    &mut search_deadline,
                    false,
                ).await {
                    device_resolve_throttle.clear();
                    last_target_scan = None;
                }
            }
            _ = rebuild_notify.notified() => {
                network_debounce_deadline = None;
                if reconcile_discovery(
                    &interfaces,
                    &sync_info,
                    &mut presence,
                    &mut active,
                    &active_tx,
                    &generation_tx,
                    &searching,
                    &mut search_deadline,
                    true,
                ).await {
                    device_resolve_throttle.clear();
                    last_target_scan = None;
                }
            }
            _ = refresh_notify.notified() => {
                if reconcile_discovery(
                    &interfaces,
                    &sync_info,
                    &mut presence,
                    &mut active,
                    &active_tx,
                    &generation_tx,
                    &searching,
                    &mut search_deadline,
                    false,
                ).await {
                    device_resolve_throttle.clear();
                    last_target_scan = None;
                }
                // Re-browse on the active daemon without clearing `presence`, so devices
                // already on screen stay visible during a manual refresh.
                if let Some(current) = active.as_mut() {
                    searching.send_replace(true);
                    search_deadline = Some(tokio::time::Instant::now() + MANUAL_SEARCH_DURATION);
                    if let Ok(events) = current.daemon.0.browse(SERVICE_TYPE) {
                        current.events = events;
                    }
                }
            }
            Some(target_peer) = target_refresh_rx.recv() => {
                if let Some(current) = active.as_mut() {
                    let now = tokio::time::Instant::now();
                    let cached_names = presence.cached_service_names(&target_peer);
                    if !cached_names.is_empty() {
                        let allowed = device_resolve_throttle
                            .get(&target_peer)
                            .is_none_or(|last| now.saturating_duration_since(*last) >= DEVICE_RESOLVE_INTERVAL);
                        if allowed {
                            device_resolve_throttle.insert(target_peer.clone(), now);
                            tracing::debug!(
                                peer = %target_peer,
                                records = cached_names.len(),
                                "Verifying cached mDNS records for target peer"
                            );
                            for fullname in cached_names {
                                let _ = current.daemon.0.verify(fullname, ACTIVE_SCAN_TIMEOUT);
                            }
                            if let Some((merged, addrs)) = presence.refresh_payload(&target_peer) {
                                sync_manager.on_discovery_refresh(merged, &addrs);
                            }
                        }
                    } else if last_target_scan.is_none_or(|last| {
                        now.saturating_duration_since(last) >= INTERFACE_SCAN_INTERVAL
                    }) {
                        last_target_scan = Some(now);
                        tracing::debug!(
                            peer = %target_peer,
                            "Performing active mDNS browse for uncached target peer"
                        );
                        if let Ok(events) = current.daemon.0.browse(SERVICE_TYPE) {
                            current.events = events;
                        }
                    }
                }
            }
            _ = async {
                if let Some(deadline) = search_deadline {
                    tokio::time::sleep_until(deadline).await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {
                search_deadline = None;
                searching.send_replace(false);
            }
            _ = scans.tick() => {
                if reconcile_discovery(
                    &interfaces,
                    &sync_info,
                    &mut presence,
                    &mut active,
                    &active_tx,
                    &generation_tx,
                    &searching,
                    &mut search_deadline,
                    false,
                ).await {
                    device_resolve_throttle.clear();
                    last_target_scan = None;
                }
            }
            event = next_event(active.as_ref()) => {
                match event {
                    Some(ServiceEvent::ServiceResolved(service)) => {
                        presence.advertised(sync_manager.as_ref(), &service.fullname, service.port,
                            &service.txt_properties, service.addresses.iter().map(|ip| ip.to_ip_addr()));
                    }
                    Some(event) => presence.handle(event),
                    None => {
                        presence.clear();
                        device_resolve_throttle.clear();
                        last_target_scan = None;
                        active_tx.send_replace(false);
                        if let Some(old) = active.take() {
                            old.stop().await;
                        }
                        tracing::warn!("Bonjour browse stopped unexpectedly");
                    }
                }
            }
        }
    }
    searching.send_replace(false);
    active_tx.send_replace(false);
    presence.clear();
    if let Some(active) = active {
        active.stop().await;
    }
}

async fn wait_config_change(rx: Option<&mut watch::Receiver<(u64, AppConfig)>>) -> bool {
    match rx {
        Some(rx) => rx.changed().await.is_ok(),
        None => std::future::pending().await,
    }
}

async fn wait_network_change(rx: &mut watch::Receiver<u64>, open: bool) -> bool {
    if !open {
        return std::future::pending().await;
    }
    if rx.changed().await.is_ok() {
        rx.borrow_and_update();
        true
    } else {
        false
    }
}

#[allow(clippy::too_many_arguments)]
async fn reconcile_discovery(
    interfaces: &Arc<NetworkInterfaceService>,
    sync_info: &SyncInfoFactory,
    presence: &mut Presence,
    active: &mut Option<ActiveDiscovery>,
    active_tx: &watch::Sender<bool>,
    generation_tx: &watch::Sender<u64>,
    searching: &watch::Sender<bool>,
    search_deadline: &mut Option<tokio::time::Instant>,
    force_rebuild: bool,
) -> bool {
    let interfaces_for_resolve = interfaces.clone();
    let mut selected = match tokio::task::spawn_blocking(move || {
        interfaces_for_resolve.resolve_network_interfaces()
    })
    .await
    {
        Ok(selected) => selected,
        Err(error) => {
            tracing::warn!(%error, "Network interface resolution task failed");
            return false;
        }
    };
    selected.sort_unstable_by(|a, b| (&a.name, &a.host_address).cmp(&(&b.name, &b.host_address)));
    if !force_rebuild
        && active
            .as_ref()
            .is_some_and(|current| current.interfaces == selected)
    {
        return false;
    }
    if let Some(old) = active.take() {
        active_tx.send_replace(false);
        if selected.is_empty() {
            *search_deadline = None;
            searching.send_replace(false);
        }
        presence.clear();
        old.stop().await;
    }
    if !selected.is_empty() {
        let local = sync_info
            .create_sync_info(
                selected
                    .iter()
                    .map(NetworkInterfaceInfo::to_host_info)
                    .collect(),
            )
            .await;
        match ActiveDiscovery::start(selected, &local) {
            Ok(started) => {
                let local_port = u16::try_from(local.endpoint_info.port).unwrap_or(0);
                let local_addresses = started
                    .interfaces
                    .iter()
                    .filter_map(|iface| iface.host_address.parse::<IpAddr>().ok())
                    .collect();
                presence.set_local_endpoint(local_port, local_addresses);
                *active = Some(started);
                active_tx.send_replace(true);
                generation_tx.send_modify(|g| *g = g.wrapping_add(1));
            }
            Err(error) => tracing::warn!(%error, "Could not start Bonjour discovery"),
        }
    }
    true
}

/// The daemon's DNS cache is specific to the selected interfaces. Recreate it on a change
/// so a stale event from a removed interface cannot repopulate the new presence map.
struct ActiveDiscovery {
    daemon: Daemon,
    interfaces: Vec<NetworkInterfaceInfo>,
    events: Receiver<ServiceEvent>,
    status: Receiver<DaemonEvent>,
}

impl ActiveDiscovery {
    fn start(interfaces: Vec<NetworkInterfaceInfo>, local: &SyncInfo) -> mdns_sd::Result<Self> {
        let port = u16::try_from(local.endpoint_info.port)
            .ok()
            .filter(|port| *port != 0)
            .ok_or_else(|| mdns_sd::Error::Msg("Missing bound paste server port".into()))?;
        let properties: Vec<_> = txt_record::encode(local, txt_record::DEFAULT_CHUNK_SIZE)
            .map_err(|error| mdns_sd::Error::Msg(error.to_string()))?
            .into_iter()
            .collect();
        let addresses: Vec<IpAddr> = interfaces
            .iter()
            .map(|interface| interface.host_address.parse::<Ipv4Addr>().map(IpAddr::V4))
            .collect::<Result<_, _>>()
            .map_err(|error| mdns_sd::Error::Msg(error.to_string()))?;
        let daemon = Daemon(ServiceDaemon::new()?);
        let status = daemon.0.monitor()?;
        // The original CrossPaste service label is 17 characters (the library defaults to 15).
        daemon.0.set_service_name_len_max(SERVICE_LABEL_LEN)?;
        daemon.0.disable_interface(IfKind::All)?;
        daemon.0.enable_interface(
            addresses
                .iter()
                .copied()
                .map(IfKind::Addr)
                .collect::<Vec<_>>(),
        )?;
        let events = daemon.0.browse(SERVICE_TYPE)?;
        for address in addresses {
            let suffix = address.to_string().replace('.', "_");
            let name = format!("crosspaste@{}@{suffix}", local.app_info.app_instance_id);
            // A DNS label holds at most 63 bytes. All standard app IDs (up to UUID length) fit.
            if name.len() > 63 || local.app_info.app_instance_id.contains('@') {
                tracing::warn!("App instance ID cannot be used in a Bonjour instance name");
                continue;
            }
            let host = format!(
                "crosspaste-{}.local.",
                address.to_string().replace('.', "-")
            );
            let mut service = ServiceInfo::new(
                SERVICE_TYPE,
                &name,
                &host,
                address,
                port,
                properties.as_slice(),
            )?;
            service.set_interfaces(vec![IfKind::Addr(address)]);
            daemon.0.register(service)?;
        }
        Ok(Self {
            daemon,
            interfaces,
            events,
            status,
        })
    }

    async fn stop(self) {
        // Shutdown sends goodbye packets for every registration before replying.
        match self.daemon.0.shutdown() {
            Ok(done) => {
                if tokio::time::timeout(SHUTDOWN_TIMEOUT, done.recv_async())
                    .await
                    .is_err()
                {
                    tracing::warn!("Bonjour shutdown timed out");
                }
            }
            Err(mdns_sd::Error::DaemonShutdown) => {}
            Err(error) => tracing::warn!(%error, "Could not shut down Bonjour discovery"),
        }
    }
}

// The daemon owns its command sender. Dropping the last external handle alone will not stop it.
struct Daemon(ServiceDaemon);

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.shutdown();
    }
}

async fn next_event(active: Option<&ActiveDiscovery>) -> Option<ServiceEvent> {
    let Some(active) = active else {
        return std::future::pending().await;
    };
    loop {
        tokio::select! {
            event = active.events.recv_async() => return event.ok(),
            status = active.status.recv_async() => match status {
                Ok(DaemonEvent::Error(error)) => tracing::warn!(%error, "Bonjour daemon reported an error"),
                Ok(_) => {},
                Err(_) => return None,
            },
        }
    }
}

struct ServiceRecord {
    fullname: String,
    sync_info: SyncInfo,
    addresses: Vec<IpAddr>,
}

struct Presence {
    local_id: String,
    local_device_id: String,
    local_port: u16,
    local_addresses: HashSet<IpAddr>,
    // In resolution order, so the newest active service supplies metadata while older active
    // records for the same peer still contribute their distinct IPv4 host addresses.
    by_service: IndexMap<String, ServiceRecord>,
    nearby: watch::Sender<NearbySnapshot>,
}

impl Presence {
    fn advertised(
        &mut self,
        manager: &dyn DiscoveryTarget,
        name: &str,
        port: u16,
        properties: &TxtProperties,
        addresses: impl Iterator<Item = IpAddr>,
    ) {
        let addresses: Vec<IpAddr> = addresses.collect();
        if let Some(info) = decode_service(port, properties)
            && self.resolved_with_addresses(name, &info, addresses)
            && let Some((merged, source_addresses)) =
                self.refresh_payload(&info.app_info.app_instance_id)
        {
            manager.on_discovery_refresh(merged, &source_addresses);
        }
    }

    fn new(
        local_id: String,
        local_device_id: String,
        nearby: watch::Sender<NearbySnapshot>,
    ) -> Self {
        Self {
            local_id,
            local_device_id,
            local_port: 0,
            local_addresses: HashSet::new(),
            by_service: IndexMap::new(),
            nearby,
        }
    }

    fn set_local_endpoint(&mut self, local_port: u16, local_addresses: HashSet<IpAddr>) {
        self.local_port = local_port;
        self.local_addresses = local_addresses;
    }

    /// Filters out any candidate IP that collides with this instance's own `(ip, port)` listener
    /// (for example, an overlapping container/VM bridge IP like `docker0` `172.17.0.1` on the
    /// default port). Returns `None` only when the record has no remaining non-local candidate.
    fn strip_local_endpoints(
        &self,
        info: &SyncInfo,
        addresses: Vec<IpAddr>,
    ) -> Option<(SyncInfo, Vec<IpAddr>)> {
        if self.local_port == 0 || info.endpoint_info.port != i32::from(self.local_port) {
            return Some((info.clone(), addresses));
        }
        let is_local_ip = |ip: IpAddr| {
            let canonical = ip.to_canonical();
            canonical.is_loopback() || self.local_addresses.contains(&canonical)
        };
        let had_resolved_addresses = !addresses.is_empty();
        let filtered_addresses: Vec<IpAddr> = addresses
            .into_iter()
            .filter(|ip| !is_local_ip(*ip))
            .collect();
        if had_resolved_addresses && filtered_addresses.is_empty() {
            return None;
        }
        let had_advertised_hosts = !info.endpoint_info.host_info_list.is_empty();
        let filtered_hosts: Vec<_> = info
            .endpoint_info
            .host_info_list
            .iter()
            .filter(|host| {
                host.host_address
                    .parse::<IpAddr>()
                    .map_or(true, |ip| !is_local_ip(ip))
            })
            .cloned()
            .collect();
        if !had_resolved_addresses && had_advertised_hosts && filtered_hosts.is_empty() {
            return None;
        }
        let mut filtered_info = info.clone();
        filtered_info.endpoint_info.host_info_list = filtered_hosts;
        Some((filtered_info, filtered_addresses))
    }

    fn handle(&mut self, event: ServiceEvent) {
        if let ServiceEvent::ServiceRemoved(_, name) = event
            && let Some(record) = self.by_service.shift_remove(&name.to_ascii_lowercase())
        {
            self.publish(&record.sync_info.app_info.app_instance_id);
        }
    }

    #[cfg(test)]
    fn resolved(&mut self, name: &str, info: &SyncInfo) -> bool {
        self.resolved_with_addresses(name, info, Vec::new())
    }

    fn resolved_with_addresses(
        &mut self,
        name: &str,
        info: &SyncInfo,
        addresses: Vec<IpAddr>,
    ) -> bool {
        if is_self_sync_info(&self.local_id, &self.local_device_id, info) {
            tracing::debug!(
                peer = ?info.app_info.app_instance_id,
                device_id = ?info.endpoint_info.device_id,
                port = info.endpoint_info.port,
                "Ignoring self CrossPaste mDNS advertisement",
            );
            return false;
        }
        let Some((filtered_info, filtered_addresses)) = self.strip_local_endpoints(info, addresses)
        else {
            tracing::debug!(
                peer = ?info.app_info.app_instance_id,
                device_id = ?info.endpoint_info.device_id,
                port = info.endpoint_info.port,
                "Ignoring CrossPaste mDNS advertisement pointing only to local endpoint",
            );
            return false;
        };
        let peer = &filtered_info.app_info.app_instance_id;
        let key = name.to_ascii_lowercase();
        let previous = self.by_service.shift_remove(&key);
        let peer = peer.clone();
        self.by_service.insert(
            key,
            ServiceRecord {
                fullname: name.to_owned(),
                sync_info: filtered_info,
                addresses: filtered_addresses,
            },
        );
        if let Some(previous) =
            previous.filter(|old| old.sync_info.app_info.app_instance_id != peer)
        {
            self.publish(&previous.sync_info.app_info.app_instance_id);
        }
        self.publish(&peer);
        true
    }

    fn cached_service_names(&self, peer: &str) -> Vec<String> {
        self.by_service
            .values()
            .rev()
            .filter(|record| record.sync_info.app_info.app_instance_id == peer)
            .map(|record| record.fullname.clone())
            .collect()
    }

    /// Merges IPv4 addresses across all active DNS-SD service records for `peer`, using the
    /// freshest record for metadata and deduplicating host entries in recency order.
    fn merged_sync_info(&self, peer: &str) -> Option<SyncInfo> {
        let mut records = self
            .by_service
            .values()
            .rev()
            .filter(|record| record.sync_info.app_info.app_instance_id == peer);
        let latest = records.next()?;
        let mut merged = latest.sync_info.clone();
        let mut seen = HashSet::new();
        let mut hosts = Vec::new();
        for host in &latest.sync_info.endpoint_info.host_info_list {
            if seen.insert(host.host_address.clone()) {
                hosts.push(host.clone());
            }
        }
        for record in records {
            for host in &record.sync_info.endpoint_info.host_info_list {
                if seen.insert(host.host_address.clone()) {
                    hosts.push(host.clone());
                }
            }
        }
        merged.endpoint_info.host_info_list = hosts;
        Some(merged)
    }

    fn refresh_payload(&self, peer: &str) -> Option<(SyncInfo, Vec<IpAddr>)> {
        let merged = self.merged_sync_info(peer)?;
        let port = merged.endpoint_info.port;
        let mut seen = HashSet::new();
        let mut addrs = Vec::new();
        for record in self.by_service.values().rev() {
            if record.sync_info.app_info.app_instance_id == peer
                && record.sync_info.endpoint_info.port == port
            {
                for addr in &record.addresses {
                    if seen.insert(*addr) {
                        addrs.push(*addr);
                    }
                }
            }
        }
        Some((merged, addrs))
    }

    fn publish(&self, peer: &str) {
        let merged = self.merged_sync_info(peer);
        self.nearby.send_if_modified(|nearby| match &merged {
            Some(info) if nearby.get(peer) != Some(info) => {
                if !nearby.contains_key(peer) {
                    tracing::info!(
                        peer = ?peer,
                        device = ?info.endpoint_info.device_name,
                        hosts = ?info.endpoint_info.host_info_list.iter().map(|host| host.host_address.as_str()).collect::<Vec<_>>(),
                        port = info.endpoint_info.port,
                        "Discovered a nearby CrossPaste device",
                    );
                }
                nearby.insert(peer.to_owned(), info.clone());
                true
            }
            Some(_) => false,
            None => nearby.remove(peer).is_some(),
        });
    }

    fn clear(&mut self) {
        self.local_port = 0;
        self.local_addresses.clear();
        self.by_service.clear();
        self.nearby.send_if_modified(|nearby| {
            let changed = !nearby.is_empty();
            nearby.clear();
            changed
        });
    }
}

fn decode_service(port: u16, properties: &TxtProperties) -> Option<SyncInfo> {
    let properties = properties
        .iter()
        .filter_map(|property| Some((property.key().to_owned(), property.val()?.to_vec())))
        .collect();
    let info: SyncInfo = txt_record::decode(&properties)
        .inspect_err(|error| tracing::debug!(?error, "Invalid CrossPaste Bonjour TXT record"))
        .ok()?;
    if info.app_info.app_instance_id.is_empty()
        || port == 0
        || info.endpoint_info.port != i32::from(port)
    {
        return None;
    }
    Some(info)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kotlin_advertisement() -> (ServiceInfo, SyncInfo) {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../../crosspaste-core/tests/fixtures/kotlin_golden.json"
        ))
        .unwrap();
        let sync_info = fixture["wire"]
            .as_array()
            .unwrap()
            .iter()
            .find(|case| case["name"] == "sync_info")
            .unwrap();
        let info: SyncInfo = serde_json::from_str(sync_info["output"].as_str().unwrap()).unwrap();
        let properties: IndexMap<String, String> =
            serde_json::from_value(fixture["txtRecords"][1]["dict"].clone()).unwrap();
        let properties: Vec<_> = properties.into_iter().rev().collect();
        let service = ServiceInfo::new(
            SERVICE_TYPE,
            "crosspaste@app-1@192_168_0_10",
            "kotlin-peer.local.",
            "192.168.0.10",
            13129,
            properties.as_slice(),
        )
        .unwrap();
        (service, info)
    }

    #[test]
    fn accepts_kotlin_txt_and_ignores_invalid_advertisements() {
        let (advertisement, info) = kotlin_advertisement();
        let port = advertisement.get_port();
        let properties = advertisement.get_properties();
        assert_eq!(decode_service(port, properties), Some(info));
        assert!(decode_service(port + 1, properties).is_none());
        assert!(decode_service(port, &TxtProperties::new()).is_none());
    }

    #[tokio::test]
    async fn resolved_record_refreshes_a_paired_endpoint_using_its_srv_address() {
        use crate::net::ws::{WsClientConnector, ws_routing};
        use crate::sync::test_support::{Device, LOOPBACK, REFUSING, host, wait_until};
        use crosspaste_storage::sync::sync_state;

        let local = Device::new("local");
        let peer = Device::new("peer");
        local.pair(&peer);
        local.know(&peer, 1, Vec::new(), sync_state::DISCONNECTED, None);
        let manager = local.sync_manager();
        manager.start();
        let connector = WsClientConnector::new(
            peer.app_info.clone(),
            peer.secure_store.clone(),
            Arc::default(),
        );
        let server = peer
            .serve_routes(peer.sync_manager(), ws_routing(connector.clone()))
            .await;
        let info = peer
            .sync_info_factory
            .create_sync_info(vec![host(REFUSING, 0), host(LOOPBACK, 0)])
            .await;
        let properties: Vec<_> = txt_record::encode(&info, txt_record::DEFAULT_CHUNK_SIZE)
            .unwrap()
            .into_iter()
            .collect();
        let service = ServiceInfo::new(
            SERVICE_TYPE,
            "crosspaste@peer@127_0_0_1",
            "peer.local.",
            LOOPBACK,
            server.port,
            properties.as_slice(),
        )
        .unwrap();
        let (nearby, snapshot) = watch::channel(BTreeMap::new());
        Presence::new(
            local.id().into(),
            local.sync_info_factory.device_id(),
            nearby,
        )
        .advertised(
            manager.as_ref(),
            service.get_fullname(),
            service.get_port(),
            service.get_properties(),
            [LOOPBACK.parse().unwrap()].into_iter(),
        );
        assert_eq!(snapshot.borrow().get(peer.id()), Some(&info));
        wait_until(|| local.stored(peer.id()).port == i32::from(server.port)).await;
        let updated = local.stored(peer.id());
        assert_eq!(updated.connect_state, sync_state::CONNECTED);
        assert_eq!(updated.connect_host_address.as_deref(), Some(LOOPBACK));
        assert_eq!(updated.host_info_list.len(), 1);
        manager.stop();
        connector.sessions().stop().await;
    }

    #[test]
    fn keeps_a_peer_until_its_last_service_disappears() {
        let (first, info) = kotlin_advertisement();
        let second = format!("crosspaste@app-1@192_168_1_10.{SERVICE_TYPE}");
        let (nearby, mut snapshot) = watch::channel(BTreeMap::new());
        let mut presence = Presence::new("self".into(), "device-self".into(), nearby);
        let first_name = first.get_fullname();
        presence.resolved(first_name, &info);
        assert_eq!(snapshot.borrow_and_update().get("app-1"), Some(&info));

        presence.resolved(&second, &info);
        assert!(!snapshot.has_changed().unwrap());
        presence.handle(ServiceEvent::ServiceRemoved(
            SERVICE_TYPE.into(),
            first_name.to_ascii_uppercase(),
        ));
        assert_eq!(snapshot.borrow().get("app-1"), Some(&info));
        presence.handle(ServiceEvent::ServiceRemoved(SERVICE_TYPE.into(), second));
        assert!(snapshot.borrow().is_empty());
    }

    #[test]
    fn skips_self_and_clears_presence_when_interfaces_change() {
        let (advertisement, mut info) = kotlin_advertisement();
        let (nearby, snapshot) = watch::channel(BTreeMap::new());
        let mut presence = Presence::new("app-1".into(), "device-self".into(), nearby);
        assert!(!presence.resolved(advertisement.get_fullname(), &info));
        assert!(!snapshot.has_changed().unwrap());

        info.app_info.app_instance_id = "other-device".into();
        assert!(presence.resolved("remote-service", &info));
        assert!(snapshot.borrow().contains_key("other-device"));
        presence.clear();
        assert!(snapshot.borrow().is_empty());
    }

    #[tokio::test]
    async fn live_toggles_discovery_when_enable_discovery_config_changes() {
        use crate::config::{AppConfig, ConfigManager};
        use crate::endpoint_info_factory::EndpointInfoFactory;
        use crate::net::network_interface::DiscoverySelection;
        use crate::platform_utils::platform;
        use crate::sync::test_support::{Device, LOOPBACK};

        let dir = tempfile::tempdir().unwrap();
        let mut initial = AppConfig::default();
        initial.sync.enable_discovery = false;
        initial.sync.network_interfaces = vec!["lo0".into()];
        let cm = Arc::new(ConfigManager::for_user_dir(dir.path(), initial.clone()));
        let interfaces = Arc::new(
            NetworkInterfaceService::with_enumerate(
                DiscoverySelection {
                    enable_discovery: initial.sync.enable_discovery,
                    network_interfaces: initial.sync.network_interfaces,
                },
                Box::new(|| {
                    vec![NetworkInterfaceInfo {
                        name: "lo0".into(),
                        network_prefix_length: 8,
                        host_address: LOOPBACK.into(),
                        is_likely_virtual: false,
                        kind: Default::default(),
                    }]
                }),
            )
            .with_config_manager(cm.clone()),
        );
        let device = Device::new("mdns-live-toggle");
        let (_port_tx, port_rx) = watch::channel(14567u16);
        let sync_info_factory = Arc::new(SyncInfoFactory::new(
            device.app_info.clone(),
            EndpointInfoFactory::new(port_rx, platform().clone()),
        ));
        let discovery = MdnsDiscovery::new(device.id().into(), interfaces, sync_info_factory)
            .with_config_manager(cm.clone());
        let mut active_rx = discovery.subscribe_active();
        let sync_manager = device.sync_manager();

        discovery.start(sync_manager.clone());
        // Starts inactive when `enableDiscovery` is false.
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!discovery.is_active());

        // Enabling discovery at runtime starts the mDNS daemon immediately.
        cm.update(|c| c.sync.enable_discovery = true).unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            while !*active_rx.borrow() {
                active_rx.changed().await.unwrap();
            }
        })
        .await
        .expect("discovery should activate immediately when enableDiscovery becomes true");
        assert!(discovery.is_active());

        // Disabling discovery at runtime shuts down the mDNS daemon immediately.
        cm.update(|c| c.sync.enable_discovery = false).unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            while *active_rx.borrow() {
                active_rx.changed().await.unwrap();
            }
        })
        .await
        .expect("discovery should deactivate immediately when enableDiscovery becomes false");
        assert!(!discovery.is_active());

        discovery.stop().await;
        sync_manager.stop();
    }

    #[tokio::test]
    async fn heals_on_network_change_event_and_rebuilds_on_force_rebuild() {
        use std::sync::Mutex as StdMutex;

        use crate::config::{AppConfig, ConfigManager};
        use crate::endpoint_info_factory::EndpointInfoFactory;
        use crate::net::network_interface::DiscoverySelection;
        use crate::platform_utils::platform;
        use crate::sync::test_support::{Device, LOOPBACK};

        let dir = tempfile::tempdir().unwrap();
        let mut initial = AppConfig::default();
        initial.sync.enable_discovery = true;
        initial.sync.network_interfaces = Vec::new();
        let cm = Arc::new(ConfigManager::for_user_dir(dir.path(), initial.clone()));
        let live = Arc::new(StdMutex::new(Vec::<NetworkInterfaceInfo>::new()));
        let live_reader = live.clone();
        let interfaces = Arc::new(
            NetworkInterfaceService::with_enumerate(
                DiscoverySelection {
                    enable_discovery: initial.sync.enable_discovery,
                    network_interfaces: initial.sync.network_interfaces,
                },
                Box::new(move || live_reader.lock().unwrap().clone()),
            )
            .with_config_manager(cm.clone()),
        );
        let device = Device::new("mdns-network-event");
        let (_port_tx, port_rx) = watch::channel(14568u16);
        let sync_info_factory = Arc::new(SyncInfoFactory::new(
            device.app_info.clone(),
            EndpointInfoFactory::new(port_rx, platform().clone()),
        ));
        let discovery =
            MdnsDiscovery::new(device.id().into(), interfaces.clone(), sync_info_factory)
                .with_config_manager(cm.clone())
                .with_network_change_debounce(Duration::from_millis(30));
        let mut active_rx = discovery.subscribe_active();
        let mut gen_rx = discovery.subscribe_generation();
        let sync_manager = device.sync_manager();

        discovery.start(sync_manager.clone());
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(!discovery.is_active());

        // Interface comes up: a native network-change signal heals discovery right after the
        // 30 ms debounce (far faster than the 5 s fallback scan interval).
        *live.lock().unwrap() = vec![NetworkInterfaceInfo {
            name: "lo0".into(),
            network_prefix_length: 8,
            host_address: LOOPBACK.into(),
            is_likely_virtual: false,
            kind: Default::default(),
        }];
        interfaces.notify_network_change();
        tokio::time::timeout(Duration::from_secs(2), async {
            while !*active_rx.borrow() {
                active_rx.changed().await.unwrap();
            }
        })
        .await
        .expect("discovery should activate promptly after network change event");
        assert!(discovery.is_active());
        assert_eq!(cm.current().sync.network_interfaces, vec!["lo0"]);
        let first_gen = *gen_rx.borrow_and_update();
        assert!(first_gen >= 1);

        // System wake recovery: force_rebuild recreates the daemon even with identical interfaces.
        discovery.force_rebuild();
        tokio::time::timeout(Duration::from_secs(2), async {
            while *gen_rx.borrow() <= first_gen {
                gen_rx.changed().await.unwrap();
            }
        })
        .await
        .expect("force_rebuild should start a fresh mDNS daemon generation");
        assert!(discovery.is_active());

        discovery.stop().await;
        sync_manager.stop();
    }

    #[test]
    fn merges_ipv4_addresses_across_multiple_active_records_and_drops_removed() {
        let (_, mut info_a) = kotlin_advertisement();
        info_a.endpoint_info.host_info_list = vec![HostInfo {
            network_prefix_length: 24,
            host_address: "192.168.0.10".into(),
            last_seen: 0,
        }];
        let mut info_b = info_a.clone();
        info_b.endpoint_info.host_info_list = vec![HostInfo {
            network_prefix_length: 24,
            host_address: "192.168.1.10".into(),
            last_seen: 0,
        }];

        let rec_a = format!("crosspaste@app-1@192_168_0_10.{SERVICE_TYPE}");
        let rec_b = format!("crosspaste@app-1@192_168_1_10.{SERVICE_TYPE}");
        let (nearby, snapshot) = watch::channel(BTreeMap::new());
        let mut presence = Presence::new("self".into(), "device-self".into(), nearby);

        presence.resolved_with_addresses(&rec_a, &info_a, vec!["192.168.0.10".parse().unwrap()]);
        presence.resolved_with_addresses(&rec_b, &info_b, vec!["192.168.1.10".parse().unwrap()]);

        let merged = snapshot.borrow().get("app-1").unwrap().clone();
        let hosts: Vec<&str> = merged
            .endpoint_info
            .host_info_list
            .iter()
            .map(|h| h.host_address.as_str())
            .collect();
        assert_eq!(hosts, vec!["192.168.1.10", "192.168.0.10"]);
        let (_, addrs) = presence.refresh_payload("app-1").unwrap();
        assert_eq!(addrs.len(), 2);

        // Removing one record keeps the peer with only the remaining record's address.
        presence.handle(ServiceEvent::ServiceRemoved(SERVICE_TYPE.into(), rec_b));
        let remaining = snapshot.borrow().get("app-1").unwrap().clone();
        let hosts: Vec<&str> = remaining
            .endpoint_info
            .host_info_list
            .iter()
            .map(|h| h.host_address.as_str())
            .collect();
        assert_eq!(hosts, vec!["192.168.0.10"]);
    }

    #[test]
    fn skips_same_device_id_case_insensitive_id_and_local_endpoint() {
        let (_, base) = kotlin_advertisement();
        let (nearby, snapshot) = watch::channel(BTreeMap::new());
        let mut presence = Presence::new(
            "C781ED07-50C6-566C-B346-AA02ABE076F3".into(),
            "C781ED07-50C6-566C-B346-AA02ABE076F3".into(),
            nearby,
        );
        presence.set_local_endpoint(
            59395,
            ["192.168.0.106".parse().unwrap()].into_iter().collect(),
        );

        // 1. Same appInstanceId differing only in ASCII case.
        let mut same_id_lower = base.clone();
        same_id_lower.app_info.app_instance_id = "c781ed07-50c6-566c-b346-aa02abe076f3".into();
        same_id_lower.endpoint_info.device_id = "other-device".into();
        assert!(!presence.resolved("svc-lower", &same_id_lower));

        // 2. Different appInstanceId but identical hardware deviceId (another instance on the
        //    same physical machine).
        let mut same_machine = base.clone();
        same_machine.app_info.app_instance_id = "A105B202-6121-4C0E-9F01-30001057E571".into();
        same_machine.endpoint_info.device_id = "C781ED07-50C6-566C-B346-AA02ABE076F3".into();
        same_machine.endpoint_info.port = 24188;
        assert!(!presence.resolved_with_addresses(
            "svc-same-machine",
            &same_machine,
            vec!["192.168.0.106".parse().unwrap()],
        ));

        // 3. Different appInstanceId and deviceId, but advertising our own listening (ip, port).
        let mut same_endpoint = base.clone();
        same_endpoint.app_info.app_instance_id = "spoofed-peer".into();
        same_endpoint.endpoint_info.device_id = "other-device".into();
        same_endpoint.endpoint_info.port = 59395;
        same_endpoint.endpoint_info.host_info_list = vec![HostInfo {
            network_prefix_length: 24,
            host_address: "192.168.0.106".into(),
            last_seen: 0,
        }];
        assert!(!presence.resolved_with_addresses(
            "svc-same-endpoint",
            &same_endpoint,
            vec!["192.168.0.106".parse().unwrap()],
        ));
        assert!(snapshot.borrow().is_empty());

        // 4. Genuine remote peer on another IP and deviceId is accepted.
        let mut remote = base;
        remote.app_info.app_instance_id = "remote-peer".into();
        remote.endpoint_info.device_id = "remote-device".into();
        remote.endpoint_info.port = 59395;
        remote.endpoint_info.host_info_list = vec![HostInfo {
            network_prefix_length: 24,
            host_address: "192.168.0.121".into(),
            last_seen: 0,
        }];
        assert!(presence.resolved_with_addresses(
            "svc-remote",
            &remote,
            vec!["192.168.0.121".parse().unwrap()],
        ));
        assert!(snapshot.borrow().contains_key("remote-peer"));
    }

    #[test]
    fn preserves_remote_peer_with_overlapping_local_bridge_ip_on_same_port() {
        let (_, base) = kotlin_advertisement();
        let (nearby, snapshot) = watch::channel(BTreeMap::new());
        let mut presence = Presence::new("local-instance".into(), "local-device".into(), nearby);
        presence.set_local_endpoint(
            13129,
            [
                "192.168.0.106".parse().unwrap(),
                "172.17.0.1".parse().unwrap(),
            ]
            .into_iter()
            .collect(),
        );

        let mut remote = base;
        remote.app_info.app_instance_id = "remote-peer".into();
        remote.endpoint_info.device_id = "remote-device".into();
        remote.endpoint_info.port = 13129;
        remote.endpoint_info.host_info_list = vec![
            HostInfo {
                network_prefix_length: 24,
                host_address: "192.168.0.121".into(),
                last_seen: 0,
            },
            HostInfo {
                network_prefix_length: 16,
                host_address: "172.17.0.1".into(),
                last_seen: 0,
            },
        ];

        assert!(presence.resolved_with_addresses(
            "svc-remote-lan",
            &remote,
            vec![
                "192.168.0.121".parse().unwrap(),
                "172.17.0.1".parse().unwrap(),
            ],
        ));
        let discovered = snapshot.borrow().get("remote-peer").unwrap().clone();
        let hosts: Vec<&str> = discovered
            .endpoint_info
            .host_info_list
            .iter()
            .map(|h| h.host_address.as_str())
            .collect();
        assert_eq!(hosts, vec!["192.168.0.121"]);
        let (_, addrs) = presence.refresh_payload("remote-peer").unwrap();
        assert_eq!(addrs, vec!["192.168.0.121".parse::<IpAddr>().unwrap()]);

        // A record whose resolved addresses are exclusively local on our listening port is dropped.
        assert!(!presence.resolved_with_addresses(
            "svc-remote-bridge-only",
            &remote,
            vec!["172.17.0.1".parse().unwrap()],
        ));
    }
}
