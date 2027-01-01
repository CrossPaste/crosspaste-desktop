//! Wayland clipboard event loop, `ext-data-control-v1` / `zwlr-data-control-v1` dispatch, and offer monitoring.

use std::collections::HashMap;
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Mutex, mpsc};

use tracing::{debug, info, warn};
use wayland_client::backend::ObjectId;
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1::{self, ExtDataControlDeviceV1},
    ext_data_control_manager_v1::{self, ExtDataControlManagerV1},
    ext_data_control_offer_v1::{self, ExtDataControlOfferV1},
    ext_data_control_source_v1::{self, ExtDataControlSourceV1},
};
use wayland_protocols_wlr::data_control::v1::client::{
    zwlr_data_control_device_v1::{self, ZwlrDataControlDeviceV1},
    zwlr_data_control_manager_v1::{self, ZwlrDataControlManagerV1},
    zwlr_data_control_offer_v1::{self, ZwlrDataControlOfferV1},
    zwlr_data_control_source_v1::{self, ZwlrDataControlSourceV1},
};

use crate::linux::active_app::ActiveAppResolver;
use crate::linux::mime::{is_concealed, is_from_crosspaste};
use crate::pasteboard::ClearClipboardOutcome;

use super::echo::{SelectionEchoOutcome, SelectionEchoTracker, is_echo_token_mime};
use super::write::StoredSource;
use super::{Command, SubscriberRegistry, WaylandSnapshotMeta, drain_pipe};

pub(super) enum ActiveManager {
    Ext(ExtDataControlManagerV1),
    Wlr(ZwlrDataControlManagerV1),
}

pub(super) enum ActiveDevice {
    Ext(ExtDataControlDeviceV1),
    Wlr(ZwlrDataControlDeviceV1),
}

pub(super) enum ActiveOffer {
    Ext(ExtDataControlOfferV1),
    Wlr(ZwlrDataControlOfferV1),
}

impl ActiveOffer {
    pub(super) fn id(&self) -> ObjectId {
        match self {
            Self::Ext(o) => o.id(),
            Self::Wlr(o) => o.id(),
        }
    }

    pub(super) fn receive(&self, mime_type: String, fd: std::os::fd::BorrowedFd<'_>) {
        match self {
            Self::Ext(o) => o.receive(mime_type, fd),
            Self::Wlr(o) => o.receive(mime_type, fd),
        }
    }

    pub(super) fn destroy(&self) {
        match self {
            Self::Ext(o) => o.destroy(),
            Self::Wlr(o) => o.destroy(),
        }
    }
}

pub(super) struct WaylandState {
    pub(super) conn: Connection,
    pub(super) qh: QueueHandle<Self>,
    pub(super) meta: Arc<Mutex<WaylandSnapshotMeta>>,
    subscribers: Arc<SubscriberRegistry>,
    active_app_resolver: Arc<ActiveAppResolver>,

    seat_global: Option<(u32, u32)>,
    ext_manager_global: Option<(u32, u32)>,
    wlr_manager_global: Option<(u32, u32)>,

    registry: Option<wl_registry::WlRegistry>,
    seat: Option<wl_seat::WlSeat>,
    pub(super) manager: Option<ActiveManager>,
    pub(super) device: Option<ActiveDevice>,

    pending_offers: HashMap<ObjectId, Vec<String>>,
    pub(super) current_offer: Option<ActiveOffer>,
    pub(super) active_sources: HashMap<ObjectId, StoredSource>,
    pub(super) echo_tracker: SelectionEchoTracker<ObjectId>,
    pub(super) next_echo_seq: u64,
    pub(super) active_send_threads: Arc<AtomicUsize>,

    pub(super) initial_roundtrip_done: bool,
    finished: bool,
}

impl WaylandState {
    pub(super) fn new(
        conn: Connection,
        qh: QueueHandle<Self>,
        meta: Arc<Mutex<WaylandSnapshotMeta>>,
        subscribers: Arc<SubscriberRegistry>,
        active_app_resolver: Arc<ActiveAppResolver>,
    ) -> Self {
        Self {
            conn,
            qh,
            meta,
            subscribers,
            active_app_resolver,
            seat_global: None,
            ext_manager_global: None,
            wlr_manager_global: None,
            registry: None,
            seat: None,
            manager: None,
            device: None,
            pending_offers: HashMap::new(),
            current_offer: None,
            active_sources: HashMap::new(),
            echo_tracker: SelectionEchoTracker::default(),
            next_echo_seq: 0,
            active_send_threads: Arc::new(AtomicUsize::new(0)),
            initial_roundtrip_done: false,
            finished: false,
        }
    }

    pub(super) fn bind_data_device(&mut self, qh: &QueueHandle<Self>) -> bool {
        let Some(registry) = self.registry.clone() else {
            return false;
        };
        let Some((seat_name, seat_ver)) = self.seat_global else {
            return false;
        };

        if let Some((mgr_name, mgr_ver)) = self.ext_manager_global {
            let seat: wl_seat::WlSeat = registry.bind(seat_name, seat_ver.min(1), qh, ());
            let mgr: ExtDataControlManagerV1 = registry.bind(mgr_name, mgr_ver.min(1), qh, ());
            let device = mgr.get_data_device(&seat, qh, ());
            info!("Wayland clipboard bound via ext-data-control-v1");
            self.seat = Some(seat);
            self.manager = Some(ActiveManager::Ext(mgr));
            self.device = Some(ActiveDevice::Ext(device));
            return true;
        }

        if let Some((mgr_name, mgr_ver)) = self.wlr_manager_global {
            let seat: wl_seat::WlSeat = registry.bind(seat_name, seat_ver.min(1), qh, ());
            let mgr: ZwlrDataControlManagerV1 = registry.bind(mgr_name, mgr_ver.min(2), qh, ());
            let device = mgr.get_data_device(&seat, qh, ());
            info!("Wayland clipboard bound via zwlr-data-control-v1");
            self.seat = Some(seat);
            self.manager = Some(ActiveManager::Wlr(mgr));
            self.device = Some(ActiveDevice::Wlr(device));
            return true;
        }

        false
    }

    fn on_offer_created(&mut self, id: ObjectId) {
        self.pending_offers.entry(id).or_default();
    }

    fn on_offer_mime(&mut self, id: ObjectId, mime_type: String) {
        self.pending_offers.entry(id).or_default().push(mime_type);
    }

    fn on_selection(&mut self, new_offer: Option<ActiveOffer>) {
        if let Some(old) = self.current_offer.take() {
            old.destroy();
        }

        let Some(offer) = new_offer else {
            if self.echo_tracker.on_selection_cleared_event() {
                debug!("Wayland selection echoed our own clear; keeping current change_count");
                return;
            }
            let notify = {
                let mut guard = self.meta.lock().unwrap_or_else(|e| e.into_inner());
                guard.own_write_origin_change_count = None;
                guard.mime_types.clear();
                guard.from_crosspaste = false;
                guard.concealed = false;
                guard.active_app = None;
                if self.initial_roundtrip_done {
                    guard.change_count += 1;
                    true
                } else {
                    false
                }
            };
            if notify {
                self.subscribers.notify_all();
            }
            return;
        };

        let offer_id = offer.id();
        let raw_mime_types = self.pending_offers.remove(&offer_id).unwrap_or_default();
        self.current_offer = Some(offer);

        // Recognize the compositor's asynchronous echo of our own `set_selection`.
        match self.echo_tracker.on_selection_offer(&raw_mime_types) {
            SelectionEchoOutcome::OwnEcho {
                source_id,
                write_change_count,
                needs_meta_resync,
            } => {
                if needs_meta_resync && let Some(stored) = self.active_sources.get(&source_id) {
                    let new_count = {
                        let mut guard = self.meta.lock().unwrap_or_else(|e| e.into_inner());
                        guard.change_count += 1;
                        guard.own_write_origin_change_count = Some(write_change_count);
                        guard.mime_types = stored.mime_set.clone();
                        guard.from_crosspaste = true;
                        guard.concealed = false;
                        guard.active_app = None;
                        guard.change_count
                    };
                    self.echo_tracker
                        .confirm_active_own_source(source_id, new_count);
                    debug!(
                        change_count = new_count,
                        origin_change_count = write_change_count,
                        "Wayland selection echoed our current write after an intervening selection; resynced snapshot metadata"
                    );
                    self.subscribers.notify_all();
                } else {
                    debug!("Wayland selection echoed our own write; keeping current change_count");
                }
                return;
            }
            SelectionEchoOutcome::External => {}
        }

        let mime_types: Vec<String> = raw_mime_types
            .into_iter()
            .filter(|m| !is_echo_token_mime(m))
            .collect();
        let from_crosspaste = is_from_crosspaste(&mime_types);
        let concealed = is_concealed(&mime_types);
        let active_app = if self.initial_roundtrip_done && !from_crosspaste && !concealed {
            self.active_app_resolver.get_active_app()
        } else {
            None
        };

        let (notify, change_count) = {
            let mut guard = self.meta.lock().unwrap_or_else(|e| e.into_inner());
            guard.own_write_origin_change_count = None;
            guard.mime_types = mime_types;
            guard.from_crosspaste = from_crosspaste;
            guard.concealed = concealed;
            guard.active_app = active_app;
            if self.initial_roundtrip_done {
                guard.change_count += 1;
                (true, guard.change_count)
            } else {
                if !guard.mime_types.is_empty() {
                    guard.change_count = 1;
                }
                (false, guard.change_count)
            }
        };
        self.echo_tracker
            .set_external_selection(offer_id, change_count);

        if notify {
            self.subscribers.notify_all();
        }
    }

    fn teardown(&mut self) {
        if let Some(offer) = self.current_offer.take() {
            offer.destroy();
        }
        if let Some(dev) = self.device.take() {
            match dev {
                ActiveDevice::Ext(d) => d.destroy(),
                ActiveDevice::Wlr(d) => d.destroy(),
            }
        }
        if let Some(mgr) = self.manager.take() {
            match mgr {
                ActiveManager::Ext(m) => m.destroy(),
                ActiveManager::Wlr(m) => m.destroy(),
            }
        }
        let _ = self.conn.flush();
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for WaylandState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if state.registry.is_none() {
            state.registry = Some(registry.clone());
        }
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_seat" if state.seat_global.is_none() => {
                    state.seat_global = Some((name, version));
                }
                "ext_data_control_manager_v1" if state.ext_manager_global.is_none() => {
                    state.ext_manager_global = Some((name, version));
                }
                "zwlr_data_control_manager_v1" if state.wlr_manager_global.is_none() => {
                    state.wlr_manager_global = Some((name, version));
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for WaylandState {
    fn event(
        _: &mut Self,
        _: &wl_seat::WlSeat,
        _: wl_seat::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

// ---- ext-data-control-v1 Dispatch ----

impl Dispatch<ExtDataControlManagerV1, ()> for WaylandState {
    fn event(
        _: &mut Self,
        _: &ExtDataControlManagerV1,
        _: ext_data_control_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtDataControlDeviceV1, ()> for WaylandState {
    fn event(
        state: &mut Self,
        _: &ExtDataControlDeviceV1,
        event: ext_data_control_device_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_data_control_device_v1::Event::DataOffer { id } => {
                state.on_offer_created(id.id());
            }
            ext_data_control_device_v1::Event::Selection { id } => {
                state.on_selection(id.map(ActiveOffer::Ext));
            }
            ext_data_control_device_v1::Event::PrimarySelection { id: Some(offer) } => {
                state.pending_offers.remove(&offer.id());
                offer.destroy();
            }
            ext_data_control_device_v1::Event::Finished => {
                state.finished = true;
            }
            _ => {}
        }
    }

    wayland_client::event_created_child!(WaylandState, ExtDataControlDeviceV1, [
        ext_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (ExtDataControlOfferV1, ()),
    ]);
}

impl Dispatch<ExtDataControlOfferV1, ()> for WaylandState {
    fn event(
        state: &mut Self,
        proxy: &ExtDataControlOfferV1,
        event: ext_data_control_offer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_data_control_offer_v1::Event::Offer { mime_type } = event {
            state.on_offer_mime(proxy.id(), mime_type);
        }
    }
}

impl Dispatch<ExtDataControlSourceV1, ()> for WaylandState {
    fn event(
        state: &mut Self,
        proxy: &ExtDataControlSourceV1,
        event: ext_data_control_source_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_data_control_source_v1::Event::Send { mime_type, fd } => {
                state.on_source_send(proxy.id(), &mime_type, fd);
            }
            ext_data_control_source_v1::Event::Cancelled => {
                state.on_source_cancelled(proxy.id());
                proxy.destroy();
            }
            _ => {}
        }
    }
}

// ---- zwlr-data-control-v1 Dispatch ----

impl Dispatch<ZwlrDataControlManagerV1, ()> for WaylandState {
    fn event(
        _: &mut Self,
        _: &ZwlrDataControlManagerV1,
        _: zwlr_data_control_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrDataControlDeviceV1, ()> for WaylandState {
    fn event(
        state: &mut Self,
        _: &ZwlrDataControlDeviceV1,
        event: zwlr_data_control_device_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_data_control_device_v1::Event::DataOffer { id } => {
                state.on_offer_created(id.id());
            }
            zwlr_data_control_device_v1::Event::Selection { id } => {
                state.on_selection(id.map(ActiveOffer::Wlr));
            }
            zwlr_data_control_device_v1::Event::PrimarySelection { id: Some(offer) } => {
                state.pending_offers.remove(&offer.id());
                offer.destroy();
            }
            zwlr_data_control_device_v1::Event::Finished => {
                state.finished = true;
            }
            _ => {}
        }
    }

    wayland_client::event_created_child!(WaylandState, ZwlrDataControlDeviceV1, [
        zwlr_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (ZwlrDataControlOfferV1, ()),
    ]);
}

impl Dispatch<ZwlrDataControlOfferV1, ()> for WaylandState {
    fn event(
        state: &mut Self,
        proxy: &ZwlrDataControlOfferV1,
        event: zwlr_data_control_offer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwlr_data_control_offer_v1::Event::Offer { mime_type } = event {
            state.on_offer_mime(proxy.id(), mime_type);
        }
    }
}

impl Dispatch<ZwlrDataControlSourceV1, ()> for WaylandState {
    fn event(
        state: &mut Self,
        proxy: &ZwlrDataControlSourceV1,
        event: zwlr_data_control_source_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_data_control_source_v1::Event::Send { mime_type, fd } => {
                state.on_source_send(proxy.id(), &mime_type, fd);
            }
            zwlr_data_control_source_v1::Event::Cancelled => {
                state.on_source_cancelled(proxy.id());
                proxy.destroy();
            }
            _ => {}
        }
    }
}

pub(super) fn run_event_loop(
    conn: Connection,
    mut event_queue: EventQueue<WaylandState>,
    mut state: WaylandState,
    cmd_rx: mpsc::Receiver<Command>,
    wake_read_fd: OwnedFd,
) {
    'outer: while !state.finished {
        // 1. Dispatch already-queued compositor events first so older external selections are
        //    observed before processing newly queued local commands.
        if let Err(e) = event_queue.dispatch_pending(&mut state) {
            warn!("Wayland dispatch_pending failed: {e}");
            break;
        }
        if state.finished {
            break;
        }

        // 2. Drain commands before sleeping.
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                Command::ReadMime {
                    expected_change_count,
                    mime_type,
                    reply,
                } => {
                    let result = state.handle_read_mime(expected_change_count, &mime_type);
                    let _ = reply.send(result);
                }
                Command::WriteSelection {
                    payloads,
                    local_only,
                    reply,
                } => {
                    let result = state.handle_write_selection(payloads, local_only);
                    let _ = reply.send(result);
                }
                Command::ClearSelection {
                    expected_change_count,
                    reply,
                } => {
                    // Non-blocking socket drain right before clearing so any already-arrived
                    // external Selection event on the Wayland socket is observed first.
                    if !drain_wayland_socket_nonblocking(&mut event_queue, &mut state)
                        || state.finished
                    {
                        let _ = reply.send(ClearClipboardOutcome::TemporaryFailure);
                        break 'outer;
                    }
                    let result = state.handle_clear_selection(expected_change_count);
                    let _ = reply.send(result);
                }
                Command::Shutdown => break 'outer,
            }
        }

        // 3. Dispatch any newly queued events and flush outgoing requests.
        if let Err(e) = event_queue.dispatch_pending(&mut state) {
            warn!("Wayland dispatch_pending failed: {e}");
            break;
        }
        if state.finished {
            break;
        }
        if let Err(e) = conn.flush() {
            warn!("Wayland flush failed: {e}");
            break;
        }

        // 3. Sleep in `poll` until either the Wayland socket or wake pipe becomes readable.
        if let Some(guard) = event_queue.prepare_read() {
            let mut pollfds = [
                libc::pollfd {
                    fd: guard.connection_fd().as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                },
                libc::pollfd {
                    fd: wake_read_fd.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                },
            ];
            // SAFETY: `pollfds` points to 2 valid `pollfd` entries with live file descriptors.
            let ret = unsafe { libc::poll(pollfds.as_mut_ptr(), 2, -1) };
            if ret < 0 {
                let err = io::Error::last_os_error();
                drop(guard);
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                warn!("Wayland poll failed: {err}");
                break;
            }
            if (pollfds[1].revents & libc::POLLIN) != 0 {
                drain_pipe(&wake_read_fd);
            }
            if (pollfds[0].revents & libc::POLLIN) != 0 {
                if let Err(e) = guard.read() {
                    // `WouldBlock` is benign; any protocol/IO error ends the loop.
                    let is_would_block = matches!(
                        e,
                        wayland_client::backend::WaylandError::Io(ref io_err)
                            if io_err.kind() == io::ErrorKind::WouldBlock
                    );
                    if !is_would_block {
                        warn!("Wayland read failed: {e}");
                        break;
                    }
                }
            } else {
                drop(guard);
                if (pollfds[0].revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL)) != 0 {
                    warn!("Wayland connection closed (revents={})", pollfds[0].revents);
                    break;
                }
            }
        }
    }

    state.teardown();
}

/// Non-blocking read + dispatch of any already-buffered bytes on the Wayland socket so
/// `ClearSelection` observes in-flight external clipboard changes before checking `change_count`.
fn drain_wayland_socket_nonblocking(
    event_queue: &mut EventQueue<WaylandState>,
    state: &mut WaylandState,
) -> bool {
    if let Err(e) = event_queue.dispatch_pending(state) {
        warn!("Wayland dispatch_pending failed: {e}");
        return false;
    }
    if let Some(guard) = event_queue.prepare_read() {
        let mut pfd = libc::pollfd {
            fd: guard.connection_fd().as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: `pfd` points to a valid live Wayland socket fd for this 0ms poll.
        let rc = unsafe { libc::poll(&mut pfd, 1, 0) };
        if rc > 0 && (pfd.revents & libc::POLLIN) != 0 {
            if let Err(e) = guard.read() {
                let is_would_block = matches!(
                    e,
                    wayland_client::backend::WaylandError::Io(ref io_err)
                        if io_err.kind() == io::ErrorKind::WouldBlock
                );
                if !is_would_block {
                    warn!("Wayland non-blocking read failed: {e}");
                    return false;
                }
            }
        } else {
            drop(guard);
            if rc > 0 && (pfd.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL)) != 0 {
                warn!("Wayland connection closed (revents={})", pfd.revents);
                return false;
            }
        }
    }
    if let Err(e) = event_queue.dispatch_pending(state) {
        warn!("Wayland dispatch_pending failed: {e}");
        return false;
    }
    true
}
