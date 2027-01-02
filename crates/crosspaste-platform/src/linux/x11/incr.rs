//! ICCCM §2.7.2 `INCR` incremental transfer handling (both outgoing chunks and incoming assembly).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tracing::warn;
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{Atom, AtomEnum, ConnectionExt, PropMode, Property, Window};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as WrapperExt;

use crate::linux::mime::MimeReadResult;

use super::read::{poll_x11_readable, recreate_reader_window};

const INCR_CHUNK_TIMEOUT: Duration = Duration::from_secs(2);
/// Fallback chunk size for outgoing `INCR` transfers (256 KiB).
pub(super) const OUTGOING_INCR_CHUNK_BYTES: usize = 256 * 1024;

pub(super) struct OutgoingIncr {
    pub(super) target: Atom,
    pub(super) data: Arc<Vec<u8>>,
    pub(super) offset: usize,
    pub(super) chunk_size: usize,
    pub(super) started_at: Instant,
}

pub(super) fn advance_outgoing_incr(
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

/// ICCCM §2.7.2: the `INCR` property carries a 32-bit lower-bound byte size hint. If it already
/// exceeds `max_bytes`, the reader can abort before deleting the property (never starting the
/// owner's chunk stream).
pub(super) fn incr_size_hint_exceeds_limit(hint_bytes: Option<u32>, max_bytes: usize) -> bool {
    hint_bytes.is_some_and(|hint| (hint as usize) > max_bytes)
}

pub(super) fn read_incr_property(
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
