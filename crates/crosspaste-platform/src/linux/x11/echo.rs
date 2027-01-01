//! Tracking of CrossPaste's own X11 `SetSelectionOwner(NONE)` clear echoes.

use std::collections::VecDeque;

use x11rb::protocol::xproto::Window;

/// Maximum number of in-flight `ClearSelection` XFixes echo timestamps retained in FIFO order.
const MAX_PENDING_X11_CLEAR_ECHOES: usize = 32;

/// Tracks X server timestamps of our own `SetSelectionOwner(NONE, CLIPBOARD, ts)` calls so both
/// asynchronous `XFixesSelectionNotify(owner == NONE)` and core `SelectionClear` echoes (sent by
/// the X server when we previously owned `CLIPBOARD`) are suppressed even when a subsequent
/// `WriteSelection` runs before those echoes arrive on the X11 socket.
#[derive(Debug, Default)]
pub(super) struct X11ClearEchoTracker {
    pending_xfixes_timestamps: VecDeque<u32>,
    pending_selection_clear_timestamps: VecDeque<u32>,
}

impl X11ClearEchoTracker {
    pub(super) fn record_own_clear(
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

    pub(super) fn is_pending_xfixes_clear(&self, owner: Window, selection_timestamp: u32) -> bool {
        owner == x11rb::NONE
            && self
                .pending_xfixes_timestamps
                .contains(&selection_timestamp)
    }

    pub(super) fn is_pending_selection_clear(&self, clear_time: u32) -> bool {
        clear_time != x11rb::CURRENT_TIME
            && self
                .pending_selection_clear_timestamps
                .contains(&clear_time)
    }

    pub(super) fn consume_xfixes_clear_echo(
        &mut self,
        owner: Window,
        selection_timestamp: u32,
    ) -> bool {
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

    pub(super) fn consume_selection_clear_echo(&mut self, clear_time: u32) -> bool {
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
    pub(super) fn should_apply_selection_clear(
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
