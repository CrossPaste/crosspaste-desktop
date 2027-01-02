//! External X11 clipboard reader (short-lived connection, `TARGETS` probing, and direct reads).

use std::os::fd::AsRawFd;
use std::thread;
use std::time::{Duration, Instant};

use tracing::{debug, warn};
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ConnectionExt, CreateWindowAux, EventMask, SelectionNotifyEvent, Window,
    WindowClass,
};
use x11rb::rust_connection::RustConnection;

use crate::linux::mime::{
    MimeReadResult, build_contents_from_reader_with_options, is_concealed, is_from_crosspaste,
};
use crate::pasteboard::{PasteboardReadOptions, PasteboardSnapshot};

use super::atoms::{intern_atom, read_atom_names};
use super::incr::{incr_size_hint_exceeds_limit, read_incr_property};
use super::{SelectionIdentity, selection_identity_unchanged};

/// Readiness timeout for X11/XWayland `TARGETS` probing, matching Kotlin `CLIPBOARD_READY_TIMEOUT_MS`.
pub(super) const TARGETS_PROBE_TIMEOUT: Duration = Duration::from_millis(2000);
const PROBE_NOTIFY_TIMEOUT: Duration = Duration::from_millis(200);
const PROBE_RETRY_INTERVAL: Duration = Duration::from_millis(20);
const SELECTION_NOTIFY_TIMEOUT: Duration = Duration::from_millis(1000);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum TargetsProbeResult {
    /// Owner answered `TARGETS` with this exact list of advertised target names.
    Ready { owner: Window, targets: Vec<String> },
    /// `CLIPBOARD` currently has no selection owner (`owner == 0`).
    NoOwner,
    /// `CLIPBOARD` had an owner (or display query failed), but `TARGETS` could not be read before
    /// the deadline.
    Unavailable,
}

/// Returns whether an external X11 selection with `targets` is allowed to be read.
///
/// Always rejects concealed (password-manager) and CrossPaste-originated selections even if
/// `read()` is invoked directly without a prior `change()` filter.
pub(super) fn external_targets_allowed(targets: &[String]) -> bool {
    !targets.is_empty() && !is_concealed(targets) && !is_from_crosspaste(targets)
}

pub(super) fn probe_clipboard_targets(timeout: Duration) -> TargetsProbeResult {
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

pub(super) fn read_external_clipboard(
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

pub(super) fn read_selection_timestamp(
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

pub(super) fn recreate_reader_window(conn: &RustConnection, root: Window, window: &mut Window) {
    if *window != x11rb::NONE {
        let _ = conn.destroy_window(*window);
    }
    *window = create_reader_window(conn, root).unwrap_or(x11rb::NONE);
    let _ = conn.flush();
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

pub(super) fn matches_selection_notify(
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

pub(super) fn poll_x11_readable(conn: &RustConnection, deadline: Instant) -> bool {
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
