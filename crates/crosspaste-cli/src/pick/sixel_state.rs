//! Pure Sixel fetch bookkeeping for `crosspaste pick`'s preview panel
//! (1:1 port of Kotlin `SixelFetchState.kt`).

/// Identifies one Sixel pixel fetch completely: paste ID, requested cell box, and attempt generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SixelRequestKey {
    pub generation: u64,
    pub paste_id: i64,
    pub box_columns: usize,
    pub box_rows: usize,
}

/// Tracks at most one active Sixel transcode request so stale or superseded replies are ignored.
#[derive(Debug, Default)]
pub struct SixelFetchState {
    generation: u64,
    active_key: Option<SixelRequestKey>,
}

impl SixelFetchState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a new request and returns its key, or `None` if an identical request (same paste
    /// and same box) is already in flight.
    pub fn next_request(
        &mut self,
        paste_id: i64,
        box_columns: usize,
        box_rows: usize,
    ) -> Option<SixelRequestKey> {
        if let Some(active) = self.active_key
            && active.paste_id == paste_id
            && active.box_columns == box_columns
            && active.box_rows == box_rows
        {
            return None;
        }
        self.generation += 1;
        let key = SixelRequestKey {
            generation: self.generation,
            paste_id,
            box_columns,
            box_rows,
        };
        self.active_key = Some(key);
        Some(key)
    }

    /// Forgets any active request (must be paired with aborting its task).
    pub fn cancel(&mut self) {
        self.active_key = None;
    }

    /// Returns `true` and clears the active request iff `key` matches the currently active key.
    pub fn on_reply(&mut self, key: SixelRequestKey) -> bool {
        if self.active_key != Some(key) {
            return false;
        }
        self.active_key = None;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resize_while_in_flight_launches_new_box_and_drops_old_reply() {
        let mut state = SixelFetchState::new();
        let old_box = state.next_request(7, 60, 9).unwrap();
        let new_box = state.next_request(7, 40, 9).unwrap();
        assert_ne!(old_box, new_box);
        assert!(!state.on_reply(old_box));
        assert!(state.on_reply(new_box));
    }

    #[test]
    fn cancel_then_reselect_cannot_adopt_old_reply() {
        let mut state = SixelFetchState::new();
        let cancelled = state.next_request(7, 60, 9).unwrap();
        state.cancel();
        let fresh = state.next_request(7, 60, 9).unwrap();
        assert_ne!(cancelled, fresh);
        assert!(!state.on_reply(cancelled));
        assert!(state.on_reply(fresh));
    }

    #[test]
    fn identical_in_flight_request_reused_and_completes_once() {
        let mut state = SixelFetchState::new();
        let key = state.next_request(7, 60, 9).unwrap();
        assert_eq!(state.next_request(7, 60, 9), None);
        assert!(state.on_reply(key));
        assert!(!state.on_reply(key));
        assert!(state.next_request(7, 60, 9).is_some());
    }

    #[test]
    fn selection_change_supersedes_in_flight_paste() {
        let mut state = SixelFetchState::new();
        let first = state.next_request(7, 60, 9).unwrap();
        let second = state.next_request(8, 60, 9).unwrap();
        assert!(!state.on_reply(first));
        assert!(state.on_reply(second));
    }
}
