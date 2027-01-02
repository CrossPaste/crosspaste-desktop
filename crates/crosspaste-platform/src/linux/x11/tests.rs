use x11rb::protocol::xproto::{SELECTION_NOTIFY_EVENT, SelectionNotifyEvent, Window};

use crate::linux::mime::{CROSSPASTE_ORIGIN_MIME, LINUX_PASSWORD_MANAGER_HINT};

use super::echo::X11ClearEchoTracker;
use super::incr::incr_size_hint_exceeds_limit;
use super::read::{external_targets_allowed, matches_selection_notify};
use super::write::{NoXfixesClearPrecheck, evaluate_no_xfixes_clear_precheck};
use super::{SelectionIdentity, selection_identity_unchanged};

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
