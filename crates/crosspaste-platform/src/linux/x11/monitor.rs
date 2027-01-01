//! X11 clipboard background event loop (XFixes listener, fallback polling, and event dispatch).

use std::collections::{HashMap, VecDeque};
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use tracing::{debug, warn};
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    Atom, ConnectionExt, CreateWindowAux, EventMask, Property, Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;

use crate::linux::active_app::ActiveAppResolver;
use crate::linux::wayland::drain_pipe;
use crate::pasteboard::ClearClipboardOutcome;

use super::atoms::{X11Atoms, intern_atom};
use super::echo::X11ClearEchoTracker;
use super::incr::{OUTGOING_INCR_CHUNK_BYTES, OutgoingIncr, advance_outgoing_incr};
use super::read::read_selection_timestamp;
use super::write::{handle_clear_selection, handle_write_selection, serve_selection_request};
use super::{Command, SelectionIdentity, SubscriberRegistry, X11SnapshotMeta};

/// Fallback polling interval when the XFixes extension is unavailable.
const NO_XFIXES_POLL_INTERVAL: Duration = Duration::from_millis(300);

#[allow(clippy::too_many_arguments)]
pub(super) fn run_x11_loop(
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

/// Queries the current external CLIPBOARD owner's ICCCM `TIMESTAMP` on a short-lived connection
/// for fallback polling when XFixes is unavailable.
pub(super) fn probe_external_clipboard_timestamp(
    owner: Window,
    our_owner_window: Window,
) -> Option<u32> {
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

pub(super) fn record_external_clipboard_change(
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
