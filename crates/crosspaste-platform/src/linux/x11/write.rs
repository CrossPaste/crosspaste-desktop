//! X11 `CLIPBOARD` selection ownership management: writing, clearing, and serving requests.

use std::collections::{HashMap, VecDeque};
use std::io;
use std::os::fd::AsRawFd;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tracing::warn;
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ConnectionExt, EventMask, PropMode, SELECTION_NOTIFY_EVENT,
    SelectionNotifyEvent, SelectionRequestEvent, Window,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as WrapperExt;

use crate::linux::active_app::ActiveAppResolver;
use crate::pasteboard::ClearClipboardOutcome;

use super::atoms::{X11Atoms, intern_atom};
use super::echo::X11ClearEchoTracker;
use super::incr::{OUTGOING_INCR_CHUNK_BYTES, OutgoingIncr};
use super::monitor::{probe_external_clipboard_timestamp, record_external_clipboard_change};
use super::{SelectionIdentity, SubscriberRegistry, X11SnapshotMeta};

/// Maximum time spent waiting for a `PropertyNotify` server timestamp during selection writes.
const SERVER_TIMESTAMP_TIMEOUT: Duration = Duration::from_millis(150);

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

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_write_selection(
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
pub(super) enum NoXfixesClearPrecheck {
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

pub(super) fn evaluate_no_xfixes_clear_precheck(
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
pub(super) fn handle_clear_selection(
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
pub(super) fn serve_selection_request(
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
