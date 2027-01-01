//! Native X11 clipboard backend via pure-Rust `x11rb` (`XFixes` + ICCCM).
//!
//! - Watches `CLIPBOARD` ownership changes via `XFixesSelectSelectionInput` (`SET_SELECTION_OWNER`).
//! - Serves CrossPaste's own clipboard writes from a dedicated background event thread handling
//!   `SelectionRequest` (`TARGETS`, `TIMESTAMP`, `MULTIPLE`, direct property writes, and outgoing
//!   `INCR` transfers for large payloads such as screenshots).
//! - Reads external clipboard targets and payloads on a separate short-lived connection (matching
//!   Kotlin `X11ClipboardReader`), including XWayland readiness probing on `TARGETS` and incoming
//!   `INCR` transfer assembly up to 64 MiB.

use std::collections::{HashMap, VecDeque};
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use tracing::{debug, info, warn};
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::Event;
use x11rb::protocol::xfixes::{ConnectionExt as XfixesExt, SelectionEventMask};
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ConnectionExt, CreateWindowAux, EventMask, PropMode, Property,
    SELECTION_NOTIFY_EVENT, SelectionNotifyEvent, SelectionRequestEvent, Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as WrapperExt;

use crate::pasteboard::{
    ClearClipboardOutcome, PasteboardChange, PasteboardContents, PasteboardReadOptions,
    PasteboardSnapshot, RemoteSource,
};

use super::active_app::{ActiveAppResolver, LinuxActiveApp};
use super::mime::{
    MimeReadResult, build_contents_from_reader_with_options, build_mime_payloads, is_concealed,
    is_from_crosspaste,
};
use super::wayland::{create_nonblocking_pipe, drain_pipe, wake_pipe};

const CMD_TIMEOUT: Duration = Duration::from_secs(2);
/// Readiness timeout for X11/XWayland `TARGETS` probing, matching Kotlin `CLIPBOARD_READY_TIMEOUT_MS`.
const TARGETS_PROBE_TIMEOUT: Duration = Duration::from_millis(2000);
const PROBE_NOTIFY_TIMEOUT: Duration = Duration::from_millis(200);
const PROBE_RETRY_INTERVAL: Duration = Duration::from_millis(20);
const SELECTION_NOTIFY_TIMEOUT: Duration = Duration::from_millis(1000);
const INCR_CHUNK_TIMEOUT: Duration = Duration::from_secs(2);
/// Fallback chunk size for outgoing `INCR` transfers (256 KiB).
const OUTGOING_INCR_CHUNK_BYTES: usize = 256 * 1024;
/// Fallback polling interval when the XFixes extension is unavailable.
const NO_XFIXES_POLL_INTERVAL: Duration = Duration::from_millis(300);
/// Maximum time spent waiting for a `PropertyNotify` server timestamp during selection writes.
const SERVER_TIMESTAMP_TIMEOUT: Duration = Duration::from_millis(150);

/// Maximum number of in-flight `ClearSelection` XFixes echo timestamps retained in FIFO order.
const MAX_PENDING_X11_CLEAR_ECHOES: usize = 32;

/// Tracks X server timestamps of our own `SetSelectionOwner(NONE, CLIPBOARD, ts)` calls so both
/// asynchronous `XFixesSelectionNotify(owner == NONE)` and core `SelectionClear` echoes (sent by
/// the X server when we previously owned `CLIPBOARD`) are suppressed even when a subsequent
/// `WriteSelection` runs before those echoes arrive on the X11 socket.
#[derive(Debug, Default)]
struct X11ClearEchoTracker {
    pending_xfixes_timestamps: VecDeque<u32>,
    pending_selection_clear_timestamps: VecDeque<u32>,
}

impl X11ClearEchoTracker {
    fn record_own_clear(
        &mut self,
        server_timestamp: u32,
        expect_xfixes: bool,
        expect_selection_clear: bool,
    ) {
        if server_timestamp == x11rb::CURRENT_TIME {
            return;
        }
        if expect_xfixes {
            if self.pending_xfixes_timestamps.len() >= MAX_PENDING_X11_CLEAR_ECHOES {
                self.pending_xfixes_timestamps.pop_front();
            }
            self.pending_xfixes_timestamps.push_back(server_timestamp);
        }
        if expect_selection_clear {
            if self.pending_selection_clear_timestamps.len() >= MAX_PENDING_X11_CLEAR_ECHOES {
                self.pending_selection_clear_timestamps.pop_front();
            }
            self.pending_selection_clear_timestamps
                .push_back(server_timestamp);
        }
    }

    fn is_pending_xfixes_clear(&self, owner: Window, selection_timestamp: u32) -> bool {
        owner == x11rb::NONE
            && self
                .pending_xfixes_timestamps
                .contains(&selection_timestamp)
    }

    fn is_pending_selection_clear(&self, clear_time: u32) -> bool {
        clear_time != x11rb::CURRENT_TIME
            && self
                .pending_selection_clear_timestamps
                .contains(&clear_time)
    }

    fn consume_xfixes_clear_echo(&mut self, owner: Window, selection_timestamp: u32) -> bool {
        if owner != x11rb::NONE {
            return false;
        }
        let Some(idx) = self
            .pending_xfixes_timestamps
            .iter()
            .position(|&ts| ts == selection_timestamp)
        else {
            return false;
        };
        self.pending_xfixes_timestamps.drain(..=idx);
        true
    }

    fn consume_selection_clear_echo(&mut self, clear_time: u32) -> bool {
        if clear_time == x11rb::CURRENT_TIME {
            return false;
        }
        let Some(idx) = self
            .pending_selection_clear_timestamps
            .iter()
            .position(|&ts| ts == clear_time)
        else {
            return false;
        };
        self.pending_selection_clear_timestamps.drain(..=idx);
        true
    }

    /// Evaluates an incoming core `SelectionClear` event against our own pending clear echoes and
    /// current `ownership_timestamp`. Returns `true` only when the event actually revokes our
    /// current ownership (and should clear `owned_by_atom`/`owned_order` and `own_written`).
    fn should_apply_selection_clear(
        &mut self,
        clear_time: u32,
        current_ownership_timestamp: u32,
    ) -> bool {
        if self.consume_selection_clear_echo(clear_time) {
            return false;
        }
        if clear_time != x11rb::CURRENT_TIME
            && current_ownership_timestamp != x11rb::CURRENT_TIME
            && (clear_time.wrapping_sub(current_ownership_timestamp) as i32) < 0
        {
            return false;
        }
        true
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SelectionIdentity {
    owner: Window,
    timestamp: Option<u32>,
}

/// Returns whether the X11 selection identity remained unchanged across a clipboard read.
///
/// Rejects owner changes, cleared selections (`owner == 0`), and same-owner `TIMESTAMP` updates
/// (when the owner advertised and answered `TIMESTAMP` before the read).
fn selection_identity_unchanged(before: SelectionIdentity, after: SelectionIdentity) -> bool {
    if before.owner == 0 || after.owner != before.owner {
        return false;
    }
    if before.timestamp.is_some() && after.timestamp != before.timestamp {
        return false;
    }
    true
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TargetsProbeResult {
    /// Owner answered `TARGETS` with this exact list of advertised target names.
    Ready { owner: Window, targets: Vec<String> },
    /// `CLIPBOARD` currently has no selection owner (`owner == 0`).
    NoOwner,
    /// `CLIPBOARD` had an owner (or display query failed), but `TARGETS` could not be read before
    /// the deadline.
    Unavailable,
}

#[derive(Debug, Clone, Default)]
struct X11SnapshotMeta {
    change_count: i64,
    own_written: bool,
    own_local_only: bool,
    active_app: Option<LinuxActiveApp>,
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

pub(crate) struct X11SubscriptionGuard {
    id: u64,
    registry: Arc<SubscriberRegistry>,
}

impl Drop for X11SubscriptionGuard {
    fn drop(&mut self) {
        self.registry.remove(self.id);
    }
}

type MimePayloads = Vec<(String, Vec<u8>)>;
type SharedMimePayloads = Vec<(String, Arc<Vec<u8>>)>;

enum Command {
    WriteSelection {
        payloads: MimePayloads,
        local_only: bool,
        reply: mpsc::SyncSender<Option<i64>>,
    },
    ClearSelection {
        expected_change_count: i64,
        reply: mpsc::SyncSender<ClearClipboardOutcome>,
    },
    ReadOwnPayloads {
        reply: mpsc::SyncSender<Option<SharedMimePayloads>>,
    },
    Shutdown,
}

struct X11Atoms {
    clipboard: Atom,
    targets: Atom,
    multiple: Atom,
    timestamp: Atom,
    incr: Atom,
    atom_pair: Atom,
    server_timestamp_prop: Atom,
}

impl X11Atoms {
    fn intern(conn: &RustConnection) -> Option<Self> {
        let clipboard = intern_atom(conn, "CLIPBOARD")?;
        let targets = intern_atom(conn, "TARGETS")?;
        let multiple = intern_atom(conn, "MULTIPLE")?;
        let timestamp = intern_atom(conn, "TIMESTAMP")?;
        let incr = intern_atom(conn, "INCR")?;
        let atom_pair = intern_atom(conn, "ATOM_PAIR")?;
        let server_timestamp_prop = intern_atom(conn, "CROSSPASTE_SERVER_TIMESTAMP")?;
        Some(Self {
            clipboard,
            targets,
            multiple,
            timestamp,
            incr,
            atom_pair,
            server_timestamp_prop,
        })
    }
}

struct OutgoingIncr {
    target: Atom,
    data: Arc<Vec<u8>>,
    offset: usize,
    chunk_size: usize,
    started_at: Instant,
}

/// Active X11 clipboard backend running a dedicated XFixes + selection-owner event thread.
pub(crate) struct X11Backend {
    owner_window: Window,
    meta: Arc<Mutex<X11SnapshotMeta>>,
    subscribers: Arc<SubscriberRegistry>,
    alive: Arc<AtomicBool>,
    cmd_tx: mpsc::Sender<Command>,
    wake_write_fd: OwnedFd,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl X11Backend {
    /// Connects to `$DISPLAY`, checks `XFixes`, creates a hidden selection-owner window, and
    /// spawns the X11 clipboard event loop. Returns `None` if no X11 display is reachable.
    pub(crate) fn try_start(active_app_resolver: Arc<ActiveAppResolver>) -> Option<Self> {
        let (conn, screen_num) = match RustConnection::connect(None) {
            Ok(pair) => pair,
            Err(e) => {
                debug!("No X11 display to connect to: {e}");
                return None;
            }
        };

        let root = conn.setup().roots.get(screen_num)?.root;
        let atoms = X11Atoms::intern(&conn)?;

        // Query XFixes extension (required for real-time selection ownership notifications).
        let xfixes_available = conn
            .xfixes_query_version(5, 0)
            .ok()
            .and_then(|c| c.reply().ok())
            .is_some();

        let owner_window = conn.generate_id().ok()?;
        conn.create_window(
            x11rb::COPY_FROM_PARENT as u8,
            owner_window,
            root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_OUTPUT,
            0,
            &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        )
        .ok()?;

        let mut xfixes_active = false;
        if xfixes_available {
            if let Err(e) = conn.xfixes_select_selection_input(
                root,
                atoms.clipboard,
                SelectionEventMask::SET_SELECTION_OWNER,
            ) {
                warn!("XFixesSelectSelectionInput failed: {e}; falling back to polling");
            } else {
                info!("X11 clipboard monitor bound via XFixes");
                xfixes_active = true;
            }
        } else {
            warn!("XFixes extension unavailable; X11 clipboard will rely on fallback polling");
        }

        // Initialize change_count to 1 if CLIPBOARD already has an owner at launch.
        let initial_owner = conn
            .get_selection_owner(atoms.clipboard)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| r.owner)
            .unwrap_or(0);
        let _ = conn.flush();

        let meta = Arc::new(Mutex::new(X11SnapshotMeta {
            change_count: i64::from(initial_owner != 0),
            own_written: false,
            own_local_only: false,
            active_app: None,
        }));
        let subscribers = Arc::new(SubscriberRegistry::default());
        let alive = Arc::new(AtomicBool::new(true));
        let (wake_read_fd, wake_write_fd) = create_nonblocking_pipe().ok()?;
        let (cmd_tx, cmd_rx) = mpsc::channel();

        let alive_for_thread = alive.clone();
        let meta_for_thread = meta.clone();
        let subs_for_thread = subscribers.clone();
        let thread = thread::Builder::new()
            .name("crosspaste-x11-clipboard".into())
            .spawn(move || {
                run_x11_loop(
                    conn,
                    owner_window,
                    atoms,
                    xfixes_active,
                    initial_owner,
                    meta_for_thread,
                    subs_for_thread,
                    active_app_resolver,
                    cmd_rx,
                    wake_read_fd,
                );
                alive_for_thread.store(false, Ordering::Release);
            })
            .ok()?;

        Some(Self {
            owner_window,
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

    pub(crate) fn change(&self, known: i64) -> PasteboardChange {
        let (change_count, own_written, own_local_only) = {
            let guard = self.meta.lock().unwrap_or_else(|e| e.into_inner());
            (guard.change_count, guard.own_written, guard.own_local_only)
        };
        if change_count == known {
            return PasteboardChange {
                change_count,
                remote: RemoteSource::Local,
                from_crosspaste: false,
                concealed: false,
                types: Vec::new(),
            };
        }
        if own_written {
            return PasteboardChange {
                change_count,
                remote: RemoteSource::Local,
                from_crosspaste: own_local_only,
                concealed: false,
                types: Vec::new(),
            };
        }

        match probe_clipboard_targets(TARGETS_PROBE_TIMEOUT) {
            TargetsProbeResult::Ready { targets, .. } => {
                let from_crosspaste = is_from_crosspaste(&targets);
                let concealed = is_concealed(&targets);
                PasteboardChange {
                    change_count,
                    remote: RemoteSource::Local,
                    from_crosspaste,
                    concealed,
                    types: targets,
                }
            }
            TargetsProbeResult::NoOwner => PasteboardChange {
                change_count,
                remote: RemoteSource::Local,
                from_crosspaste: false,
                concealed: false,
                types: Vec::new(),
            },
            TargetsProbeResult::Unavailable => {
                // Fail safe: if `TARGETS` could not be inspected within the readiness window,
                // never allow uninspected content (which may carry `x-kde-passwordManagerHint`)
                // through to capture.
                warn!(
                    "X11 CLIPBOARD TARGETS probe timed out at change_count={change_count}; \
                     skipping capture to avoid bypassing privacy hints"
                );
                PasteboardChange {
                    change_count,
                    remote: RemoteSource::Local,
                    from_crosspaste: false,
                    concealed: true,
                    types: Vec::new(),
                }
            }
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

        // If we are the current CLIPBOARD owner, read directly from our in-memory payloads to
        // avoid unnecessary X11 round trips.
        if let Some(own_payloads) = self.read_own_payloads() {
            let mimes: Vec<String> = own_payloads.iter().map(|(m, _)| m.clone()).collect();
            let map: HashMap<&str, &Arc<Vec<u8>>> =
                own_payloads.iter().map(|(m, b)| (m.as_str(), b)).collect();
            return build_contents_from_reader_with_options(&mimes, options, |mime, max_bytes| {
                match map.get(mime) {
                    Some(bytes) if bytes.len() > max_bytes => {
                        warn!(
                            mime,
                            len = bytes.len(),
                            max_bytes,
                            "X11 own clipboard payload exceeded read limit; skipping"
                        );
                        MimeReadResult::Oversized
                    }
                    Some(bytes) => MimeReadResult::Data(bytes.as_ref().clone()),
                    None => MimeReadResult::Unavailable,
                }
            });
        }

        let expected_change_count = self.change_count();
        let snapshot = read_external_clipboard(self.owner_window, options)?;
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
    ) -> X11SubscriptionGuard {
        let id = self.subscribers.add(on_change);
        X11SubscriptionGuard {
            id,
            registry: self.subscribers.clone(),
        }
    }

    fn read_own_payloads(&self) -> Option<SharedMimePayloads> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.send_command(Command::ReadOwnPayloads { reply: reply_tx })?;
        reply_rx.recv_timeout(CMD_TIMEOUT).ok().flatten()
    }

    fn send_command(&self, cmd: Command) -> Option<()> {
        self.cmd_tx.send(cmd).ok()?;
        wake_pipe(&self.wake_write_fd);
        Some(())
    }
}

impl Drop for X11Backend {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(Command::Shutdown);
        wake_pipe(&self.wake_write_fd);
        if let Some(handle) = self.thread.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = handle.join();
        }
    }
}

// ---- X11 Event Loop (Selection Owner + XFixes Listener) ----

#[allow(clippy::too_many_arguments)]
fn run_x11_loop(
    conn: RustConnection,
    owner_window: Window,
    atoms: X11Atoms,
    xfixes_active: bool,
    initial_owner: Window,
    meta: Arc<Mutex<X11SnapshotMeta>>,
    subscribers: Arc<SubscriberRegistry>,
    active_app_resolver: Arc<ActiveAppResolver>,
    cmd_rx: mpsc::Receiver<Command>,
    wake_read_fd: OwnedFd,
) {
    let mut owned_by_atom: HashMap<Atom, Arc<Vec<u8>>> = HashMap::new();
    let mut owned_order: Vec<(String, Atom, Arc<Vec<u8>>)> = Vec::new();
    let mut ownership_timestamp: u32 = x11rb::CURRENT_TIME;
    let mut outgoing_incrs: HashMap<(Window, Atom), OutgoingIncr> = HashMap::new();
    let mut deferred_events: VecDeque<Event> = VecDeque::new();
    let mut last_polled_identity = if xfixes_active {
        None
    } else {
        Some(SelectionIdentity {
            owner: initial_owner,
            timestamp: probe_external_clipboard_timestamp(initial_owner, owner_window),
        })
    };
    let mut last_poll_at = Instant::now();
    let mut clear_echo_tracker = X11ClearEchoTracker::default();
    let x11_fd = conn.stream().as_raw_fd();
    let max_direct_bytes = conn
        .maximum_request_bytes()
        .saturating_sub(1024)
        .clamp(64 * 1024, OUTGOING_INCR_CHUNK_BYTES * 4);

    'outer: loop {
        // 1. Drain already-buffered/deferred X11 events first so older external selection changes
        //    are reflected in `meta` before processing local commands (especially ClearSelection).
        if !drain_x11_events(
            &conn,
            owner_window,
            &atoms,
            &meta,
            &subscribers,
            &active_app_resolver,
            &mut owned_by_atom,
            &mut owned_order,
            ownership_timestamp,
            &mut outgoing_incrs,
            max_direct_bytes,
            &mut clear_echo_tracker,
            &mut deferred_events,
        ) {
            break 'outer;
        }

        // 2. Drain commands.
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                Command::WriteSelection {
                    payloads,
                    local_only,
                    reply,
                } => {
                    // Drain any already-buffered/deferred X11 events (such as a SelectionClear
                    // from a preceding ClearSelection) before installing the new selection.
                    if !drain_x11_events(
                        &conn,
                        owner_window,
                        &atoms,
                        &meta,
                        &subscribers,
                        &active_app_resolver,
                        &mut owned_by_atom,
                        &mut owned_order,
                        ownership_timestamp,
                        &mut outgoing_incrs,
                        max_direct_bytes,
                        &mut clear_echo_tracker,
                        &mut deferred_events,
                    ) {
                        let _ = reply.send(None);
                        break 'outer;
                    }
                    let result = handle_write_selection(
                        &conn,
                        owner_window,
                        &atoms,
                        &meta,
                        payloads,
                        local_only,
                        &mut owned_by_atom,
                        &mut owned_order,
                        &mut ownership_timestamp,
                        &mut deferred_events,
                    );
                    if result.is_some()
                        && let Some(polled) = last_polled_identity.as_mut()
                    {
                        polled.owner = owner_window;
                        polled.timestamp = Some(ownership_timestamp);
                    }
                    let _ = reply.send(result);
                }
                Command::ClearSelection {
                    expected_change_count,
                    reply,
                } => {
                    // Drain any events deferred by an earlier command in the same batch before
                    // checking `expected_change_count` and clearing the selection.
                    if !drain_x11_events(
                        &conn,
                        owner_window,
                        &atoms,
                        &meta,
                        &subscribers,
                        &active_app_resolver,
                        &mut owned_by_atom,
                        &mut owned_order,
                        ownership_timestamp,
                        &mut outgoing_incrs,
                        max_direct_bytes,
                        &mut clear_echo_tracker,
                        &mut deferred_events,
                    ) {
                        let _ = reply.send(ClearClipboardOutcome::TemporaryFailure);
                        break 'outer;
                    }
                    let result = handle_clear_selection(
                        &conn,
                        owner_window,
                        &atoms,
                        xfixes_active,
                        &mut last_polled_identity,
                        &meta,
                        &subscribers,
                        &active_app_resolver,
                        expected_change_count,
                        &mut owned_by_atom,
                        &mut owned_order,
                        &mut ownership_timestamp,
                        &mut clear_echo_tracker,
                        &mut deferred_events,
                    );
                    if matches!(result, ClearClipboardOutcome::Cleared(_)) {
                        if let Some(polled) = last_polled_identity.as_mut() {
                            polled.owner = x11rb::NONE;
                            polled.timestamp = None;
                        }
                        if !xfixes_active {
                            last_poll_at = Instant::now();
                        }
                    }
                    let _ = reply.send(result);
                }
                Command::ReadOwnPayloads { reply } => {
                    let data = if owned_order.is_empty() {
                        None
                    } else {
                        Some(
                            owned_order
                                .iter()
                                .map(|(mime, _, bytes)| (mime.clone(), Arc::clone(bytes)))
                                .collect(),
                        )
                    };
                    let _ = reply.send(data);
                }
                Command::Shutdown => break 'outer,
            }
        }

        // 3. Expire stale outgoing INCR sessions (> 30s without progress) and drain any events
        //    queued during command round trips.
        outgoing_incrs.retain(|_, state| state.started_at.elapsed() < Duration::from_secs(30));

        if !drain_x11_events(
            &conn,
            owner_window,
            &atoms,
            &meta,
            &subscribers,
            &active_app_resolver,
            &mut owned_by_atom,
            &mut owned_order,
            ownership_timestamp,
            &mut outgoing_incrs,
            max_direct_bytes,
            &mut clear_echo_tracker,
            &mut deferred_events,
        ) {
            break 'outer;
        }

        // 3b. When XFixes is unavailable, poll CLIPBOARD owner + TIMESTAMP periodically.
        if !xfixes_active && last_poll_at.elapsed() >= NO_XFIXES_POLL_INTERVAL {
            last_poll_at = Instant::now();
            match conn
                .get_selection_owner(atoms.clipboard)
                .ok()
                .and_then(|c| c.reply().ok())
            {
                Some(reply) => {
                    let owner = reply.owner;
                    let timestamp = probe_external_clipboard_timestamp(owner, owner_window);
                    let current = SelectionIdentity { owner, timestamp };
                    if last_polled_identity != Some(current) {
                        last_polled_identity = Some(current);
                        if owner != owner_window {
                            record_external_clipboard_change(
                                owner,
                                &meta,
                                &subscribers,
                                &active_app_resolver,
                            );
                        }
                    }
                }
                None => {
                    warn!("X11 fallback poll GetSelectionOwner failed");
                    break 'outer;
                }
            }
        }

        if let Err(e) = conn.flush() {
            warn!("X11 flush failed: {e}");
            break;
        }

        // 4. Wait until either X11 socket or wake pipe becomes readable.
        let mut pollfds = [
            libc::pollfd {
                fd: x11_fd,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: wake_read_fd.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        let poll_timeout_ms = if xfixes_active {
            -1
        } else {
            let remaining = NO_XFIXES_POLL_INTERVAL.saturating_sub(last_poll_at.elapsed());
            i32::try_from(remaining.as_millis().clamp(10, i32::MAX as u128)).unwrap_or(300)
        };
        // SAFETY: `pollfds` references 2 live fds for the duration of this call.
        let rc = unsafe { libc::poll(pollfds.as_mut_ptr(), 2, poll_timeout_ms) };
        if rc < 0 {
            if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            warn!("X11 poll failed: {}", io::Error::last_os_error());
            break;
        }
        if (pollfds[1].revents & libc::POLLIN) != 0 {
            drain_pipe(&wake_read_fd);
        }
        if (pollfds[0].revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL)) != 0 {
            warn!("X11 display closed (revents={})", pollfds[0].revents);
            break;
        }
        if (pollfds[0].revents & libc::POLLIN) != 0 {
            // Pull one event (or buffer incoming wire bytes) and loop back to drain all.
            match conn.wait_for_event() {
                Ok(event) => {
                    handle_x11_event(
                        &conn,
                        owner_window,
                        &atoms,
                        &meta,
                        &subscribers,
                        &active_app_resolver,
                        &mut owned_by_atom,
                        &mut owned_order,
                        ownership_timestamp,
                        &mut outgoing_incrs,
                        max_direct_bytes,
                        &mut clear_echo_tracker,
                        event,
                    );
                }
                Err(e) => {
                    warn!("X11 wait_for_event failed: {e}");
                    break;
                }
            }
        }
    }

    let _ = conn.destroy_window(owner_window);
    let _ = conn.flush();
}

#[allow(clippy::too_many_arguments)]
fn drain_x11_events(
    conn: &RustConnection,
    owner_window: Window,
    atoms: &X11Atoms,
    meta: &Arc<Mutex<X11SnapshotMeta>>,
    subscribers: &Arc<SubscriberRegistry>,
    active_app_resolver: &Arc<ActiveAppResolver>,
    owned_by_atom: &mut HashMap<Atom, Arc<Vec<u8>>>,
    owned_order: &mut Vec<(String, Atom, Arc<Vec<u8>>)>,
    ownership_timestamp: u32,
    outgoing_incrs: &mut HashMap<(Window, Atom), OutgoingIncr>,
    max_direct_bytes: usize,
    clear_echo_tracker: &mut X11ClearEchoTracker,
    deferred_events: &mut VecDeque<Event>,
) -> bool {
    while let Some(event) = deferred_events.pop_front() {
        handle_x11_event(
            conn,
            owner_window,
            atoms,
            meta,
            subscribers,
            active_app_resolver,
            owned_by_atom,
            owned_order,
            ownership_timestamp,
            outgoing_incrs,
            max_direct_bytes,
            clear_echo_tracker,
            event,
        );
    }
    loop {
        match conn.poll_for_event() {
            Ok(Some(event)) => {
                handle_x11_event(
                    conn,
                    owner_window,
                    atoms,
                    meta,
                    subscribers,
                    active_app_resolver,
                    owned_by_atom,
                    owned_order,
                    ownership_timestamp,
                    outgoing_incrs,
                    max_direct_bytes,
                    clear_echo_tracker,
                    event,
                );
            }
            Ok(None) => return true,
            Err(e) => {
                warn!("X11 clipboard connection error: {e}");
                return false;
            }
        }
    }
}

/// Obtains a valid X server timestamp via a zero-length `ChangeProperty` + `PropertyNotify`
/// round trip (ICCCM §2.1), preserving any unrelated events that arrive in the meantime.
fn acquire_server_timestamp(
    conn: &RustConnection,
    owner_window: Window,
    prop_atom: Atom,
    deferred_events: &mut VecDeque<Event>,
) -> u32 {
    if conn
        .change_property(
            PropMode::APPEND,
            owner_window,
            prop_atom,
            AtomEnum::STRING,
            8,
            0,
            &[],
        )
        .is_err()
        || conn.flush().is_err()
    {
        return x11rb::CURRENT_TIME;
    }

    let deadline = Instant::now() + SERVER_TIMESTAMP_TIMEOUT;
    let x11_fd = conn.stream().as_raw_fd();
    loop {
        while let Ok(Some(event)) = conn.poll_for_event() {
            if let Event::PropertyNotify(ref ev) = event
                && ev.window == owner_window
                && ev.atom == prop_atom
                && ev.time != x11rb::CURRENT_TIME
            {
                return ev.time;
            }
            deferred_events.push_back(event);
        }

        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return x11rb::CURRENT_TIME;
        };
        let timeout_ms =
            i32::try_from(remaining.as_millis().clamp(1, i32::MAX as u128)).unwrap_or(50);
        let mut pfd = libc::pollfd {
            fd: x11_fd,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: `pfd` references the live X11 connection fd.
        let rc = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
        if rc <= 0 {
            if rc < 0 && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return x11rb::CURRENT_TIME;
        }
        match conn.wait_for_event() {
            Ok(event) => {
                if let Event::PropertyNotify(ref ev) = event
                    && ev.window == owner_window
                    && ev.atom == prop_atom
                    && ev.time != x11rb::CURRENT_TIME
                {
                    return ev.time;
                }
                deferred_events.push_back(event);
            }
            Err(_) => return x11rb::CURRENT_TIME,
        }
    }
}

/// Queries the current external CLIPBOARD owner's ICCCM `TIMESTAMP` on a short-lived connection
/// for fallback polling when XFixes is unavailable.
fn probe_external_clipboard_timestamp(owner: Window, our_owner_window: Window) -> Option<u32> {
    if owner == 0 || owner == our_owner_window {
        return None;
    }
    let (conn, screen_num) = RustConnection::connect(None).ok()?;
    let root = conn.setup().roots.get(screen_num)?.root;
    let clipboard = intern_atom(&conn, "CLIPBOARD")?;
    let timestamp_atom = intern_atom(&conn, "TIMESTAMP")?;
    let timestamp_prop = intern_atom(&conn, "CROSSPASTE_POLL_TIMESTAMP")?;
    let window = conn.generate_id().ok()?;
    conn.create_window(
        x11rb::COPY_FROM_PARENT as u8,
        window,
        root,
        0,
        0,
        1,
        1,
        0,
        WindowClass::INPUT_OUTPUT,
        0,
        &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
    )
    .ok()?;
    let ts = read_selection_timestamp(&conn, window, clipboard, timestamp_atom, timestamp_prop);
    let _ = conn.destroy_window(window);
    let _ = conn.flush();
    ts
}

fn record_external_clipboard_change(
    owner: Window,
    meta: &Arc<Mutex<X11SnapshotMeta>>,
    subscribers: &Arc<SubscriberRegistry>,
    active_app_resolver: &Arc<ActiveAppResolver>,
) {
    // Advance `change_count` immediately before querying the active app over X11/IPC so
    // any concurrent `read()` observes the ownership change without waiting on IPC.
    let notified_count = {
        let mut guard = meta.lock().unwrap_or_else(|e| e.into_inner());
        guard.change_count += 1;
        guard.own_written = false;
        guard.own_local_only = false;
        guard.active_app = None;
        guard.change_count
    };
    if owner != 0 {
        let active_app = active_app_resolver.get_active_app();
        let mut guard = meta.lock().unwrap_or_else(|e| e.into_inner());
        if guard.change_count == notified_count {
            guard.active_app = active_app;
        }
    }
    subscribers.notify_all();
}

#[allow(clippy::too_many_arguments)]
fn handle_write_selection(
    conn: &RustConnection,
    owner_window: Window,
    atoms: &X11Atoms,
    meta: &Arc<Mutex<X11SnapshotMeta>>,
    payloads: Vec<(String, Vec<u8>)>,
    local_only: bool,
    owned_by_atom: &mut HashMap<Atom, Arc<Vec<u8>>>,
    owned_order: &mut Vec<(String, Atom, Arc<Vec<u8>>)>,
    ownership_timestamp: &mut u32,
    deferred_events: &mut VecDeque<Event>,
) -> Option<i64> {
    let mut new_by_atom = HashMap::with_capacity(payloads.len());
    let mut new_order = Vec::with_capacity(payloads.len());
    for (mime, bytes) in payloads {
        let atom = intern_atom(conn, &mime)?;
        let shared = Arc::new(bytes);
        new_by_atom.insert(atom, shared.clone());
        new_order.push((mime, atom, shared));
    }

    let ts = acquire_server_timestamp(
        conn,
        owner_window,
        atoms.server_timestamp_prop,
        deferred_events,
    );
    conn.set_selection_owner(owner_window, atoms.clipboard, ts)
        .ok()?;
    let current_owner = conn
        .get_selection_owner(atoms.clipboard)
        .ok()?
        .reply()
        .ok()?
        .owner;
    if current_owner != owner_window {
        warn!("Failed to acquire X11 CLIPBOARD selection ownership");
        return None;
    }

    *owned_by_atom = new_by_atom;
    *owned_order = new_order;
    *ownership_timestamp = ts;

    let mut guard = meta.lock().unwrap_or_else(|e| e.into_inner());
    guard.change_count += 1;
    guard.own_written = true;
    guard.own_local_only = local_only;
    guard.active_app = None;
    Some(guard.change_count)
}

/// Result of verifying the live X11 `CLIPBOARD` selection against the last polled identity
/// before clearing in non-XFixes fallback polling mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NoXfixesClearPrecheck {
    /// Live owner and (for external owners) ICCCM `TIMESTAMP` match the last polled snapshot.
    Unchanged,
    /// Selection owner or `TIMESTAMP` changed since the last poll; `record_external_owner` is
    /// `Some(owner)` when an external change should be recorded into snapshot metadata.
    Changed {
        record_external_owner: Option<Window>,
    },
    /// Could not confirm the selection is unchanged (for example, an external owner did not
    /// provide an ICCCM `TIMESTAMP`), so clearing must be skipped conservatively.
    Unverifiable,
}

fn evaluate_no_xfixes_clear_precheck(
    last_polled_identity: Option<SelectionIdentity>,
    live_identity: SelectionIdentity,
    owner_window: Window,
) -> NoXfixesClearPrecheck {
    let Some(expected) = last_polled_identity else {
        return NoXfixesClearPrecheck::Unverifiable;
    };

    if live_identity.owner == owner_window {
        if expected.owner == owner_window {
            NoXfixesClearPrecheck::Unchanged
        } else {
            NoXfixesClearPrecheck::Changed {
                record_external_owner: None,
            }
        }
    } else if live_identity.owner == x11rb::NONE {
        NoXfixesClearPrecheck::Changed {
            record_external_owner: (expected.owner != x11rb::NONE).then_some(x11rb::NONE),
        }
    } else if expected.owner != live_identity.owner {
        NoXfixesClearPrecheck::Changed {
            record_external_owner: Some(live_identity.owner),
        }
    } else {
        match (expected.timestamp, live_identity.timestamp) {
            (Some(exp_ts), Some(live_ts)) if exp_ts == live_ts => NoXfixesClearPrecheck::Unchanged,
            (_, Some(_)) => NoXfixesClearPrecheck::Changed {
                record_external_owner: Some(live_identity.owner),
            },
            _ => NoXfixesClearPrecheck::Unverifiable,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_clear_selection(
    conn: &RustConnection,
    owner_window: Window,
    atoms: &X11Atoms,
    xfixes_active: bool,
    last_polled_identity: &mut Option<SelectionIdentity>,
    meta: &Arc<Mutex<X11SnapshotMeta>>,
    subscribers: &Arc<SubscriberRegistry>,
    active_app_resolver: &Arc<ActiveAppResolver>,
    expected_change_count: i64,
    owned_by_atom: &mut HashMap<Atom, Arc<Vec<u8>>>,
    owned_order: &mut Vec<(String, Atom, Arc<Vec<u8>>)>,
    ownership_timestamp: &mut u32,
    clear_echo_tracker: &mut X11ClearEchoTracker,
    deferred_events: &mut VecDeque<Event>,
) -> ClearClipboardOutcome {
    if meta.lock().unwrap_or_else(|e| e.into_inner()).change_count != expected_change_count {
        return ClearClipboardOutcome::Changed;
    }

    // Acquire a server timestamp BEFORE re-verifying the live selection so that any external copy
    // landing after `ts` will carry a newer X server last-change time and cause
    // `SetSelectionOwner(NONE, CLIPBOARD, ts)` to be atomically ignored by the X server.
    let ts = acquire_server_timestamp(
        conn,
        owner_window,
        atoms.server_timestamp_prop,
        deferred_events,
    );
    if ts == x11rb::CURRENT_TIME {
        warn!("Timed out acquiring X11 server timestamp before clearing CLIPBOARD");
        return ClearClipboardOutcome::TemporaryFailure;
    }

    if xfixes_active {
        // Buffer any X11 events that arrived on the socket so we notice an external copy before
        // issuing `SetSelectionOwner(NONE)`.
        while let Ok(Some(ev)) = conn.poll_for_event() {
            deferred_events.push_back(ev);
        }
        let saw_external_change = deferred_events.iter().any(|ev| {
            matches!(
                ev,
                Event::XfixesSelectionNotify(n)
                    if n.selection == atoms.clipboard
                        && n.owner != owner_window
                        && !clear_echo_tracker.is_pending_xfixes_clear(n.owner, n.selection_timestamp)
            ) || matches!(
                ev,
                Event::SelectionClear(c)
                    if c.selection == atoms.clipboard
                        && !clear_echo_tracker.is_pending_selection_clear(c.time)
            )
        });
        if saw_external_change {
            return ClearClipboardOutcome::Changed;
        }
    } else {
        // Without XFixes, poll notifications lag up to `NO_XFIXES_POLL_INTERVAL`. Re-query the
        // live owner and external ICCCM `TIMESTAMP` right before clearing so an unpolled copy is
        // never wiped.
        let Ok(live_owner) = conn
            .get_selection_owner(atoms.clipboard)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| r.owner)
            .ok_or(())
        else {
            return ClearClipboardOutcome::TemporaryFailure;
        };
        let live_identity = SelectionIdentity {
            owner: live_owner,
            timestamp: probe_external_clipboard_timestamp(live_owner, owner_window),
        };
        match evaluate_no_xfixes_clear_precheck(*last_polled_identity, live_identity, owner_window)
        {
            NoXfixesClearPrecheck::Unchanged => {}
            NoXfixesClearPrecheck::Changed {
                record_external_owner,
            } => {
                *last_polled_identity = Some(live_identity);
                if let Some(ext_owner) = record_external_owner {
                    record_external_clipboard_change(
                        ext_owner,
                        meta,
                        subscribers,
                        active_app_resolver,
                    );
                }
                return ClearClipboardOutcome::Changed;
            }
            NoXfixesClearPrecheck::Unverifiable => {
                return ClearClipboardOutcome::Changed;
            }
        }
    }

    if conn
        .set_selection_owner(x11rb::NONE, atoms.clipboard, ts)
        .is_err()
    {
        return ClearClipboardOutcome::TemporaryFailure;
    }
    let Ok(current_owner) = conn
        .get_selection_owner(atoms.clipboard)
        .ok()
        .and_then(|c| c.reply().ok())
        .map(|r| r.owner)
        .ok_or(())
    else {
        return ClearClipboardOutcome::TemporaryFailure;
    };
    if current_owner != x11rb::NONE {
        warn!(
            current_owner,
            "Skipped clearing X11 CLIPBOARD because ownership was superseded"
        );
        return if current_owner == owner_window {
            ClearClipboardOutcome::TemporaryFailure
        } else {
            ClearClipboardOutcome::Changed
        };
    }

    let was_owner = !owned_order.is_empty();
    owned_by_atom.clear();
    owned_order.clear();
    *ownership_timestamp = x11rb::CURRENT_TIME;
    clear_echo_tracker.record_own_clear(ts, xfixes_active, was_owner);

    let mut guard = meta.lock().unwrap_or_else(|e| e.into_inner());
    if guard.change_count != expected_change_count {
        return ClearClipboardOutcome::Changed;
    }
    guard.change_count += 1;
    guard.own_written = false;
    guard.own_local_only = false;
    guard.active_app = None;
    ClearClipboardOutcome::Cleared(guard.change_count)
}

#[allow(clippy::too_many_arguments)]
fn handle_x11_event(
    conn: &RustConnection,
    owner_window: Window,
    atoms: &X11Atoms,
    meta: &Arc<Mutex<X11SnapshotMeta>>,
    subscribers: &Arc<SubscriberRegistry>,
    active_app_resolver: &Arc<ActiveAppResolver>,
    owned_by_atom: &mut HashMap<Atom, Arc<Vec<u8>>>,
    owned_order: &mut Vec<(String, Atom, Arc<Vec<u8>>)>,
    ownership_timestamp: u32,
    outgoing_incrs: &mut HashMap<(Window, Atom), OutgoingIncr>,
    max_direct_bytes: usize,
    clear_echo_tracker: &mut X11ClearEchoTracker,
    event: Event,
) {
    match event {
        Event::XfixesSelectionNotify(ev) if ev.selection == atoms.clipboard => {
            if ev.owner == owner_window {
                debug!("XFixesSelectionNotify echoed our own CLIPBOARD ownership");
                return;
            }
            if clear_echo_tracker.consume_xfixes_clear_echo(ev.owner, ev.selection_timestamp) {
                debug!(
                    selection_timestamp = ev.selection_timestamp,
                    "XFixesSelectionNotify echoed our own CLIPBOARD clear"
                );
                return;
            }
            record_external_clipboard_change(ev.owner, meta, subscribers, active_app_resolver);
        }
        Event::SelectionClear(ev) if ev.selection == atoms.clipboard => {
            if !clear_echo_tracker.should_apply_selection_clear(ev.time, ownership_timestamp) {
                debug!(
                    clear_time = ev.time,
                    ownership_timestamp,
                    "Ignored stale/own SelectionClear event after newer CLIPBOARD write"
                );
                return;
            }
            owned_by_atom.clear();
            owned_order.clear();
            // Per ICCCM, keep already-initiated `outgoing_incrs` alive so in-flight incremental
            // transfers finish via `PropertyNotify(DELETE)` (or expire on their 30 s timeout).
            let mut guard = meta.lock().unwrap_or_else(|e| e.into_inner());
            guard.own_written = false;
            guard.own_local_only = false;
        }
        Event::SelectionRequest(req) => {
            serve_selection_request(
                conn,
                atoms,
                owned_by_atom,
                owned_order,
                ownership_timestamp,
                outgoing_incrs,
                max_direct_bytes,
                &req,
            );
        }
        Event::PropertyNotify(ev) if ev.state == Property::DELETE => {
            advance_outgoing_incr(conn, outgoing_incrs, ev.window, ev.atom);
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn serve_selection_request(
    conn: &RustConnection,
    atoms: &X11Atoms,
    owned_by_atom: &HashMap<Atom, Arc<Vec<u8>>>,
    owned_order: &[(String, Atom, Arc<Vec<u8>>)],
    ownership_timestamp: u32,
    outgoing_incrs: &mut HashMap<(Window, Atom), OutgoingIncr>,
    max_direct_bytes: usize,
    req: &SelectionRequestEvent,
) {
    let property = if req.property == 0 {
        req.target
    } else {
        req.property
    };

    let succeeded = if req.selection != atoms.clipboard || owned_order.is_empty() {
        false
    } else if req.target == atoms.multiple {
        serve_multiple_request(
            conn,
            atoms,
            owned_by_atom,
            owned_order,
            ownership_timestamp,
            outgoing_incrs,
            max_direct_bytes,
            req.requestor,
            property,
        )
    } else {
        serve_single_target(
            conn,
            atoms,
            owned_by_atom,
            owned_order,
            ownership_timestamp,
            outgoing_incrs,
            max_direct_bytes,
            req.requestor,
            req.target,
            property,
        )
    };

    let notify = SelectionNotifyEvent {
        response_type: SELECTION_NOTIFY_EVENT,
        sequence: 0,
        time: req.time,
        requestor: req.requestor,
        selection: req.selection,
        target: req.target,
        property: if succeeded { property } else { x11rb::NONE },
    };
    let _ = conn.send_event(false, req.requestor, EventMask::NO_EVENT, notify);
    let _ = conn.flush();
}

#[allow(clippy::too_many_arguments)]
fn serve_single_target(
    conn: &RustConnection,
    atoms: &X11Atoms,
    owned_by_atom: &HashMap<Atom, Arc<Vec<u8>>>,
    owned_order: &[(String, Atom, Arc<Vec<u8>>)],
    ownership_timestamp: u32,
    outgoing_incrs: &mut HashMap<(Window, Atom), OutgoingIncr>,
    max_direct_bytes: usize,
    requestor: Window,
    target: Atom,
    property: Atom,
) -> bool {
    if target == atoms.targets {
        let mut list = Vec::with_capacity(owned_order.len() + 3);
        list.push(atoms.targets);
        list.push(atoms.timestamp);
        list.push(atoms.multiple);
        for &(_, atom, _) in owned_order {
            list.push(atom);
        }
        return conn
            .change_property32(
                PropMode::REPLACE,
                requestor,
                property,
                AtomEnum::ATOM,
                &list,
            )
            .is_ok();
    }

    if target == atoms.timestamp {
        return conn
            .change_property32(
                PropMode::REPLACE,
                requestor,
                property,
                AtomEnum::INTEGER,
                &[ownership_timestamp],
            )
            .is_ok();
    }

    let Some(data) = owned_by_atom.get(&target) else {
        return false;
    };

    if data.len() <= max_direct_bytes {
        return conn
            .change_property8(PropMode::REPLACE, requestor, property, target, data)
            .is_ok();
    }

    // Large payload: initiate ICCCM INCR transfer.
    let _ = conn.change_window_attributes(
        requestor,
        &x11rb::protocol::xproto::ChangeWindowAttributesAux::new()
            .event_mask(EventMask::PROPERTY_CHANGE),
    );
    let total_len = u32::try_from(data.len()).unwrap_or(u32::MAX);
    if conn
        .change_property32(
            PropMode::REPLACE,
            requestor,
            property,
            atoms.incr,
            &[total_len],
        )
        .is_err()
    {
        return false;
    }
    outgoing_incrs.insert(
        (requestor, property),
        OutgoingIncr {
            target,
            data: data.clone(),
            offset: 0,
            chunk_size: OUTGOING_INCR_CHUNK_BYTES.min(max_direct_bytes),
            started_at: Instant::now(),
        },
    );
    true
}

#[allow(clippy::too_many_arguments)]
fn serve_multiple_request(
    conn: &RustConnection,
    atoms: &X11Atoms,
    owned_by_atom: &HashMap<Atom, Arc<Vec<u8>>>,
    owned_order: &[(String, Atom, Arc<Vec<u8>>)],
    ownership_timestamp: u32,
    outgoing_incrs: &mut HashMap<(Window, Atom), OutgoingIncr>,
    max_direct_bytes: usize,
    requestor: Window,
    property: Atom,
) -> bool {
    if property == 0 {
        return false;
    }
    let Some(reply) = conn
        .get_property(false, requestor, property, atoms.atom_pair, 0, 1024)
        .ok()
        .and_then(|c| c.reply().ok())
    else {
        return false;
    };
    let Some(iter) = reply.value32() else {
        return false;
    };
    let mut pairs: Vec<Atom> = iter.collect();
    if pairs.len() < 2 {
        return false;
    }
    let mut i = 0;
    while i + 1 < pairs.len() {
        let target = pairs[i];
        let dest_prop = pairs[i + 1];
        if dest_prop == 0
            || !serve_single_target(
                conn,
                atoms,
                owned_by_atom,
                owned_order,
                ownership_timestamp,
                outgoing_incrs,
                max_direct_bytes,
                requestor,
                target,
                dest_prop,
            )
        {
            pairs[i + 1] = x11rb::NONE;
        }
        i += 2;
    }
    conn.change_property32(
        PropMode::REPLACE,
        requestor,
        property,
        atoms.atom_pair,
        &pairs,
    )
    .is_ok()
}

fn advance_outgoing_incr(
    conn: &RustConnection,
    outgoing_incrs: &mut HashMap<(Window, Atom), OutgoingIncr>,
    window: Window,
    property: Atom,
) {
    let Some(state) = outgoing_incrs.get_mut(&(window, property)) else {
        return;
    };
    if state.offset >= state.data.len() {
        // Send final zero-length chunk to complete the INCR transfer.
        let _ = conn.change_property8(PropMode::REPLACE, window, property, state.target, &[]);
        outgoing_incrs.remove(&(window, property));
        return;
    }
    let end = (state.offset + state.chunk_size).min(state.data.len());
    let chunk = &state.data[state.offset..end];
    state.offset = end;
    state.started_at = Instant::now();
    if conn
        .change_property8(PropMode::REPLACE, window, property, state.target, chunk)
        .is_err()
    {
        outgoing_incrs.remove(&(window, property));
    }
}

// ---- External X11 Clipboard Reader (Short-Lived Connection) ----

/// Returns whether an external X11 selection with `targets` is allowed to be read.
///
/// Always rejects concealed (password-manager) and CrossPaste-originated selections even if
/// `read()` is invoked directly without a prior `change()` filter.
fn external_targets_allowed(targets: &[String]) -> bool {
    !targets.is_empty() && !is_concealed(targets) && !is_from_crosspaste(targets)
}

fn probe_clipboard_targets(timeout: Duration) -> TargetsProbeResult {
    let Ok((conn, screen_num)) = RustConnection::connect(None) else {
        return TargetsProbeResult::Unavailable;
    };
    let Some(root) = conn.setup().roots.get(screen_num).map(|s| s.root) else {
        return TargetsProbeResult::Unavailable;
    };
    let (Some(clipboard), Some(targets), Some(prop), Some(window)) = (
        intern_atom(&conn, "CLIPBOARD"),
        intern_atom(&conn, "TARGETS"),
        intern_atom(&conn, "CROSSPASTE_TARGETS_PROBE"),
        create_reader_window(&conn, root),
    ) else {
        return TargetsProbeResult::Unavailable;
    };
    let result = await_targets_on_conn(&conn, window, clipboard, targets, prop, timeout);
    let _ = conn.destroy_window(window);
    let _ = conn.flush();
    result
}

fn read_external_clipboard(
    our_owner_window: Window,
    options: PasteboardReadOptions,
) -> Option<PasteboardSnapshot> {
    let (conn, screen_num) = RustConnection::connect(None).ok()?;
    let root = conn.setup().roots.get(screen_num)?.root;
    let clipboard = intern_atom(&conn, "CLIPBOARD")?;
    let targets_atom = intern_atom(&conn, "TARGETS")?;
    let timestamp_atom = intern_atom(&conn, "TIMESTAMP")?;
    let incr_atom = intern_atom(&conn, "INCR")?;
    let probe_prop = intern_atom(&conn, "CROSSPASTE_TARGETS")?;
    let timestamp_prop = intern_atom(&conn, "CROSSPASTE_TIMESTAMP")?;
    let data_prop = intern_atom(&conn, "CROSSPASTE_CLIPBOARD")?;
    let mut window = create_reader_window(&conn, root)?;

    let contents = match await_targets_on_conn(
        &conn,
        window,
        clipboard,
        targets_atom,
        probe_prop,
        TARGETS_PROBE_TIMEOUT,
    ) {
        TargetsProbeResult::Ready { owner, targets }
            if owner != our_owner_window && external_targets_allowed(&targets) =>
        {
            let has_timestamp = targets.iter().any(|t| t == "TIMESTAMP");
            let timestamp_before = if has_timestamp {
                read_selection_timestamp(&conn, window, clipboard, timestamp_atom, timestamp_prop)
            } else {
                None
            };
            let before = SelectionIdentity {
                owner,
                timestamp: timestamp_before,
            };

            let read_result = build_contents_from_reader_with_options(
                &targets,
                options,
                |target_name, max_bytes| {
                    convert_and_read_target(
                        &conn,
                        root,
                        &mut window,
                        clipboard,
                        target_name,
                        data_prop,
                        incr_atom,
                        max_bytes,
                    )
                },
            );

            read_result.filter(|_| {
                let owner_after = current_selection_owner(&conn, clipboard).unwrap_or(0);
                let timestamp_after = if timestamp_before.is_some() && window != x11rb::NONE {
                    read_selection_timestamp(
                        &conn,
                        window,
                        clipboard,
                        timestamp_atom,
                        timestamp_prop,
                    )
                } else {
                    None
                };
                let after = SelectionIdentity {
                    owner: owner_after,
                    timestamp: timestamp_after,
                };
                let unchanged = selection_identity_unchanged(before, after);
                if !unchanged {
                    debug!(
                        ?before,
                        ?after,
                        "Discarding X11 clipboard read because selection identity changed mid-read"
                    );
                }
                unchanged
            })
        }
        _ => None,
    };

    if window != x11rb::NONE {
        let _ = conn.destroy_window(window);
        let _ = conn.flush();
    }
    contents
}

fn current_selection_owner(conn: &RustConnection, clipboard: Atom) -> Option<Window> {
    Some(
        conn.get_selection_owner(clipboard)
            .ok()?
            .reply()
            .ok()?
            .owner,
    )
}

fn read_selection_timestamp(
    conn: &RustConnection,
    window: Window,
    clipboard: Atom,
    timestamp_atom: Atom,
    property: Atom,
) -> Option<u32> {
    let _ = conn.delete_property(window, property);
    conn.convert_selection(
        window,
        clipboard,
        timestamp_atom,
        property,
        x11rb::CURRENT_TIME,
    )
    .ok()?;
    conn.flush().ok()?;

    let ev = wait_for_selection_notify(
        conn,
        window,
        clipboard,
        timestamp_atom,
        property,
        PROBE_NOTIFY_TIMEOUT,
    )?;
    if ev.property == x11rb::NONE {
        return None;
    }
    let reply = conn
        .get_property(true, window, ev.property, AtomEnum::ANY, 0, 1)
        .ok()?
        .reply()
        .ok()?;
    if reply.format != 32 {
        return None;
    }
    reply.value32()?.next()
}

fn create_reader_window(conn: &RustConnection, root: Window) -> Option<Window> {
    let window = conn.generate_id().ok()?;
    conn.create_window(
        x11rb::COPY_FROM_PARENT as u8,
        window,
        root,
        0,
        0,
        1,
        1,
        0,
        WindowClass::INPUT_OUTPUT,
        0,
        &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
    )
    .ok()?;
    Some(window)
}

fn await_targets_on_conn(
    conn: &RustConnection,
    window: Window,
    clipboard: Atom,
    targets_atom: Atom,
    property: Atom,
    timeout: Duration,
) -> TargetsProbeResult {
    let deadline = Instant::now() + timeout;
    loop {
        let Some(owner) = conn
            .get_selection_owner(clipboard)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| r.owner)
        else {
            return TargetsProbeResult::Unavailable;
        };
        if owner == 0 {
            return TargetsProbeResult::NoOwner;
        }

        let _ = conn.delete_property(window, property);
        if conn
            .convert_selection(
                window,
                clipboard,
                targets_atom,
                property,
                x11rb::CURRENT_TIME,
            )
            .is_err()
            || conn.flush().is_err()
        {
            return TargetsProbeResult::Unavailable;
        }

        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return TargetsProbeResult::Unavailable;
        };
        let wait_time = PROBE_NOTIFY_TIMEOUT.min(remaining);
        if let Some(ev) =
            wait_for_selection_notify(conn, window, clipboard, targets_atom, property, wait_time)
            && ev.property != x11rb::NONE
        {
            let targets = read_atom_names(conn, window, ev.property);
            if current_selection_owner(conn, clipboard) == Some(owner) {
                return TargetsProbeResult::Ready { owner, targets };
            }
        }

        let Some(left) = deadline.checked_duration_since(Instant::now()) else {
            return TargetsProbeResult::Unavailable;
        };
        if left <= PROBE_RETRY_INTERVAL {
            return TargetsProbeResult::Unavailable;
        }
        thread::sleep(PROBE_RETRY_INTERVAL);
    }
}

fn read_atom_names(conn: &RustConnection, window: Window, property: Atom) -> Vec<String> {
    let Some(reply) = conn
        .get_property(true, window, property, AtomEnum::ANY, 0, 4096)
        .ok()
        .and_then(|c| c.reply().ok())
    else {
        return Vec::new();
    };
    let Some(atoms) = reply.value32() else {
        return Vec::new();
    };
    let mut names = Vec::new();
    for atom in atoms {
        if atom == 0 {
            continue;
        }
        if let Some(name_reply) = conn.get_atom_name(atom).ok().and_then(|c| c.reply().ok())
            && let Ok(name) = String::from_utf8(name_reply.name)
        {
            names.push(name);
        }
    }
    names
}

fn recreate_reader_window(conn: &RustConnection, root: Window, window: &mut Window) {
    if *window != x11rb::NONE {
        let _ = conn.destroy_window(*window);
    }
    *window = create_reader_window(conn, root).unwrap_or(x11rb::NONE);
    let _ = conn.flush();
}

/// ICCCM §2.7.2: the `INCR` property carries a 32-bit lower-bound byte size hint. If it already
/// exceeds `max_bytes`, the reader can abort before deleting the property (never starting the
/// owner's chunk stream).
fn incr_size_hint_exceeds_limit(hint_bytes: Option<u32>, max_bytes: usize) -> bool {
    hint_bytes.is_some_and(|hint| (hint as usize) > max_bytes)
}

#[allow(clippy::too_many_arguments)]
fn convert_and_read_target(
    conn: &RustConnection,
    root: Window,
    window: &mut Window,
    clipboard: Atom,
    target_name: &str,
    property: Atom,
    incr_atom: Atom,
    max_bytes: usize,
) -> MimeReadResult {
    if *window == x11rb::NONE {
        return MimeReadResult::Unavailable;
    }
    let Some(target) = intern_atom(conn, target_name) else {
        return MimeReadResult::Unavailable;
    };
    let _ = conn.delete_property(*window, property);
    if conn
        .convert_selection(*window, clipboard, target, property, x11rb::CURRENT_TIME)
        .is_err()
        || conn.flush().is_err()
    {
        return MimeReadResult::Unavailable;
    }

    let Some(ev) = wait_for_selection_notify(
        conn,
        *window,
        clipboard,
        target,
        property,
        SELECTION_NOTIFY_TIMEOUT,
    ) else {
        return MimeReadResult::Unavailable;
    };
    if ev.property == x11rb::NONE {
        return MimeReadResult::Unavailable;
    }

    // Read 1 long (4 bytes) so `INCR` replies immediately expose their 32-bit lower-bound size
    // hint without consuming the property (`delete = false`).
    let Ok(cookie) = conn.get_property(false, *window, ev.property, AtomEnum::ANY, 0, 1) else {
        return MimeReadResult::Unavailable;
    };
    let Ok(first) = cookie.reply() else {
        return MimeReadResult::Unavailable;
    };
    if first.type_ == incr_atom {
        let hint_bytes = first.value32().and_then(|mut it| it.next());
        if incr_size_hint_exceeds_limit(hint_bytes, max_bytes) {
            warn!(
                target = target_name,
                hint_bytes = hint_bytes.unwrap_or_default(),
                max_bytes,
                "X11 INCR clipboard lower-bound size hint exceeded read limit; aborting before streaming"
            );
            // Do NOT delete the INCR property (deleting it tells the owner to start streaming
            // chunks under ICCCM §2.7.2). Destroy and recreate the reader window instead so the
            // owner abandons the transfer cleanly.
            recreate_reader_window(conn, root, window);
            return MimeReadResult::Oversized;
        }
        return read_incr_property(conn, root, window, ev.property, max_bytes);
    }
    let total_len = first.value.len().saturating_add(first.bytes_after as usize);
    if total_len > max_bytes {
        warn!(
            target = target_name,
            len = total_len,
            max_bytes,
            "X11 clipboard payload exceeded read limit; skipping"
        );
        let _ = conn.delete_property(*window, ev.property);
        return MimeReadResult::Oversized;
    }

    read_full_property(conn, *window, ev.property, max_bytes)
}

fn read_full_property(
    conn: &RustConnection,
    window: Window,
    property: Atom,
    max_bytes: usize,
) -> MimeReadResult {
    let mut out = Vec::new();
    let mut offset_longs = 0u32;
    let max_chunk_longs: u32 = (4 * 1024 * 1024) / 4;

    loop {
        let remaining = max_bytes.saturating_sub(out.len());
        if remaining == 0 {
            warn!(
                len = out.len(),
                max_bytes, "X11 clipboard payload exceeded read limit; aborting read"
            );
            let _ = conn.delete_property(window, property);
            return MimeReadResult::Oversized;
        }
        let request_longs = u32::try_from(remaining.div_ceil(4))
            .unwrap_or(max_chunk_longs)
            .min(max_chunk_longs);
        let Ok(cookie) = conn.get_property(
            false,
            window,
            property,
            AtomEnum::ANY,
            offset_longs,
            request_longs,
        ) else {
            return MimeReadResult::Unavailable;
        };
        let Ok(reply) = cookie.reply() else {
            return MimeReadResult::Unavailable;
        };

        if reply.format != 8 || reply.value.is_empty() {
            break;
        }
        if out.len().saturating_add(reply.value.len()) > max_bytes {
            warn!(
                len = out.len().saturating_add(reply.value.len()),
                max_bytes, "X11 clipboard payload exceeded read limit; aborting read"
            );
            let _ = conn.delete_property(window, property);
            return MimeReadResult::Oversized;
        }
        let chunk_len = reply.value.len();
        out.extend_from_slice(&reply.value);
        if reply.bytes_after == 0 {
            break;
        }
        let Ok(advance) = u32::try_from(chunk_len.div_ceil(4)) else {
            return MimeReadResult::Unavailable;
        };
        offset_longs = offset_longs.saturating_add(advance);
    }

    let _ = conn.delete_property(window, property);
    if out.is_empty() {
        MimeReadResult::Unavailable
    } else {
        MimeReadResult::Data(out)
    }
}

fn read_incr_property(
    conn: &RustConnection,
    root: Window,
    window: &mut Window,
    property: Atom,
    max_bytes: usize,
) -> MimeReadResult {
    // Deleting the INCR property signals the owner to send the first chunk.
    if conn.delete_property(*window, property).is_err() || conn.flush().is_err() {
        recreate_reader_window(conn, root, window);
        return MimeReadResult::Unavailable;
    }

    let mut out = Vec::new();
    loop {
        let deadline = Instant::now() + INCR_CHUNK_TIMEOUT;
        let arrived = wait_for_property_new_value(conn, *window, property, deadline);
        if !arrived {
            // Never delete `property` on INCR abort (ICCCM §2.7.2 treats deletion as ACK for the
            // next chunk); replace the reader window so stale chunks cannot corrupt later targets.
            recreate_reader_window(conn, root, window);
            return MimeReadResult::Unavailable;
        }
        let remaining = max_bytes.saturating_sub(out.len());
        let chunk = match read_full_property_allow_empty(conn, *window, property, remaining) {
            MimeReadResult::Data(chunk) => chunk,
            MimeReadResult::Oversized => {
                recreate_reader_window(conn, root, window);
                return MimeReadResult::Oversized;
            }
            MimeReadResult::Unavailable => {
                recreate_reader_window(conn, root, window);
                return MimeReadResult::Unavailable;
            }
        };
        if chunk.is_empty() {
            return if out.is_empty() {
                MimeReadResult::Unavailable
            } else {
                MimeReadResult::Data(out)
            };
        }
        if out.len().saturating_add(chunk.len()) > max_bytes {
            recreate_reader_window(conn, root, window);
            return MimeReadResult::Oversized;
        }
        out.extend_from_slice(&chunk);
    }
}

fn read_full_property_allow_empty(
    conn: &RustConnection,
    window: Window,
    property: Atom,
    max_bytes: usize,
) -> MimeReadResult {
    let Ok(probe_cookie) = conn.get_property(false, window, property, AtomEnum::ANY, 0, 0) else {
        return MimeReadResult::Unavailable;
    };
    let Ok(probe) = probe_cookie.reply() else {
        return MimeReadResult::Unavailable;
    };
    if probe.format != 8 || probe.bytes_after == 0 {
        let _ = conn.delete_property(window, property);
        let _ = conn.flush();
        return MimeReadResult::Data(Vec::new());
    }
    if (probe.bytes_after as usize) > max_bytes {
        warn!(
            len = probe.bytes_after,
            max_bytes, "X11 INCR clipboard payload exceeded read limit; aborting read"
        );
        return MimeReadResult::Oversized;
    }

    let mut out = Vec::new();
    let mut offset_longs = 0u32;
    let max_chunk_longs: u32 = (4 * 1024 * 1024) / 4;
    loop {
        let remaining = max_bytes.saturating_sub(out.len());
        if remaining == 0 {
            warn!(
                len = out.len(),
                max_bytes, "X11 INCR clipboard payload exceeded read limit; aborting read"
            );
            return MimeReadResult::Oversized;
        }
        let request_longs = u32::try_from(remaining.div_ceil(4))
            .unwrap_or(max_chunk_longs)
            .min(max_chunk_longs);
        let Ok(cookie) = conn.get_property(
            false,
            window,
            property,
            AtomEnum::ANY,
            offset_longs,
            request_longs,
        ) else {
            return MimeReadResult::Unavailable;
        };
        let Ok(reply) = cookie.reply() else {
            return MimeReadResult::Unavailable;
        };
        if reply.format != 8 || reply.value.is_empty() {
            break;
        }
        if out.len().saturating_add(reply.value.len()) > max_bytes {
            warn!(
                len = out.len().saturating_add(reply.value.len()),
                max_bytes, "X11 INCR clipboard payload exceeded read limit; aborting read"
            );
            return MimeReadResult::Oversized;
        }
        let chunk_len = reply.value.len();
        out.extend_from_slice(&reply.value);
        if reply.bytes_after == 0 {
            break;
        }
        let Ok(advance) = u32::try_from(chunk_len.div_ceil(4)) else {
            return MimeReadResult::Unavailable;
        };
        offset_longs = offset_longs.saturating_add(advance);
    }
    let _ = conn.delete_property(window, property);
    let _ = conn.flush();
    MimeReadResult::Data(out)
}

fn matches_selection_notify(
    notify: &SelectionNotifyEvent,
    window: Window,
    selection: Atom,
    target: Atom,
    property: Atom,
) -> bool {
    notify.requestor == window
        && notify.selection == selection
        && notify.target == target
        && (notify.property == x11rb::NONE || notify.property == property)
}

fn wait_for_selection_notify(
    conn: &RustConnection,
    window: Window,
    selection: Atom,
    target: Atom,
    property: Atom,
    timeout: Duration,
) -> Option<SelectionNotifyEvent> {
    let deadline = Instant::now() + timeout;
    loop {
        while let Ok(Some(ev)) = conn.poll_for_event() {
            if let Event::SelectionNotify(notify) = ev {
                if matches_selection_notify(&notify, window, selection, target, property) {
                    return Some(notify);
                }
                if notify.requestor == window
                    && notify.property != x11rb::NONE
                    && notify.property != property
                {
                    let _ = conn.delete_property(window, notify.property);
                }
            }
        }
        if !poll_x11_readable(conn, deadline) {
            return None;
        }
        match conn.wait_for_event() {
            Ok(Event::SelectionNotify(notify)) => {
                if matches_selection_notify(&notify, window, selection, target, property) {
                    return Some(notify);
                }
                if notify.requestor == window
                    && notify.property != x11rb::NONE
                    && notify.property != property
                {
                    let _ = conn.delete_property(window, notify.property);
                }
            }
            Ok(_) => {}
            Err(_) => return None,
        }
    }
}

fn wait_for_property_new_value(
    conn: &RustConnection,
    window: Window,
    property: Atom,
    deadline: Instant,
) -> bool {
    loop {
        while let Ok(Some(ev)) = conn.poll_for_event() {
            if let Event::PropertyNotify(prop) = ev
                && prop.window == window
                && prop.atom == property
                && prop.state == Property::NEW_VALUE
            {
                return true;
            }
        }
        if !poll_x11_readable(conn, deadline) {
            return false;
        }
        if let Ok(Event::PropertyNotify(prop)) = conn.wait_for_event()
            && prop.window == window
            && prop.atom == property
            && prop.state == Property::NEW_VALUE
        {
            return true;
        }
    }
}

fn poll_x11_readable(conn: &RustConnection, deadline: Instant) -> bool {
    let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
        return false;
    };
    let timeout_ms = i32::try_from(remaining.as_millis().min(i32::MAX as u128)).unwrap_or(50);
    let mut pfd = libc::pollfd {
        fd: conn.stream().as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: `pfd.fd` is the live X11 connection socket owned by `conn`.
    let rc = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
    rc > 0 && (pfd.revents & libc::POLLIN) != 0
}

fn intern_atom(conn: &RustConnection, name: &str) -> Option<Atom> {
    Some(
        conn.intern_atom(false, name.as_bytes())
            .ok()?
            .reply()
            .ok()?
            .atom,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linux::mime::{CROSSPASTE_ORIGIN_MIME, LINUX_PASSWORD_MANAGER_HINT};

    #[test]
    fn external_targets_allowed_blocks_empty_concealed_and_origin_marked() {
        assert!(!external_targets_allowed(&[]));
        assert!(!external_targets_allowed(&[
            "UTF8_STRING".into(),
            LINUX_PASSWORD_MANAGER_HINT.into(),
        ]));
        assert!(!external_targets_allowed(&[
            "UTF8_STRING".into(),
            CROSSPASTE_ORIGIN_MIME.into(),
        ]));
        assert!(external_targets_allowed(&[
            "UTF8_STRING".into(),
            "text/plain;charset=utf-8".into(),
        ]));
    }

    #[test]
    fn selection_identity_unchanged_detects_owner_clear_and_timestamp_changes() {
        let base = SelectionIdentity {
            owner: 42,
            timestamp: Some(1000),
        };
        assert!(selection_identity_unchanged(base, base));

        // Owner changed
        assert!(!selection_identity_unchanged(
            base,
            SelectionIdentity {
                owner: 99,
                timestamp: Some(1000),
            }
        ));

        // Selection cleared
        assert!(!selection_identity_unchanged(
            base,
            SelectionIdentity {
                owner: 0,
                timestamp: None,
            }
        ));

        // Same owner updated clipboard with a newer timestamp
        assert!(!selection_identity_unchanged(
            base,
            SelectionIdentity {
                owner: 42,
                timestamp: Some(1005),
            }
        ));
        assert!(!selection_identity_unchanged(
            base,
            SelectionIdentity {
                owner: 42,
                timestamp: None,
            }
        ));

        // Owner did not expose TIMESTAMP: owner match still succeeds
        let no_ts = SelectionIdentity {
            owner: 42,
            timestamp: None,
        };
        assert!(selection_identity_unchanged(no_ts, no_ts));
        assert!(!selection_identity_unchanged(
            SelectionIdentity {
                owner: 0,
                timestamp: None,
            },
            SelectionIdentity {
                owner: 0,
                timestamp: None,
            }
        ));
    }

    #[test]
    fn matches_selection_notify_ignores_late_timestamp_and_mismatched_replies() {
        let win = 100;
        let clipboard = 10;
        let primary = 11;
        let timestamp_target = 20;
        let utf8_target = 21;
        let timestamp_prop = 30;
        let data_prop = 31;

        let make_notify = |requestor, selection, target, property| SelectionNotifyEvent {
            response_type: SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: 0,
            requestor,
            selection,
            target,
            property,
        };

        // Late TIMESTAMP reply must not match an in-flight UTF8_STRING request.
        let late_timestamp = make_notify(win, clipboard, timestamp_target, timestamp_prop);
        assert!(!matches_selection_notify(
            &late_timestamp,
            win,
            clipboard,
            utf8_target,
            data_prop
        ));

        // Exact UTF8_STRING reply matches.
        let utf8_ok = make_notify(win, clipboard, utf8_target, data_prop);
        assert!(matches_selection_notify(
            &utf8_ok,
            win,
            clipboard,
            utf8_target,
            data_prop
        ));

        // Refusal (property == NONE) for the requested target matches so the caller stops waiting.
        let utf8_refused = make_notify(win, clipboard, utf8_target, x11rb::NONE);
        assert!(matches_selection_notify(
            &utf8_refused,
            win,
            clipboard,
            utf8_target,
            data_prop
        ));

        // Mismatched selection, requestor, or non-NONE property are rejected.
        assert!(!matches_selection_notify(
            &make_notify(win, primary, utf8_target, data_prop),
            win,
            clipboard,
            utf8_target,
            data_prop
        ));
        assert!(!matches_selection_notify(
            &make_notify(win + 1, clipboard, utf8_target, data_prop),
            win,
            clipboard,
            utf8_target,
            data_prop
        ));
        assert!(!matches_selection_notify(
            &make_notify(win, clipboard, utf8_target, timestamp_prop),
            win,
            clipboard,
            utf8_target,
            data_prop
        ));
    }

    #[test]
    fn incr_size_hint_exceeds_limit_handles_boundaries() {
        assert!(!incr_size_hint_exceeds_limit(None, 4096));
        assert!(!incr_size_hint_exceeds_limit(Some(0), 4096));
        assert!(!incr_size_hint_exceeds_limit(Some(4096), 4096));
        assert!(incr_size_hint_exceeds_limit(Some(4097), 4096));
        assert!(incr_size_hint_exceeds_limit(
            Some(u32::MAX),
            64 * 1024 * 1024
        ));
    }

    #[test]
    fn no_xfixes_clear_precheck_blocks_unpolled_and_unverifiable_changes() {
        let our_win: Window = 100;
        let app_a: Window = 200;
        let app_b: Window = 300;

        // Matching external owner + TIMESTAMP allows clear.
        assert_eq!(
            evaluate_no_xfixes_clear_precheck(
                Some(SelectionIdentity {
                    owner: app_a,
                    timestamp: Some(1000),
                }),
                SelectionIdentity {
                    owner: app_a,
                    timestamp: Some(1000),
                },
                our_win,
            ),
            NoXfixesClearPrecheck::Unchanged
        );

        // Matching own window allows clear even if polled timestamp is None vs Some(ts).
        assert_eq!(
            evaluate_no_xfixes_clear_precheck(
                Some(SelectionIdentity {
                    owner: our_win,
                    timestamp: Some(1234),
                }),
                SelectionIdentity {
                    owner: our_win,
                    timestamp: None,
                },
                our_win,
            ),
            NoXfixesClearPrecheck::Unchanged
        );

        // Different external owner between polls is detected as changed and reported.
        assert_eq!(
            evaluate_no_xfixes_clear_precheck(
                Some(SelectionIdentity {
                    owner: app_a,
                    timestamp: Some(1000),
                }),
                SelectionIdentity {
                    owner: app_b,
                    timestamp: Some(1100),
                },
                our_win,
            ),
            NoXfixesClearPrecheck::Changed {
                record_external_owner: Some(app_b),
            }
        );

        // Same external owner with newer TIMESTAMP is detected as changed and reported.
        assert_eq!(
            evaluate_no_xfixes_clear_precheck(
                Some(SelectionIdentity {
                    owner: app_a,
                    timestamp: Some(1000),
                }),
                SelectionIdentity {
                    owner: app_a,
                    timestamp: Some(1050),
                },
                our_win,
            ),
            NoXfixesClearPrecheck::Changed {
                record_external_owner: Some(app_a),
            }
        );

        // External owner without verifiable TIMESTAMP must conservatively skip clearing.
        assert_eq!(
            evaluate_no_xfixes_clear_precheck(
                Some(SelectionIdentity {
                    owner: app_a,
                    timestamp: None,
                }),
                SelectionIdentity {
                    owner: app_a,
                    timestamp: None,
                },
                our_win,
            ),
            NoXfixesClearPrecheck::Unverifiable
        );
        assert_eq!(
            evaluate_no_xfixes_clear_precheck(
                Some(SelectionIdentity {
                    owner: app_a,
                    timestamp: Some(1000),
                }),
                SelectionIdentity {
                    owner: app_a,
                    timestamp: None,
                },
                our_win,
            ),
            NoXfixesClearPrecheck::Unverifiable
        );

        // Already-cleared selection skips clearing and records change if previously owned.
        assert_eq!(
            evaluate_no_xfixes_clear_precheck(
                Some(SelectionIdentity {
                    owner: app_a,
                    timestamp: Some(1000),
                }),
                SelectionIdentity {
                    owner: x11rb::NONE,
                    timestamp: None,
                },
                our_win,
            ),
            NoXfixesClearPrecheck::Changed {
                record_external_owner: Some(x11rb::NONE),
            }
        );
    }

    #[test]
    fn x11_clear_echo_tracker_suppresses_xfixes_and_delayed_selection_clear_across_writes() {
        let mut tracker = X11ClearEchoTracker::default();
        // ClearSelection(1000) while we owned CLIPBOARD expects both XFixes and SelectionClear.
        tracker.record_own_clear(1000, true, true);
        // ClearSelection(2000) while an external app owned CLIPBOARD expects XFixes only.
        tracker.record_own_clear(2000, true, false);

        // Non-NONE owner or mismatched timestamp is never suppressed.
        assert!(!tracker.is_pending_xfixes_clear(42, 1000));
        assert!(!tracker.consume_xfixes_clear_echo(42, 1000));
        assert!(!tracker.is_pending_xfixes_clear(x11rb::NONE, 1500));
        assert!(!tracker.consume_xfixes_clear_echo(x11rb::NONE, 1500));

        // Delayed core SelectionClear(1000) arriving after a newer WriteSelection(1005) — or
        // even in the exact same millisecond (1000) — must NOT wipe the newly written payload,
        // and must NOT prematurely consume XFixes echo tracking.
        assert!(tracker.is_pending_selection_clear(1000));
        assert!(!tracker.should_apply_selection_clear(1000, 1000));
        assert!(!tracker.is_pending_selection_clear(1000));
        assert!(tracker.is_pending_xfixes_clear(x11rb::NONE, 1000));

        // Exact matching XFixes clear timestamp is recognized and consumed (along with older ones).
        assert!(tracker.is_pending_xfixes_clear(x11rb::NONE, 2000));
        assert!(tracker.consume_xfixes_clear_echo(x11rb::NONE, 2000));
        assert!(!tracker.consume_xfixes_clear_echo(x11rb::NONE, 1000));
        assert!(!tracker.consume_xfixes_clear_echo(x11rb::NONE, 2000));

        // A stale external SelectionClear strictly earlier than current ownership_timestamp (2500)
        // is ignored, whereas a newer external SelectionClear (2600 >= 2500) revokes ownership.
        assert!(!tracker.should_apply_selection_clear(2400, 2500));
        assert!(tracker.should_apply_selection_clear(2500, 2500));
        assert!(tracker.should_apply_selection_clear(2600, 2500));

        // CURRENT_TIME (0) is never recorded as a matchable timestamp.
        tracker.record_own_clear(x11rb::CURRENT_TIME, true, true);
        assert!(!tracker.consume_xfixes_clear_echo(x11rb::NONE, x11rb::CURRENT_TIME));
        assert!(!tracker.is_pending_selection_clear(x11rb::CURRENT_TIME));
    }
}
