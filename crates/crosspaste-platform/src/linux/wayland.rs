//! Native Wayland clipboard backend via `ext-data-control-v1` (preferred) or
//! `zwlr-data-control-unstable-v1` (wlroots / KDE Plasma 6.0–6.2 fallback).
//!
//! Pure Rust (`wayland-client` without the C `system` feature), so no `libwayland-client`
//! development headers are required at build time or runtime.

use std::collections::{HashMap, VecDeque};
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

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

use crate::pasteboard::{
    ClearClipboardOutcome, PasteboardChange, PasteboardContents, PasteboardReadOptions,
    PasteboardSnapshot, RemoteSource,
};

use super::active_app::{ActiveAppResolver, LinuxActiveApp};
use super::mime::{
    MimeReadResult, build_contents_from_reader_with_options, build_mime_payloads, is_concealed,
    is_from_crosspaste, normalize_mime,
};

const READ_TIMEOUT: Duration = Duration::from_secs(2);
const SEND_STALL_TIMEOUT: Duration = Duration::from_secs(10);
const CMD_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_CONCURRENT_SENDS: usize = 32;
const MAX_PENDING_OWN_ECHOES: usize = 32;
const WAYLAND_ECHO_TOKEN_MIME_PREFIX: &str = "application/x-crosspaste-wayland-echo-";

fn make_echo_token_mime(seq: u64) -> String {
    format!(
        "{WAYLAND_ECHO_TOKEN_MIME_PREFIX}{}-{seq}",
        std::process::id()
    )
}

fn is_echo_token_mime(mime: &str) -> bool {
    normalize_mime(mime).starts_with(WAYLAND_ECHO_TOKEN_MIME_PREFIX)
}

#[derive(Debug, Clone, Default)]
pub(crate) struct WaylandSnapshotMeta {
    pub change_count: i64,
    pub own_write_origin_change_count: Option<i64>,
    pub from_crosspaste: bool,
    pub concealed: bool,
    pub mime_types: Vec<String>,
    pub active_app: Option<LinuxActiveApp>,
}

type SubscriberEntry = (u64, Arc<dyn Fn() + Send + Sync>);

#[derive(Default)]
struct SubscriberRegistry {
    next_id: AtomicU64,
    callbacks: Mutex<Vec<SubscriberEntry>>,
}

impl SubscriberRegistry {
    fn add(&self, callback: Box<dyn Fn() + Send + Sync>) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        self.callbacks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((id, Arc::from(callback)));
        id
    }

    fn remove(&self, id: u64) {
        self.callbacks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(entry_id, _)| *entry_id != id);
    }

    fn notify_all(&self) {
        let listeners: Vec<Arc<dyn Fn() + Send + Sync>> = self
            .callbacks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|(_, cb)| cb.clone())
            .collect();
        for cb in listeners {
            cb();
        }
    }
}

pub(crate) struct WaylandSubscriptionGuard {
    id: u64,
    registry: Arc<SubscriberRegistry>,
}

impl Drop for WaylandSubscriptionGuard {
    fn drop(&mut self) {
        self.registry.remove(self.id);
    }
}

enum Command {
    ReadMime {
        expected_change_count: i64,
        mime_type: String,
        reply: mpsc::SyncSender<ReadMimeReply>,
    },
    WriteSelection {
        payloads: Vec<(String, Vec<u8>)>,
        local_only: bool,
        reply: mpsc::SyncSender<Option<i64>>,
    },
    ClearSelection {
        expected_change_count: i64,
        reply: mpsc::SyncSender<ClearClipboardOutcome>,
    },
    Shutdown,
}

enum ReadMimeReply {
    Inline(Arc<Vec<u8>>),
    Pipe(OwnedFd),
    Unavailable,
}

/// Active native Wayland clipboard backend running a dedicated event-loop thread.
pub(crate) struct WaylandBackend {
    meta: Arc<Mutex<WaylandSnapshotMeta>>,
    subscribers: Arc<SubscriberRegistry>,
    alive: Arc<AtomicBool>,
    cmd_tx: mpsc::Sender<Command>,
    wake_write_fd: OwnedFd,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl WaylandBackend {
    /// Connects to the Wayland display and attempts to bind `ext-data-control-v1` (preferred) or
    /// `zwlr-data-control-v1`. Returns `None` if Wayland or data-control is unavailable (for
    /// example on X11 or GNOME Mutter), allowing the caller to fall back to X11.
    pub(crate) fn try_start(active_app_resolver: Arc<ActiveAppResolver>) -> Option<Self> {
        let conn = match Connection::connect_to_env() {
            Ok(conn) => conn,
            Err(e) => {
                debug!("No Wayland display to connect to: {e}");
                return None;
            }
        };

        let mut event_queue: EventQueue<WaylandState> = conn.new_event_queue();
        let qh = event_queue.handle();

        let display = conn.display();
        let _registry = display.get_registry(&qh, ());

        let meta = Arc::new(Mutex::new(WaylandSnapshotMeta::default()));
        let subscribers = Arc::new(SubscriberRegistry::default());

        let mut state = WaylandState::new(
            conn.clone(),
            qh.clone(),
            meta.clone(),
            subscribers.clone(),
            active_app_resolver,
        );

        if let Err(e) = event_queue.roundtrip(&mut state) {
            debug!("Wayland initial registry roundtrip failed: {e}");
            return None;
        }

        if !state.bind_data_device(&qh) {
            info!(
                "Wayland compositor does not advertise data-control protocol; falling back to X11"
            );
            return None;
        }

        // Receive the compositor's initial (pre-launch) clipboard selection synchronously.
        if let Err(e) = event_queue.roundtrip(&mut state) {
            warn!("Wayland data-control setup roundtrip failed: {e}");
            return None;
        }
        state.initial_roundtrip_done = true;

        let (wake_read_fd, wake_write_fd) = create_nonblocking_pipe().ok()?;
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let alive = Arc::new(AtomicBool::new(true));
        let alive_for_thread = alive.clone();
        let subs_for_exit = subscribers.clone();

        let thread = thread::Builder::new()
            .name("crosspaste-wayland-clipboard".into())
            .spawn(move || {
                run_event_loop(conn, event_queue, state, cmd_rx, wake_read_fd);
                alive_for_thread.store(false, Ordering::Release);
                // Wake subscribers so `LinuxPasteboard` can immediately fall back to X11 if the
                // Wayland data-control device finished or disconnected unexpectedly.
                subs_for_exit.notify_all();
            })
            .ok()?;

        Some(Self {
            meta,
            subscribers,
            alive,
            cmd_tx,
            wake_write_fd,
            thread: Mutex::new(Some(thread)),
        })
    }

    pub(crate) fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    pub(crate) fn change_count(&self) -> i64 {
        self.meta
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .change_count
    }

    pub(crate) fn own_write_origin_change_count(&self, live_change_count: i64) -> Option<i64> {
        let guard = self.meta.lock().unwrap_or_else(|e| e.into_inner());
        if guard.change_count == live_change_count {
            guard.own_write_origin_change_count
        } else {
            None
        }
    }

    pub(crate) fn change(&self, known: i64) -> PasteboardChange {
        let guard = self.meta.lock().unwrap_or_else(|e| e.into_inner());
        if guard.change_count == known {
            return PasteboardChange {
                change_count: guard.change_count,
                remote: RemoteSource::Local,
                from_crosspaste: false,
                concealed: false,
                types: Vec::new(),
            };
        }
        PasteboardChange {
            change_count: guard.change_count,
            remote: RemoteSource::Local,
            from_crosspaste: guard.from_crosspaste,
            concealed: guard.concealed,
            types: guard.mime_types.clone(),
        }
    }

    pub(crate) fn cached_active_app(&self) -> Option<(i64, LinuxActiveApp)> {
        let guard = self.meta.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .active_app
            .clone()
            .map(|app| (guard.change_count, app))
    }

    pub(crate) fn read_with_options(
        &self,
        options: PasteboardReadOptions,
    ) -> Option<PasteboardSnapshot> {
        if !self.is_alive() {
            return None;
        }
        let (expected_change_count, mime_types) = {
            let guard = self.meta.lock().unwrap_or_else(|e| e.into_inner());
            (guard.change_count, guard.mime_types.clone())
        };
        if mime_types.is_empty() {
            return None;
        }

        let snapshot =
            build_contents_from_reader_with_options(&mime_types, options, |mime, max_bytes| {
                self.read_mime(expected_change_count, mime, max_bytes)
            })?;

        // Discard if a newer selection replaced this one mid-read.
        if self.change_count() != expected_change_count {
            return None;
        }
        Some(snapshot)
    }

    pub(crate) fn write(&self, contents: &PasteboardContents, local_only: bool) -> Option<i64> {
        if !self.is_alive() {
            return None;
        }
        let payloads = build_mime_payloads(contents, local_only);
        if payloads.is_empty() {
            return None;
        }
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.send_command(Command::WriteSelection {
            payloads,
            local_only,
            reply: reply_tx,
        })?;
        reply_rx.recv_timeout(CMD_TIMEOUT).ok().flatten()
    }

    pub(crate) fn clear_if_unchanged(&self, expected_change_count: i64) -> ClearClipboardOutcome {
        if !self.is_alive() {
            return ClearClipboardOutcome::TemporaryFailure;
        }
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        if self
            .send_command(Command::ClearSelection {
                expected_change_count,
                reply: reply_tx,
            })
            .is_none()
        {
            return ClearClipboardOutcome::TemporaryFailure;
        }
        reply_rx
            .recv_timeout(CMD_TIMEOUT)
            .unwrap_or(ClearClipboardOutcome::TemporaryFailure)
    }

    pub(crate) fn subscribe_changes(
        &self,
        on_change: Box<dyn Fn() + Send + Sync>,
    ) -> WaylandSubscriptionGuard {
        let id = self.subscribers.add(on_change);
        WaylandSubscriptionGuard {
            id,
            registry: self.subscribers.clone(),
        }
    }

    fn read_mime(
        &self,
        expected_change_count: i64,
        mime_type: &str,
        max_bytes: usize,
    ) -> MimeReadResult {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        if self
            .send_command(Command::ReadMime {
                expected_change_count,
                mime_type: mime_type.to_owned(),
                reply: reply_tx,
            })
            .is_none()
        {
            return MimeReadResult::Unavailable;
        }
        let Ok(reply) = reply_rx.recv_timeout(CMD_TIMEOUT) else {
            return MimeReadResult::Unavailable;
        };
        match reply {
            ReadMimeReply::Inline(bytes) => {
                if bytes.len() > max_bytes {
                    warn!(
                        mime_type,
                        len = bytes.len(),
                        max_bytes,
                        "Wayland inline clipboard payload exceeded read limit; skipping"
                    );
                    MimeReadResult::Oversized
                } else {
                    MimeReadResult::Data(bytes.as_ref().clone())
                }
            }
            ReadMimeReply::Pipe(fd) => read_fd_with_timeout(fd, READ_TIMEOUT, max_bytes),
            ReadMimeReply::Unavailable => MimeReadResult::Unavailable,
        }
    }

    fn send_command(&self, cmd: Command) -> Option<()> {
        self.cmd_tx.send(cmd).ok()?;
        wake_pipe(&self.wake_write_fd);
        Some(())
    }
}

impl Drop for WaylandBackend {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(Command::Shutdown);
        wake_pipe(&self.wake_write_fd);
        if let Some(handle) = self.thread.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = handle.join();
        }
    }
}

// ---- Wayland Event Loop & Protocol Dispatch ----

enum ActiveManager {
    Ext(ExtDataControlManagerV1),
    Wlr(ZwlrDataControlManagerV1),
}

enum ActiveDevice {
    Ext(ExtDataControlDeviceV1),
    Wlr(ZwlrDataControlDeviceV1),
}

enum ActiveOffer {
    Ext(ExtDataControlOfferV1),
    Wlr(ZwlrDataControlOfferV1),
}

impl ActiveOffer {
    fn id(&self) -> ObjectId {
        match self {
            Self::Ext(o) => o.id(),
            Self::Wlr(o) => o.id(),
        }
    }

    fn receive(&self, mime_type: String, fd: std::os::fd::BorrowedFd<'_>) {
        match self {
            Self::Ext(o) => o.receive(mime_type, fd),
            Self::Wlr(o) => o.receive(mime_type, fd),
        }
    }

    fn destroy(&self) {
        match self {
            Self::Ext(o) => o.destroy(),
            Self::Wlr(o) => o.destroy(),
        }
    }
}

struct StoredSource {
    payloads: HashMap<String, Arc<Vec<u8>>>,
    mime_set: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PendingOwnEcho<Id = ObjectId> {
    source_id: Id,
    echo_token_mime: String,
    normalized_mimes: Vec<String>,
    local_only: bool,
    write_change_count: i64,
    write_seq: u64,
}

impl<Id> PendingOwnEcho<Id> {
    fn new(
        source_id: Id,
        echo_token_mime: String,
        mime_set: &[String],
        local_only: bool,
        write_change_count: i64,
        write_seq: u64,
    ) -> Self {
        Self {
            source_id,
            echo_token_mime: normalize_mime(&echo_token_mime),
            normalized_mimes: mime_set.iter().map(|m| normalize_mime(m)).collect(),
            local_only,
            write_change_count,
            write_seq,
        }
    }

    fn matches_subset_mimes(
        &self,
        offered_normalized: &[String],
        offered_from_crosspaste: bool,
    ) -> bool {
        if self.local_only != offered_from_crosspaste {
            return false;
        }
        if self.normalized_mimes.is_empty() {
            return false;
        }
        self.normalized_mimes
            .iter()
            .all(|m| offered_normalized.contains(m))
    }

    fn matches_exact_mimes(
        &self,
        offered_normalized: &[String],
        offered_from_crosspaste: bool,
    ) -> bool {
        if !self.matches_subset_mimes(offered_normalized, offered_from_crosspaste) {
            return false;
        }
        offered_normalized
            .iter()
            .all(|m| self.normalized_mimes.contains(m))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ActiveSelection<Id = ObjectId> {
    Empty,
    OwnSource { source_id: Id, change_count: i64 },
    ExternalOffer { offer_id: Id, change_count: i64 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SelectionEchoOutcome<Id = ObjectId> {
    OwnEcho {
        source_id: Id,
        write_change_count: i64,
        needs_meta_resync: bool,
    },
    External,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ReadMimeTarget<'a, Id = ObjectId> {
    InlineOwn(&'a Id),
    ExternalOffer(&'a Id),
    Unavailable,
}

/// Tracks CrossPaste's in-flight Wayland selection echoes in FIFO order and guards inline
/// read-back so `handle_read_mime` only serves memory payloads when the active selection matches
/// `current_own_source_id`.
struct SelectionEchoTracker<Id = ObjectId> {
    pending_own_echoes: VecDeque<PendingOwnEcho<Id>>,
    current_own_source_id: Option<Id>,
    active_selection: ActiveSelection<Id>,
    pending_own_clear_seq: Option<u64>,
}

impl<Id> Default for SelectionEchoTracker<Id> {
    fn default() -> Self {
        Self {
            pending_own_echoes: VecDeque::new(),
            current_own_source_id: None,
            active_selection: ActiveSelection::Empty,
            pending_own_clear_seq: None,
        }
    }
}

impl<Id: Clone + PartialEq> SelectionEchoTracker<Id> {
    fn record_own_write(
        &mut self,
        source_id: Id,
        echo_token_mime: String,
        mime_set: &[String],
        local_only: bool,
        change_count: i64,
        write_seq: u64,
    ) {
        if self.pending_own_echoes.len() >= MAX_PENDING_OWN_ECHOES {
            self.pending_own_echoes.pop_front();
        }
        self.pending_own_echoes.push_back(PendingOwnEcho::new(
            source_id.clone(),
            echo_token_mime,
            mime_set,
            local_only,
            change_count,
            write_seq,
        ));
        self.current_own_source_id = Some(source_id.clone());
        self.active_selection = ActiveSelection::OwnSource {
            source_id,
            change_count,
        };
    }

    /// Records an explicit CrossPaste `set_selection(None)` clear so any earlier in-flight write
    /// echo cannot resurrect the cleared selection into metadata and the matching `Selection(None)`
    /// echo is suppressed even if a subsequent `WriteSelection` runs before the clear echo arrives.
    fn record_own_clear(&mut self, clear_seq: u64) {
        self.current_own_source_id = None;
        self.active_selection = ActiveSelection::Empty;
        self.pending_own_clear_seq = Some(clear_seq);
    }

    /// Removes `source_id` from pending echo tracking and active ownership. Returns `true` when
    /// `source_id` was the currently active own selection backing `WaylandSnapshotMeta`.
    fn on_source_cancelled(&mut self, source_id: &Id) -> bool {
        self.pending_own_echoes
            .retain(|entry| &entry.source_id != source_id);
        if self.current_own_source_id.as_ref() == Some(source_id) {
            self.current_own_source_id = None;
        }
        if matches!(
            &self.active_selection,
            ActiveSelection::OwnSource { source_id: active_id, .. } if active_id == source_id
        ) {
            self.active_selection = ActiveSelection::Empty;
            return true;
        }
        false
    }

    /// Handles a compositor `Selection(None)` event. Returns `true` if this was an echo of our
    /// own pending `set_selection(None)` and should be suppressed without clobbering any newer
    /// post-clear `WriteSelection`.
    fn on_selection_cleared_event(&mut self) -> bool {
        if self.pending_own_clear_seq.take().is_some() {
            return true;
        }
        self.active_selection = ActiveSelection::Empty;
        false
    }

    fn on_selection_offer(&mut self, offered_mimes: &[String]) -> SelectionEchoOutcome<Id> {
        if let Some(matched) = self.match_pending_echo(offered_mimes) {
            if self
                .pending_own_clear_seq
                .is_some_and(|clear_seq| matched.write_seq > clear_seq)
            {
                // The compositor coalesced our clear and jumped directly to a newer post-clear write.
                self.pending_own_clear_seq = None;
            }
            let is_current_own = self.current_own_source_id.as_ref() == Some(&matched.source_id);
            let active_is_current_own = matches!(
                &self.active_selection,
                ActiveSelection::OwnSource { source_id, .. }
                    if self.current_own_source_id.as_ref() == Some(source_id)
            );
            let needs_meta_resync = is_current_own && !active_is_current_own;
            if !active_is_current_own {
                // Any previous external offer was just replaced on the compositor by this echo.
                self.active_selection = ActiveSelection::Empty;
            }
            return SelectionEchoOutcome::OwnEcho {
                source_id: matched.source_id,
                write_change_count: matched.write_change_count,
                needs_meta_resync,
            };
        }

        // Not a pending own echo: clear any prior own-source binding until the caller records the
        // new external offer's `change_count`, and stop suppressing a subsequent `Selection(None)`
        // so that an eventual clear still wipes this external selection's metadata.
        self.pending_own_clear_seq = None;
        self.active_selection = ActiveSelection::Empty;
        SelectionEchoOutcome::External
    }

    fn set_external_selection(&mut self, offer_id: Id, change_count: i64) {
        self.active_selection = ActiveSelection::ExternalOffer {
            offer_id,
            change_count,
        };
    }

    fn confirm_active_own_source(&mut self, source_id: Id, change_count: i64) {
        if self.current_own_source_id.as_ref() == Some(&source_id) {
            self.active_selection = ActiveSelection::OwnSource {
                source_id,
                change_count,
            };
        }
    }

    fn resolve_read_target(&self, expected_change_count: i64) -> ReadMimeTarget<'_, Id> {
        match &self.active_selection {
            ActiveSelection::OwnSource {
                source_id,
                change_count,
            } if *change_count == expected_change_count
                && self.current_own_source_id.as_ref() == Some(source_id) =>
            {
                ReadMimeTarget::InlineOwn(source_id)
            }
            ActiveSelection::ExternalOffer {
                offer_id,
                change_count,
            } if *change_count == expected_change_count => ReadMimeTarget::ExternalOffer(offer_id),
            _ => ReadMimeTarget::Unavailable,
        }
    }

    fn match_pending_echo(&mut self, offered_mimes: &[String]) -> Option<PendingOwnEcho<Id>> {
        if self.pending_own_echoes.is_empty() {
            return None;
        }
        let offered_normalized: Vec<String> =
            offered_mimes.iter().map(|m| normalize_mime(m)).collect();

        // Primary match: unique per-write internal echo token MIME. Only our own Wayland
        // `set_selection` carries this token, so external clipboard offers with identical public
        // MIMEs can never falsely match or drain pending writes from the queue.
        if let Some(matched_idx) = self
            .pending_own_echoes
            .iter()
            .position(|entry| offered_normalized.contains(&entry.echo_token_mime))
        {
            // Selection events arrive in FIFO order, so any earlier pending writes that did not
            // echo before `matched_idx` were coalesced/superseded by the compositor.
            return self.pending_own_echoes.drain(..=matched_idx).last();
        }

        // If the offer already carries another (e.g. cancelled/evicted) echo token, do not fall
        // back to `local_only` matching against a newer still-pending write.
        let offered_has_echo_token = offered_normalized
            .iter()
            .any(|m| m.starts_with(WAYLAND_ECHO_TOKEN_MIME_PREFIX));
        let offered_from_crosspaste = is_from_crosspaste(offered_mimes);
        if offered_has_echo_token || !offered_from_crosspaste {
            return None;
        }

        // Conservative fallback only for `local_only` writes carrying `CROSSPASTE_ORIGIN_MIME`
        // (never emitted by external apps) in case a bridge preserved the origin marker while
        // stripping the per-write echo token.
        let matched_idx = self
            .pending_own_echoes
            .iter()
            .position(|entry| entry.matches_exact_mimes(&offered_normalized, true))
            .or_else(|| {
                self.pending_own_echoes
                    .iter()
                    .position(|entry| entry.matches_subset_mimes(&offered_normalized, true))
            })
            .or_else(|| {
                self.pending_own_echoes
                    .iter()
                    .position(|entry| entry.local_only)
            })?;

        self.pending_own_echoes.drain(..=matched_idx).last()
    }
}

struct WaylandState {
    conn: Connection,
    qh: QueueHandle<Self>,
    meta: Arc<Mutex<WaylandSnapshotMeta>>,
    subscribers: Arc<SubscriberRegistry>,
    active_app_resolver: Arc<ActiveAppResolver>,

    seat_global: Option<(u32, u32)>,
    ext_manager_global: Option<(u32, u32)>,
    wlr_manager_global: Option<(u32, u32)>,

    registry: Option<wl_registry::WlRegistry>,
    seat: Option<wl_seat::WlSeat>,
    manager: Option<ActiveManager>,
    device: Option<ActiveDevice>,

    pending_offers: HashMap<ObjectId, Vec<String>>,
    current_offer: Option<ActiveOffer>,
    active_sources: HashMap<ObjectId, StoredSource>,
    echo_tracker: SelectionEchoTracker<ObjectId>,
    next_echo_seq: u64,
    active_send_threads: Arc<AtomicUsize>,

    initial_roundtrip_done: bool,
    finished: bool,
}

impl WaylandState {
    fn new(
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

    fn bind_data_device(&mut self, qh: &QueueHandle<Self>) -> bool {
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

    fn on_source_send(&self, source_id: ObjectId, mime_type: &str, fd: OwnedFd) {
        let Some(data) = self
            .active_sources
            .get(&source_id)
            .and_then(|src| src.payloads.get(mime_type))
            .cloned()
        else {
            return;
        };
        // Bound concurrent send workers so stalled peers cannot spawn unbounded threads.
        let prev = self.active_send_threads.fetch_add(1, Ordering::AcqRel);
        if prev >= MAX_CONCURRENT_SENDS {
            self.active_send_threads.fetch_sub(1, Ordering::AcqRel);
            warn!(
                active = prev,
                "Dropping Wayland selection send: too many concurrent transfers"
            );
            return;
        }
        let active_sends = self.active_send_threads.clone();
        // Write on a short-lived worker thread so a slow consumer never stalls the Wayland loop.
        let spawn_result = thread::Builder::new()
            .name("crosspaste-wl-send".into())
            .spawn(move || {
                struct SendCountGuard(Arc<AtomicUsize>);
                impl Drop for SendCountGuard {
                    fn drop(&mut self) {
                        self.0.fetch_sub(1, Ordering::AcqRel);
                    }
                }
                let _guard = SendCountGuard(active_sends);
                if !write_fd_with_timeout(fd, &data, SEND_STALL_TIMEOUT) {
                    debug!("Wayland selection send did not complete (peer closed or stalled)");
                }
            });
        if spawn_result.is_err() {
            self.active_send_threads.fetch_sub(1, Ordering::AcqRel);
        }
    }

    fn on_source_cancelled(&mut self, source_id: ObjectId) {
        self.active_sources.remove(&source_id);
        if self.echo_tracker.on_source_cancelled(&source_id) {
            self.meta
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .own_write_origin_change_count = None;
        }
    }

    fn handle_read_mime(&self, expected_change_count: i64, mime_type: &str) -> ReadMimeReply {
        let current_count = self
            .meta
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .change_count;
        if current_count != expected_change_count {
            return ReadMimeReply::Unavailable;
        }

        // Serve directly from memory only when the active selection matches our current own source.
        match self.echo_tracker.resolve_read_target(expected_change_count) {
            ReadMimeTarget::InlineOwn(source_id) => self
                .active_sources
                .get(source_id)
                .and_then(|src| src.payloads.get(mime_type))
                .map_or(ReadMimeReply::Unavailable, |data| {
                    ReadMimeReply::Inline(Arc::clone(data))
                }),
            ReadMimeTarget::ExternalOffer(expected_offer_id) => {
                let Some(offer) = self
                    .current_offer
                    .as_ref()
                    .filter(|offer| offer.id() == *expected_offer_id)
                else {
                    return ReadMimeReply::Unavailable;
                };

                let Ok((read_fd, write_fd)) = create_nonblocking_pipe() else {
                    return ReadMimeReply::Unavailable;
                };
                offer.receive(mime_type.to_owned(), write_fd.as_fd());
                let _ = self.conn.flush();
                // Close our write end immediately so the reader receives EOF once the source finishes.
                drop(write_fd);
                ReadMimeReply::Pipe(read_fd)
            }
            ReadMimeTarget::Unavailable => ReadMimeReply::Unavailable,
        }
    }

    fn handle_write_selection(
        &mut self,
        payloads: Vec<(String, Vec<u8>)>,
        local_only: bool,
    ) -> Option<i64> {
        let mut map = HashMap::with_capacity(payloads.len());
        let mut mime_set = Vec::with_capacity(payloads.len());
        for (mime, bytes) in payloads {
            mime_set.push(mime.clone());
            map.insert(mime, Arc::new(bytes));
        }

        self.next_echo_seq = self.next_echo_seq.wrapping_add(1);
        let echo_token_mime = make_echo_token_mime(self.next_echo_seq);

        let source_id = match (&self.manager, &self.device) {
            (Some(ActiveManager::Ext(mgr)), Some(ActiveDevice::Ext(dev))) => {
                let source = mgr.create_data_source(&self.qh, ());
                for mime in &mime_set {
                    source.offer(mime.clone());
                }
                source.offer(echo_token_mime.clone());
                let id = source.id();
                dev.set_selection(Some(&source));
                id
            }
            (Some(ActiveManager::Wlr(mgr)), Some(ActiveDevice::Wlr(dev))) => {
                let source = mgr.create_data_source(&self.qh, ());
                for mime in &mime_set {
                    source.offer(mime.clone());
                }
                source.offer(echo_token_mime.clone());
                let id = source.id();
                dev.set_selection(Some(&source));
                id
            }
            _ => return None,
        };

        if let Err(e) = self.conn.flush() {
            warn!("Failed to flush Wayland selection write: {e}");
            return None;
        }

        self.active_sources.insert(
            source_id.clone(),
            StoredSource {
                payloads: map,
                mime_set: mime_set.clone(),
            },
        );

        let new_count = {
            let mut guard = self.meta.lock().unwrap_or_else(|e| e.into_inner());
            guard.change_count += 1;
            guard.own_write_origin_change_count = None;
            guard.mime_types = mime_set.clone();
            guard.from_crosspaste = local_only;
            guard.concealed = false;
            guard.active_app = None;
            guard.change_count
        };
        self.echo_tracker.record_own_write(
            source_id,
            echo_token_mime,
            &mime_set,
            local_only,
            new_count,
            self.next_echo_seq,
        );
        Some(new_count)
    }

    fn handle_clear_selection(&mut self, expected_change_count: i64) -> ClearClipboardOutcome {
        let matches = {
            let guard = self.meta.lock().unwrap_or_else(|e| e.into_inner());
            guard.change_count == expected_change_count
                || guard.own_write_origin_change_count == Some(expected_change_count)
        };
        if !matches {
            return ClearClipboardOutcome::Changed;
        }
        match &self.device {
            Some(ActiveDevice::Ext(dev)) => dev.set_selection(None),
            Some(ActiveDevice::Wlr(dev)) => dev.set_selection(None),
            None => return ClearClipboardOutcome::TemporaryFailure,
        }
        if let Err(e) = self.conn.flush() {
            warn!("Failed to flush Wayland selection clear: {e}");
            return ClearClipboardOutcome::TemporaryFailure;
        }
        if let Some(old) = self.current_offer.take() {
            old.destroy();
        }
        self.next_echo_seq = self.next_echo_seq.wrapping_add(1);
        self.echo_tracker.record_own_clear(self.next_echo_seq);
        let mut guard = self.meta.lock().unwrap_or_else(|e| e.into_inner());
        guard.change_count += 1;
        guard.own_write_origin_change_count = None;
        guard.mime_types.clear();
        guard.from_crosspaste = false;
        guard.concealed = false;
        guard.active_app = None;
        ClearClipboardOutcome::Cleared(guard.change_count)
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

fn run_event_loop(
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

// ---- Unix pipe helpers ----

pub(crate) fn create_nonblocking_pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [-1; 2];
    // SAFETY: `fds` is a valid 2-element array for `pipe2`.
    let rc = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_NONBLOCK | libc::O_CLOEXEC) };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `pipe2` succeeded and returned two newly opened file descriptors.
    unsafe { Ok((OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1]))) }
}

pub(crate) fn wake_pipe(fd: &OwnedFd) {
    let byte = [1u8];
    // SAFETY: `fd` is an open non-blocking pipe write end.
    let _ = unsafe { libc::write(fd.as_raw_fd(), byte.as_ptr().cast(), 1) };
}

pub(crate) fn drain_pipe(fd: &OwnedFd) {
    let mut buf = [0u8; 64];
    loop {
        // SAFETY: `fd` is an open non-blocking pipe read end.
        let n = unsafe { libc::read(fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
        if n <= 0 {
            break;
        }
    }
}

fn read_fd_with_timeout(fd: OwnedFd, timeout: Duration, max_bytes: usize) -> MimeReadResult {
    let deadline = Instant::now() + timeout;
    let raw_fd = fd.as_raw_fd();
    let mut file = std::fs::File::from(fd);
    let mut out = Vec::new();
    let mut buf = [0u8; 16 * 1024];

    loop {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return MimeReadResult::Unavailable;
        };
        let timeout_ms = i32::try_from(remaining.as_millis().min(i32::MAX as u128)).unwrap_or(1000);
        let mut pfd = libc::pollfd {
            fd: raw_fd,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: `pfd` references `raw_fd` owned by `file` in this scope.
        let rc = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
        if rc < 0 {
            if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return MimeReadResult::Unavailable;
        }
        if rc == 0 {
            return MimeReadResult::Unavailable;
        }

        match file.read(&mut buf) {
            Ok(0) => return MimeReadResult::Data(out),
            Ok(n) => {
                if out.len().saturating_add(n) > max_bytes {
                    warn!("Wayland clipboard payload exceeded {max_bytes} bytes; aborting read");
                    return MimeReadResult::Oversized;
                }
                out.extend_from_slice(&buf[..n]);
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return MimeReadResult::Unavailable,
        }
    }
}

/// Sets `O_NONBLOCK` on a file descriptor so writes never block indefinitely in the kernel
/// when a requesting Wayland client hands over a blocking pipe and stops draining it.
fn set_fd_nonblocking(raw_fd: RawFd) -> bool {
    // SAFETY: `raw_fd` is a valid open file descriptor owned by the caller.
    unsafe {
        let flags = libc::fcntl(raw_fd, libc::F_GETFL);
        if flags < 0 {
            return false;
        }
        if (flags & libc::O_NONBLOCK) != 0 {
            return true;
        }
        libc::fcntl(raw_fd, libc::F_SETFL, flags | libc::O_NONBLOCK) == 0
    }
}

/// Writes `data` completely to `fd`, forcing `O_NONBLOCK` on blocking peer pipes and polling
/// for `POLLOUT` whenever the kernel pipe buffer fills (`WouldBlock`).
fn write_fd_with_timeout(fd: OwnedFd, data: &[u8], stall_timeout: Duration) -> bool {
    let raw_fd = fd.as_raw_fd();
    let _ = set_fd_nonblocking(raw_fd);
    let mut file = std::fs::File::from(fd);
    let mut written = 0usize;
    let mut deadline = Instant::now() + stall_timeout;

    while written < data.len() {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return false;
        };
        match file.write(&data[written..]) {
            Ok(0) => return false,
            Ok(n) => {
                written += n;
                deadline = Instant::now() + stall_timeout;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                let timeout_ms =
                    i32::try_from(remaining.as_millis().min(i32::MAX as u128)).unwrap_or(1000);
                let mut pfd = libc::pollfd {
                    fd: raw_fd,
                    events: libc::POLLOUT,
                    revents: 0,
                };
                // SAFETY: `pfd` references `raw_fd` owned by `file` in this scope.
                let rc = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
                if rc < 0 {
                    if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                        continue;
                    }
                    return false;
                }
                if rc == 0 {
                    return false;
                }
                if (pfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL)) != 0 {
                    return false;
                }
            }
            Err(_) => return false,
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linux::mime::CROSSPASTE_ORIGIN_MIME;

    fn mimes(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    fn with_token(items: &[&str], token: &str) -> Vec<String> {
        let mut out = mimes(items);
        out.push(token.to_owned());
        out
    }

    #[test]
    fn consecutive_writes_echo_in_fifo_order_without_spurious_capture() {
        let mut tracker: SelectionEchoTracker<u32> = SelectionEchoTracker::default();
        let text_mimes = mimes(&["text/plain;charset=utf-8", "UTF8_STRING", "text/plain"]);
        let image_mimes = mimes(&["image/png"]);
        let tok1 = make_echo_token_mime(1);
        let tok2 = make_echo_token_mime(2);

        // Two rapid writes land before either compositor echo arrives.
        tracker.record_own_write(1, tok1.clone(), &text_mimes, false, 1, 1);
        tracker.record_own_write(2, tok2.clone(), &image_mimes, false, 2, 2);
        assert_eq!(tracker.pending_own_echoes.len(), 2);
        assert_eq!(
            tracker.resolve_read_target(2),
            ReadMimeTarget::InlineOwn(&2)
        );
        assert_eq!(tracker.resolve_read_target(1), ReadMimeTarget::Unavailable);

        // First echo (source 1) arrives with text MIMEs + tok1 — must match source 1 instead of
        // failing against source 2's image MIMEs.
        assert_eq!(
            tracker.on_selection_offer(&with_token(
                &["text/plain;charset=utf-8", "UTF8_STRING", "text/plain"],
                &tok1
            )),
            SelectionEchoOutcome::OwnEcho {
                source_id: 1,
                write_change_count: 1,
                needs_meta_resync: false,
            }
        );
        assert_eq!(tracker.pending_own_echoes.len(), 1);
        assert_eq!(
            tracker.resolve_read_target(2),
            ReadMimeTarget::InlineOwn(&2)
        );

        // Source 1 is cancelled by the compositor after source 2 replaces it.
        assert!(!tracker.on_source_cancelled(&1));
        assert_eq!(tracker.pending_own_echoes.len(), 1);
        assert_eq!(tracker.current_own_source_id, Some(2));
        assert_eq!(
            tracker.resolve_read_target(2),
            ReadMimeTarget::InlineOwn(&2)
        );

        // Second echo (source 2) arrives and drains the queue cleanly.
        assert_eq!(
            tracker.on_selection_offer(&with_token(&["image/png"], &tok2)),
            SelectionEchoOutcome::OwnEcho {
                source_id: 2,
                write_change_count: 2,
                needs_meta_resync: false,
            }
        );
        assert!(tracker.pending_own_echoes.is_empty());
        assert_eq!(
            tracker.resolve_read_target(2),
            ReadMimeTarget::InlineOwn(&2)
        );
    }

    #[test]
    fn external_offer_with_matching_public_mimes_never_drains_pending_own_echoes() {
        let mut tracker: SelectionEchoTracker<u32> = SelectionEchoTracker::default();
        let text_mimes = mimes(&["text/plain;charset=utf-8"]);
        let png_mimes = mimes(&["image/png"]);
        let tok1 = make_echo_token_mime(1);
        let tok2 = make_echo_token_mime(2);

        // Two consecutive `local_only = false` writes (text then PNG) execute while an external
        // PNG selection from another app is already queued on the Wayland socket.
        tracker.record_own_write(1, tok1.clone(), &text_mimes, false, 1, 1);
        tracker.record_own_write(2, tok2.clone(), &png_mimes, false, 2, 2);

        // The external PNG offer lacks our per-write echo token, so it MUST be treated as an
        // external selection and MUST NOT drain `pending_own_echoes`.
        assert_eq!(
            tracker.on_selection_offer(&png_mimes),
            SelectionEchoOutcome::External
        );
        tracker.set_external_selection(77, 3);
        assert_eq!(tracker.pending_own_echoes.len(), 2);
        assert_eq!(
            tracker.resolve_read_target(3),
            ReadMimeTarget::ExternalOffer(&77)
        );

        // Both real echoes arrive afterward and are still recognized as our own writes.
        assert_eq!(
            tracker.on_selection_offer(&with_token(&["text/plain;charset=utf-8"], &tok1)),
            SelectionEchoOutcome::OwnEcho {
                source_id: 1,
                write_change_count: 1,
                needs_meta_resync: false,
            }
        );
        assert_eq!(tracker.resolve_read_target(3), ReadMimeTarget::Unavailable);

        assert_eq!(
            tracker.on_selection_offer(&with_token(&["image/png"], &tok2)),
            SelectionEchoOutcome::OwnEcho {
                source_id: 2,
                write_change_count: 2,
                needs_meta_resync: true,
            }
        );
        assert!(tracker.pending_own_echoes.is_empty());
        tracker.confirm_active_own_source(2, 4);
        assert_eq!(
            tracker.resolve_read_target(4),
            ReadMimeTarget::InlineOwn(&2)
        );
    }

    #[test]
    fn consecutive_writes_with_identical_mimes_consume_fifo_one_by_one() {
        let mut tracker: SelectionEchoTracker<u32> = SelectionEchoTracker::default();
        let text_mimes = mimes(&["text/plain;charset=utf-8", "text/plain"]);
        let tok1 = make_echo_token_mime(1);
        let tok2 = make_echo_token_mime(2);

        tracker.record_own_write(1, tok1.clone(), &text_mimes, false, 1, 1);
        tracker.record_own_write(2, tok2.clone(), &text_mimes, false, 2, 2);

        assert_eq!(
            tracker.on_selection_offer(&with_token(
                &["text/plain;charset=utf-8", "text/plain"],
                &tok1
            )),
            SelectionEchoOutcome::OwnEcho {
                source_id: 1,
                write_change_count: 1,
                needs_meta_resync: false,
            }
        );
        assert_eq!(
            tracker.on_selection_offer(&with_token(
                &["text/plain;charset=utf-8", "text/plain"],
                &tok2
            )),
            SelectionEchoOutcome::OwnEcho {
                source_id: 2,
                write_change_count: 2,
                needs_meta_resync: false,
            }
        );
        assert!(tracker.pending_own_echoes.is_empty());

        // Subsequent external copy with the exact same MIMEs must not be swallowed as an echo.
        assert_eq!(
            tracker.on_selection_offer(&text_mimes),
            SelectionEchoOutcome::External
        );
    }

    #[test]
    fn coalesced_first_echo_drains_superseded_entries_and_respects_local_only() {
        let mut tracker: SelectionEchoTracker<u32> = SelectionEchoTracker::default();
        let plain = mimes(&["text/plain;charset=utf-8"]);
        let html_and_plain = mimes(&["text/html", "text/plain;charset=utf-8"]);
        let tok1 = make_echo_token_mime(1);
        let tok2 = make_echo_token_mime(2);

        tracker.record_own_write(1, tok1, &plain, false, 1, 1);
        tracker.record_own_write(2, tok2.clone(), &html_and_plain, false, 2, 2);

        // Compositor coalesced source 1 and only emitted source 2's selection offer (carrying tok2).
        // Token matching picks source 2 directly and drains both entries.
        assert_eq!(
            tracker.on_selection_offer(&with_token(
                &["text/html", "text/plain;charset=utf-8"],
                &tok2
            )),
            SelectionEchoOutcome::OwnEcho {
                source_id: 2,
                write_change_count: 2,
                needs_meta_resync: false,
            }
        );
        assert!(tracker.pending_own_echoes.is_empty());

        // A `local_only = false` write followed by a `local_only = true` write with the same base
        // MIME: even if a bridge stripped echo tokens while keeping `CROSSPASTE_ORIGIN_MIME`,
        // fallback matching must pick source 4 rather than source 3.
        let local_plain = mimes(&["text/plain;charset=utf-8", CROSSPASTE_ORIGIN_MIME]);
        tracker.record_own_write(3, make_echo_token_mime(3), &plain, false, 3, 3);
        tracker.record_own_write(4, make_echo_token_mime(4), &local_plain, true, 4, 4);

        assert_eq!(
            tracker.on_selection_offer(&local_plain),
            SelectionEchoOutcome::OwnEcho {
                source_id: 4,
                write_change_count: 4,
                needs_meta_resync: false,
            }
        );
        assert!(tracker.pending_own_echoes.is_empty());
    }

    #[test]
    fn cancelled_source_is_removed_from_queue_without_clobbering_newer_write() {
        let mut tracker: SelectionEchoTracker<u32> = SelectionEchoTracker::default();
        let text_mimes = mimes(&["text/plain;charset=utf-8"]);
        let image_mimes = mimes(&["image/png"]);
        let tok1 = make_echo_token_mime(1);
        let tok2 = make_echo_token_mime(2);

        tracker.record_own_write(1, tok1, &text_mimes, false, 1, 1);
        tracker.record_own_write(2, tok2.clone(), &image_mimes, false, 2, 2);

        // Compositor cancels source 1 before emitting any echo for it.
        assert!(!tracker.on_source_cancelled(&1));
        assert_eq!(tracker.pending_own_echoes.len(), 1);
        assert_eq!(tracker.pending_own_echoes[0].source_id, 2);
        assert_eq!(tracker.current_own_source_id, Some(2));
        assert_eq!(
            tracker.resolve_read_target(2),
            ReadMimeTarget::InlineOwn(&2)
        );

        // Source 2's echo still matches cleanly.
        assert_eq!(
            tracker.on_selection_offer(&with_token(&["image/png"], &tok2)),
            SelectionEchoOutcome::OwnEcho {
                source_id: 2,
                write_change_count: 2,
                needs_meta_resync: false,
            }
        );
        assert!(tracker.pending_own_echoes.is_empty());

        // Once source 2 itself is cancelled, inline read-back must immediately stop and report
        // that the active own source was cleared.
        assert!(tracker.on_source_cancelled(&2));
        assert_eq!(tracker.current_own_source_id, None);
        assert_eq!(tracker.resolve_read_target(2), ReadMimeTarget::Unavailable);
    }

    #[test]
    fn inline_read_back_never_serves_source_2_data_for_source_1_or_external_selection() {
        let mut tracker: SelectionEchoTracker<u32> = SelectionEchoTracker::default();
        let source_1_mimes = mimes(&["text/plain;charset=utf-8"]);
        let source_2_mimes = mimes(&["text/html", "text/plain;charset=utf-8"]);
        let tok1 = make_echo_token_mime(1);
        let tok2 = make_echo_token_mime(2);

        tracker.record_own_write(1, tok1.clone(), &source_1_mimes, false, 1, 1);
        tracker.record_own_write(2, tok2, &source_2_mimes, false, 2, 2);

        // Suppose source 1 was cancelled before a selection offer carrying source 1's MIME
        // arrives (or an external offer with `text/plain` arrives while source 2 is still alive).
        assert!(!tracker.on_source_cancelled(&1));
        assert_eq!(tracker.current_own_source_id, Some(2));

        assert_eq!(
            tracker.on_selection_offer(&with_token(&["text/plain;charset=utf-8"], &tok1)),
            SelectionEchoOutcome::External
        );
        tracker.set_external_selection(99, 3);

        // Even though `current_own_source_id` is still `Some(2)` and source 2 offers `text/plain`,
        // `resolve_read_target` must route to offer 99 via pipe — never inline source 2 data.
        assert_eq!(
            tracker.resolve_read_target(3),
            ReadMimeTarget::ExternalOffer(&99)
        );
        assert_eq!(tracker.resolve_read_target(2), ReadMimeTarget::Unavailable);

        // Clearing the selection while source 2 is still alive also disables inline read-back.
        assert!(!tracker.on_selection_cleared_event());
        assert_eq!(tracker.current_own_source_id, Some(2));
        assert_eq!(tracker.resolve_read_target(3), ReadMimeTarget::Unavailable);
        assert_eq!(tracker.resolve_read_target(2), ReadMimeTarget::Unavailable);
    }

    #[test]
    fn intervening_external_selection_invalidates_offer_on_echo_and_resyncs_on_current_echo() {
        let mut tracker: SelectionEchoTracker<u32> = SelectionEchoTracker::default();
        let source_1_mimes = mimes(&["text/plain;charset=utf-8"]);
        let source_2_mimes = mimes(&["image/png"]);
        let external_mimes = mimes(&["application/pdf"]);
        let tok1 = make_echo_token_mime(1);
        let tok2 = make_echo_token_mime(2);

        tracker.record_own_write(1, tok1.clone(), &source_1_mimes, false, 1, 1);
        tracker.record_own_write(2, tok2.clone(), &source_2_mimes, false, 2, 2);

        // An external selection already in flight from the compositor arrives before our echoes.
        assert_eq!(
            tracker.on_selection_offer(&external_mimes),
            SelectionEchoOutcome::External
        );
        tracker.set_external_selection(50, 3);
        assert_eq!(
            tracker.resolve_read_target(3),
            ReadMimeTarget::ExternalOffer(&50)
        );

        // Superseded own echo (source 1) replaces external offer 50 on the compositor; stale
        // reads at change_count 3 must not read from source 1's offer as if it were offer 50.
        assert_eq!(
            tracker.on_selection_offer(&with_token(&["text/plain;charset=utf-8"], &tok1)),
            SelectionEchoOutcome::OwnEcho {
                source_id: 1,
                write_change_count: 1,
                needs_meta_resync: false,
            }
        );
        assert_eq!(tracker.resolve_read_target(3), ReadMimeTarget::Unavailable);

        // Current own echo (source 2) arrives and requests a metadata resync to restore inline
        // read-back under a fresh change_count while preserving `write_change_count == 2`.
        assert_eq!(
            tracker.on_selection_offer(&with_token(&["image/png"], &tok2)),
            SelectionEchoOutcome::OwnEcho {
                source_id: 2,
                write_change_count: 2,
                needs_meta_resync: true,
            }
        );
        tracker.confirm_active_own_source(2, 4);
        assert_eq!(tracker.resolve_read_target(3), ReadMimeTarget::Unavailable);
        assert_eq!(
            tracker.resolve_read_target(4),
            ReadMimeTarget::InlineOwn(&2)
        );
    }

    #[test]
    fn pending_echo_queue_is_bounded_and_evicts_oldest_entries() {
        let mut tracker: SelectionEchoTracker<u32> = SelectionEchoTracker::default();
        let total_writes = (MAX_PENDING_OWN_ECHOES + 5) as u32;

        for id in 1..=total_writes {
            let mime = mimes(&[&format!("application/x-test-{id}")]);
            tracker.record_own_write(
                id,
                make_echo_token_mime(u64::from(id)),
                &mime,
                false,
                i64::from(id),
                u64::from(id),
            );
        }

        assert_eq!(tracker.pending_own_echoes.len(), MAX_PENDING_OWN_ECHOES);
        assert_eq!(tracker.pending_own_echoes.front().unwrap().source_id, 6);
        assert_eq!(
            tracker.pending_own_echoes.back().unwrap().source_id,
            total_writes
        );

        // Evicted oldest entry no longer matches as a pending echo (even with its echo token).
        let oldest_echo = with_token(&["application/x-test-1"], &make_echo_token_mime(1));
        assert_eq!(
            tracker.on_selection_offer(&oldest_echo),
            SelectionEchoOutcome::External
        );

        // Newest entry still matches and drains all remaining superseded entries.
        let newest_echo = with_token(
            &[&format!("application/x-test-{total_writes}")],
            &make_echo_token_mime(u64::from(total_writes)),
        );
        assert_eq!(
            tracker.on_selection_offer(&newest_echo),
            SelectionEchoOutcome::OwnEcho {
                source_id: total_writes,
                write_change_count: i64::from(total_writes),
                needs_meta_resync: true,
            }
        );
        assert!(tracker.pending_own_echoes.is_empty());
    }

    #[test]
    fn local_only_echo_falls_back_to_origin_marker_when_compositor_rewrites_mimes() {
        let mut tracker: SelectionEchoTracker<u32> = SelectionEchoTracker::default();
        let written = mimes(&[
            "text/plain;charset=utf-8",
            "UTF8_STRING",
            CROSSPASTE_ORIGIN_MIME,
        ]);
        tracker.record_own_write(1, make_echo_token_mime(1), &written, true, 1, 1);

        // Compositor/bridge dropped `UTF8_STRING` and our echo token, but preserved
        // CrossPaste's origin marker.
        let echoed = mimes(&["text/plain", CROSSPASTE_ORIGIN_MIME]);
        assert_eq!(
            tracker.on_selection_offer(&echoed),
            SelectionEchoOutcome::OwnEcho {
                source_id: 1,
                write_change_count: 1,
                needs_meta_resync: false,
            }
        );
        assert!(tracker.pending_own_echoes.is_empty());

        // Stale cancelled `local_only` offer carrying its own echo token must NOT consume a
        // newer still-pending `local_only` write via fallback.
        let tok2 = make_echo_token_mime(2);
        let tok3 = make_echo_token_mime(3);
        tracker.record_own_write(2, tok2.clone(), &written, true, 2, 2);
        tracker.record_own_write(3, tok3.clone(), &written, true, 3, 3);
        assert!(!tracker.on_source_cancelled(&2));

        assert_eq!(
            tracker.on_selection_offer(&with_token(
                &["text/plain;charset=utf-8", CROSSPASTE_ORIGIN_MIME],
                &tok2
            )),
            SelectionEchoOutcome::External
        );
        assert_eq!(tracker.pending_own_echoes.len(), 1);
        assert_eq!(
            tracker.on_selection_offer(&with_token(
                &["text/plain;charset=utf-8", CROSSPASTE_ORIGIN_MIME],
                &tok3
            )),
            SelectionEchoOutcome::OwnEcho {
                source_id: 3,
                write_change_count: 3,
                needs_meta_resync: true,
            }
        );
        assert!(tracker.pending_own_echoes.is_empty());
    }

    #[test]
    fn write_fd_with_timeout_transfers_large_payload_over_nonblocking_pipe() {
        let (read_fd, write_fd) = create_nonblocking_pipe().unwrap();
        let payload: Vec<u8> = (0..(2 * 1024 * 1024)).map(|i| (i % 251) as u8).collect();
        let expected = payload.clone();

        let writer = thread::spawn(move || {
            write_fd_with_timeout(write_fd, &payload, Duration::from_secs(5))
        });

        let received = match read_fd_with_timeout(read_fd, Duration::from_secs(5), 4 * 1024 * 1024)
        {
            MimeReadResult::Data(bytes) => bytes,
            other => panic!("reader should receive complete payload, got {other:?}"),
        };
        assert!(writer.join().unwrap());
        assert_eq!(received.len(), expected.len());
        assert_eq!(received, expected);
    }

    #[test]
    fn read_fd_with_timeout_reports_oversized_distinctly_from_unavailable() {
        let (read_fd, write_fd) = create_nonblocking_pipe().unwrap();
        let payload = vec![0xABu8; 64];
        let writer = thread::spawn(move || {
            let _ = write_fd_with_timeout(write_fd, &payload, Duration::from_secs(2));
        });
        assert_eq!(
            read_fd_with_timeout(read_fd, Duration::from_secs(2), 32),
            MimeReadResult::Oversized
        );
        let _ = writer.join();

        let (read_fd, write_fd) = create_nonblocking_pipe().unwrap();
        let exact = vec![0xCDu8; 32];
        let expected = exact.clone();
        let writer =
            thread::spawn(move || write_fd_with_timeout(write_fd, &exact, Duration::from_secs(2)));
        assert_eq!(
            read_fd_with_timeout(read_fd, Duration::from_secs(2), 32),
            MimeReadResult::Data(expected)
        );
        assert!(writer.join().unwrap());
    }

    #[test]
    fn write_fd_with_timeout_stops_promptly_when_reader_closes() {
        let (read_fd, write_fd) = create_nonblocking_pipe().unwrap();
        drop(read_fd);

        let payload = vec![0x42u8; 512 * 1024];
        assert!(!write_fd_with_timeout(
            write_fd,
            &payload,
            Duration::from_secs(2)
        ));
    }

    #[test]
    fn write_fd_with_timeout_aborts_stalled_blocking_pipe_within_timeout() {
        let mut fds = [-1; 2];
        // Create a blocking pipe (the default for requesting Wayland clients).
        // SAFETY: `fds` is a valid 2-element buffer for `pipe`.
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        // SAFETY: `pipe` succeeded and returned two live fds.
        let _read_fd = unsafe { OwnedFd::from_raw_fd(fds[0]) };
        let write_fd = unsafe { OwnedFd::from_raw_fd(fds[1]) };

        // Exceed Linux's default 64 KiB pipe buffer while leaving `_read_fd` open and unread.
        let payload = vec![0x5Au8; 512 * 1024];
        let started = Instant::now();
        assert!(!write_fd_with_timeout(
            write_fd,
            &payload,
            Duration::from_millis(150)
        ));
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "blocking pipe write stalled past timeout: {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn write_then_clear_before_write_echo_never_resurrects_cleared_selection() {
        let mut tracker: SelectionEchoTracker<u32> = SelectionEchoTracker::default();
        let text_mimes = mimes(&["text/plain;charset=utf-8"]);
        let tok1 = make_echo_token_mime(1);

        // Write source 1 (seq 1), then clear (seq 2) before compositor echoes source 1.
        tracker.record_own_write(1, tok1.clone(), &text_mimes, false, 5, 1);
        tracker.record_own_clear(2);
        assert_eq!(tracker.current_own_source_id, None);
        assert_eq!(tracker.resolve_read_target(5), ReadMimeTarget::Unavailable);

        // Delayed echo of pre-clear source 1 arrives: must be ignored WITHOUT requesting
        // metadata resync and WITHOUT disarming suppression for our pending clear echo.
        assert_eq!(
            tracker.on_selection_offer(&with_token(&["text/plain;charset=utf-8"], &tok1)),
            SelectionEchoOutcome::OwnEcho {
                source_id: 1,
                write_change_count: 5,
                needs_meta_resync: false,
            }
        );

        // Compositor's matching `Selection(None)` clear echo arrives next and is suppressed.
        assert!(tracker.on_selection_cleared_event());
        // A later external clear is NOT suppressed.
        assert!(!tracker.on_selection_cleared_event());
    }

    #[test]
    fn clear_then_write_before_clear_echo_preserves_new_own_selection() {
        let mut tracker: SelectionEchoTracker<u32> = SelectionEchoTracker::default();
        let text_mimes = mimes(&["text/plain;charset=utf-8"]);
        let tok2 = make_echo_token_mime(2);

        // Clear (seq 1), then write source 2 (seq 2) before compositor echoes `Selection(None)`.
        tracker.record_own_clear(1);
        tracker.record_own_write(2, tok2.clone(), &text_mimes, false, 7, 2);

        // Delayed `Selection(None)` from our own clear arrives: must be suppressed and must NOT
        // wipe `active_selection` for source 2.
        assert!(tracker.on_selection_cleared_event());
        assert_eq!(
            tracker.resolve_read_target(7),
            ReadMimeTarget::InlineOwn(&2)
        );

        // Source 2's echo arrives cleanly without requiring resync.
        assert_eq!(
            tracker.on_selection_offer(&with_token(&["text/plain;charset=utf-8"], &tok2)),
            SelectionEchoOutcome::OwnEcho {
                source_id: 2,
                write_change_count: 7,
                needs_meta_resync: false,
            }
        );
        assert_eq!(
            tracker.resolve_read_target(7),
            ReadMimeTarget::InlineOwn(&2)
        );

        // Also verify coalesced clear: Clear (seq 3) -> Write source 3 (seq 4), compositor skips
        // `Selection(None)` and emits source 3 directly -> later external `Selection(None)` is not suppressed.
        let tok3 = make_echo_token_mime(4);
        tracker.record_own_clear(3);
        tracker.record_own_write(3, tok3.clone(), &text_mimes, false, 9, 4);
        assert_eq!(
            tracker.on_selection_offer(&with_token(&["text/plain;charset=utf-8"], &tok3)),
            SelectionEchoOutcome::OwnEcho {
                source_id: 3,
                write_change_count: 9,
                needs_meta_resync: false,
            }
        );
        assert!(!tracker.on_selection_cleared_event());
    }
}
