//! Wayland selection echo tracking (FIFO own-write echoes, clear suppression, and read-target routing).

use std::collections::VecDeque;

use wayland_client::backend::ObjectId;

use crate::linux::mime::{is_from_crosspaste, normalize_mime};

pub(super) const MAX_PENDING_OWN_ECHOES: usize = 32;
const WAYLAND_ECHO_TOKEN_MIME_PREFIX: &str = "application/x-crosspaste-wayland-echo-";

pub(super) fn make_echo_token_mime(seq: u64) -> String {
    format!(
        "{WAYLAND_ECHO_TOKEN_MIME_PREFIX}{}-{seq}",
        std::process::id()
    )
}

pub(super) fn is_echo_token_mime(mime: &str) -> bool {
    normalize_mime(mime).starts_with(WAYLAND_ECHO_TOKEN_MIME_PREFIX)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PendingOwnEcho<Id = ObjectId> {
    pub(super) source_id: Id,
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
pub(super) enum SelectionEchoOutcome<Id = ObjectId> {
    OwnEcho {
        source_id: Id,
        write_change_count: i64,
        needs_meta_resync: bool,
    },
    External,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ReadMimeTarget<'a, Id = ObjectId> {
    InlineOwn(&'a Id),
    ExternalOffer(&'a Id),
    Unavailable,
}

/// Tracks CrossPaste's in-flight Wayland selection echoes in FIFO order and guards inline
/// read-back so `handle_read_mime` only serves memory payloads when the active selection matches
/// `current_own_source_id`.
pub(super) struct SelectionEchoTracker<Id = ObjectId> {
    pub(super) pending_own_echoes: VecDeque<PendingOwnEcho<Id>>,
    pub(super) current_own_source_id: Option<Id>,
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
    pub(super) fn record_own_write(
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
    pub(super) fn record_own_clear(&mut self, clear_seq: u64) {
        self.current_own_source_id = None;
        self.active_selection = ActiveSelection::Empty;
        self.pending_own_clear_seq = Some(clear_seq);
    }

    /// Removes `source_id` from pending echo tracking and active ownership. Returns `true` when
    /// `source_id` was the currently active own selection backing `WaylandSnapshotMeta`.
    pub(super) fn on_source_cancelled(&mut self, source_id: &Id) -> bool {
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
    pub(super) fn on_selection_cleared_event(&mut self) -> bool {
        if self.pending_own_clear_seq.take().is_some() {
            return true;
        }
        self.active_selection = ActiveSelection::Empty;
        false
    }

    pub(super) fn on_selection_offer(
        &mut self,
        offered_mimes: &[String],
    ) -> SelectionEchoOutcome<Id> {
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

    pub(super) fn set_external_selection(&mut self, offer_id: Id, change_count: i64) {
        self.active_selection = ActiveSelection::ExternalOffer {
            offer_id,
            change_count,
        };
    }

    pub(super) fn confirm_active_own_source(&mut self, source_id: Id, change_count: i64) {
        if self.current_own_source_id.as_ref() == Some(&source_id) {
            self.active_selection = ActiveSelection::OwnSource {
                source_id,
                change_count,
            };
        }
    }

    pub(super) fn resolve_read_target(&self, expected_change_count: i64) -> ReadMimeTarget<'_, Id> {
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
