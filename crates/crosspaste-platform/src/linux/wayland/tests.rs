use std::os::fd::{FromRawFd, OwnedFd};
use std::thread;
use std::time::{Duration, Instant};

use crate::linux::mime::{CROSSPASTE_ORIGIN_MIME, MimeReadResult};

use super::create_nonblocking_pipe;
use super::echo::{
    MAX_PENDING_OWN_ECHOES, ReadMimeTarget, SelectionEchoOutcome, SelectionEchoTracker,
    make_echo_token_mime,
};
use super::read::read_fd_with_timeout;
use super::write::write_fd_with_timeout;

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

    let writer =
        thread::spawn(move || write_fd_with_timeout(write_fd, &payload, Duration::from_secs(5)));

    let received = match read_fd_with_timeout(read_fd, Duration::from_secs(5), 4 * 1024 * 1024) {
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
