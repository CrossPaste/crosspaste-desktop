//! Serialized paste/copy command dispatcher for the Linux GTK4 shell.
//!
//! Aligns with Kotlin `LinuxAppWindowManager` + PR #143 paste semantics:
//! - **Search Window** writes items via `AppHost::copy_paste(..., update_create_time = true)` so
//!   pasted items bubble to the top of history; **Quick Paste Panel** writes via
//!   `AppHost::paste_selected` (`update_create_time = false`) to keep the panel order stable.
//! - On X11 (or XWayland windows when X11 input focus is present):
//!   - Search Window activates the previously captured target window (`_NET_ACTIVE_WINDOW`,
//!     source = 2 / pager, waiting up to 500 ms). If the WM ignores the request while CrossPaste is
//!     still mapped (KWin X11, issue #5245), hides the Search Window first and waits for focus to
//!     return before injecting the configured `paste` shortcut via `XTEST`.
//!   - Waits (zero-overhead when already released) for physically held trigger + modifier keys
//!     (`Ctrl+1..9` or global paste hotkeys) to release before injecting; if keys remain held past
//!     timeout, degrades safely to `CopiedManualPasteRequired` instead of letting a passive grab
//!     swallow the synthetic paste.
//!   - Re-verifies that the original target window still holds focus right before every injection
//!     (both after waiting for key release and before every subsequent item in a `1000 ms`
//!     multi-paste batch), stopping immediately if the user switched windows so clipboard items are
//!     never pasted into an unrelated application.
//! - On native Wayland windows (Wayland session with no focused X11 window), delegates synthetic
//!   paste to `org.freedesktop.portal.RemoteDesktop` (`RemoteDesktopPortalKeyboard`, hiding Search
//!   Window + waiting 150 ms for compositor focus return before injecting, and supporting sequential
//!   1000 ms multi-paste). When the portal is absent, denied, or fails, degrades cleanly to copying
//!   only the first selected item (never silently overwriting earlier items) and reporting
//!   `CopiedManualPasteRequired` with the user's configured paste shortcut label.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crosspaste_ui_core::{AppHost, PasteWriteMode, PasteWriteOutcome, ShortcutPasteKind, UiError};

use crate::platform::wayland_portal::{RemoteDesktopPortalKeyboard, WAYLAND_FOCUS_RETURN_DELAY};
use crate::platform::x11_hotkeys::{HotkeySuppression, PASTE_INJECTION_SUPPRESS_DURATION};
use crate::platform::x11_window::{
    X11_ACTIVATION_TIMEOUT, X11_MODIFIER_RELEASE_TIMEOUT, X11AppWindow,
    activate_x11_window_and_await, await_x11_window_active, has_x11_input_focus,
    inject_x11_paste_keycodes, is_x11_window_active, wait_until_x11_keys_released,
};

/// Interval between consecutive items in a Search Window multi-paste (matches Kotlin
/// `LinuxAppWindowManager.hideSearchWindowAndPaste`).
pub const MULTI_PASTE_INTERVAL: Duration = Duration::from_millis(1000);

/// Execution plan describing how a paste request should write and (if possible) synthesize paste.
#[derive(Debug, Clone)]
pub struct PasteExecutionPlan {
    /// True for Search Window (`update_create_time = true`, requires focus return to target);
    /// false for Quick Paste Panel (`update_create_time = false`, non-activating direct inject).
    pub is_search_window: bool,
    /// Previously focused X11 application window captured before the Search Window opened.
    pub target_window: Option<X11AppWindow>,
    /// True when the active session is Wayland (requires `has_x11_input_focus()` check for panel
    /// and global-shortcut direct injection).
    pub is_wayland_session: bool,
    /// Configured `paste` shortcut keycodes (resolved against live X11 keyboard mapping).
    pub paste_keycodes: Vec<u8>,
    /// Display label for the configured `paste` shortcut (e.g. `"Ctrl+V"`).
    pub paste_shortcut_label: String,
    /// Physically held trigger + modifier keycodes to wait on before injecting.
    pub wait_release_keycodes: Vec<u8>,
}

/// Execution plan for a global shortcut paste (`PastePlainText` / `PastePrimaryType` /
/// `PasteLocalLast` / `PasteRemoteLast`).
#[derive(Debug, Clone)]
pub struct ShortcutPastePlan {
    pub kind: ShortcutPasteKind,
    pub is_wayland_session: bool,
    pub paste_keycodes: Vec<u8>,
    pub paste_shortcut_label: String,
    /// Trigger primary keycode + left/right modifier keycodes to wait on before injecting.
    pub wait_release_keycodes: Vec<u8>,
}

/// Outcome of a paste command initiated from the Search Window, Quick Paste Panel, or global hotkey.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasteDispatchResult {
    /// One or more items were written and synthetically pasted into the target application.
    AutoPasted { paste_id: i64, count: usize },
    /// Multi-selection paste stopped mid-batch because focus moved away from the original target
    /// window before the remaining items were injected.
    PartialAutoPastedFocusChanged {
        pasted_count: usize,
        remaining_count: usize,
    },
    /// Item was written to the system clipboard; user presses their paste shortcut manually.
    /// When `skipped_multi_count > 0`, only the first item was copied so earlier items are never
    /// silently overwritten on the system clipboard.
    CopiedManualPasteRequired {
        paste_id: i64,
        skipped_multi_count: usize,
        shortcut_label: String,
    },
    /// No matching paste existed for a global shortcut paste (`PlainText`/`PrimaryType`/`LocalLast`/`RemoteLast`).
    NoTargetPaste,
    /// Linux clipboard adapter is unavailable in this session.
    PasteboardUnavailable { message: String },
    /// Another error occurred while writing the selected item.
    Failed { message: String },
}

/// Abstract paste host implemented by [`AppHost`].
pub trait PasteHost: Send + Sync + 'static {
    fn copy_paste(
        &self,
        paste_id: i64,
        mode: PasteWriteMode,
        update_create_time: bool,
    ) -> Result<PasteWriteOutcome, UiError>;

    fn paste_selected(
        &self,
        paste_id: i64,
        mode: PasteWriteMode,
    ) -> Result<PasteWriteOutcome, UiError>;

    fn prepare_shortcut_paste(
        &self,
        kind: ShortcutPasteKind,
    ) -> Result<Option<PasteWriteOutcome>, UiError>;
}

impl PasteHost for AppHost {
    fn copy_paste(
        &self,
        paste_id: i64,
        mode: PasteWriteMode,
        update_create_time: bool,
    ) -> Result<PasteWriteOutcome, UiError> {
        AppHost::copy_paste(self, paste_id, mode, update_create_time)
    }

    fn paste_selected(
        &self,
        paste_id: i64,
        mode: PasteWriteMode,
    ) -> Result<PasteWriteOutcome, UiError> {
        AppHost::paste_selected(self, paste_id, mode)
    }

    fn prepare_shortcut_paste(
        &self,
        kind: ShortcutPasteKind,
    ) -> Result<Option<PasteWriteOutcome>, UiError> {
        AppHost::prepare_shortcut_paste(self, kind)
    }
}

/// Platform-level focus handoff and synthetic keystroke injector (abstracted for unit testing).
pub trait PasteInjector: Send + Sync + 'static {
    fn has_x11_input_focus(&self) -> bool;
    fn is_window_active(&self, window: u32, require_x_input_focus: bool) -> bool;
    fn activate_and_await(&self, window: u32, timeout: Duration) -> bool;
    fn await_active(&self, window: u32, timeout: Duration) -> bool;
    fn wait_keys_released(&self, keycodes: &[u8], timeout: Duration) -> bool;
    fn inject_keycodes(&self, keycodes: &[u8]) -> Result<(), String>;
    /// Injects X11-encoded keycodes (`evdev + 8`) via Wayland `org.freedesktop.portal.RemoteDesktop`.
    fn inject_portal_keycodes(&self, keycodes: &[u8]) -> Result<(), String>;
    fn sleep_focus_return(&self, duration: Duration) {
        std::thread::sleep(duration);
    }
    fn sleep_multi_paste(&self, duration: Duration);
}

/// Production Linux focus-restore + `XTEST` + Wayland `RemoteDesktop` portal keystroke injector.
#[derive(Default)]
pub struct X11PasteInjector {
    portal: Option<Arc<RemoteDesktopPortalKeyboard>>,
}

impl X11PasteInjector {
    pub fn with_portal(portal: Option<Arc<RemoteDesktopPortalKeyboard>>) -> Self {
        Self { portal }
    }

    pub fn close_portal(&self) {
        if let Some(portal) = self.portal.as_ref() {
            portal.close();
        }
    }
}

impl PasteInjector for X11PasteInjector {
    fn has_x11_input_focus(&self) -> bool {
        has_x11_input_focus()
    }

    fn is_window_active(&self, window: u32, require_x_input_focus: bool) -> bool {
        is_x11_window_active(window, require_x_input_focus)
    }

    fn activate_and_await(&self, window: u32, timeout: Duration) -> bool {
        activate_x11_window_and_await(window, timeout)
    }

    fn await_active(&self, window: u32, timeout: Duration) -> bool {
        await_x11_window_active(window, timeout)
    }

    fn wait_keys_released(&self, keycodes: &[u8], timeout: Duration) -> bool {
        wait_until_x11_keys_released(keycodes, timeout)
    }

    fn inject_keycodes(&self, keycodes: &[u8]) -> Result<(), String> {
        inject_x11_paste_keycodes(keycodes)
    }

    fn inject_portal_keycodes(&self, keycodes: &[u8]) -> Result<(), String> {
        let Some(portal) = self.portal.as_ref() else {
            return Err("RemoteDesktop portal unavailable".into());
        };
        if portal.press_and_release_x11_keycodes(keycodes) {
            Ok(())
        } else {
            tracing::warn!(
                keycode_count = keycodes.len(),
                "RemoteDesktop portal rejected or failed to deliver synthetic paste keystroke"
            );
            Err("RemoteDesktop portal rejected or failed to deliver keystroke".into())
        }
    }

    fn sleep_multi_paste(&self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

/// Coordinates off-UI-thread paste execution with a single in-flight guard.
pub struct PasteActionController<I: PasteInjector = X11PasteInjector> {
    in_flight: Arc<AtomicBool>,
    injector: Arc<I>,
    suppression: Option<Arc<HotkeySuppression>>,
}

impl Default for PasteActionController<X11PasteInjector> {
    fn default() -> Self {
        Self::new()
    }
}

impl PasteActionController<X11PasteInjector> {
    pub fn new() -> Self {
        Self::with_injector(Arc::new(X11PasteInjector::default()), None)
    }

    pub fn with_suppression(suppression: Arc<HotkeySuppression>) -> Self {
        Self::with_injector(Arc::new(X11PasteInjector::default()), Some(suppression))
    }

    pub fn with_portal_and_suppression(
        portal: Option<Arc<RemoteDesktopPortalKeyboard>>,
        suppression: Option<Arc<HotkeySuppression>>,
    ) -> Self {
        Self::with_injector(Arc::new(X11PasteInjector::with_portal(portal)), suppression)
    }

    pub fn close_portal(&self) {
        self.injector.close_portal();
    }
}

impl<I: PasteInjector> PasteActionController<I> {
    pub fn with_injector(injector: Arc<I>, suppression: Option<Arc<HotkeySuppression>>) -> Self {
        Self {
            in_flight: Arc::new(AtomicBool::new(false)),
            injector,
            suppression,
        }
    }

    pub fn is_in_flight(&self) -> bool {
        self.in_flight.load(Ordering::Acquire)
    }

    /// Dispatches a Search Window or Quick Paste Panel paste operation on a background thread.
    ///
    /// `on_hide_own_window` is invoked (from the worker thread; callers should marshal to GTK main
    /// thread) when KWin/WM refuses `_NET_ACTIVE_WINDOW` while CrossPaste is mapped so the Search
    /// Window hides before waiting for focus to return.
    pub fn perform_paste_with_plan<H, HIDE, C>(
        &self,
        host: Arc<H>,
        paste_ids: Vec<i64>,
        mode: PasteWriteMode,
        plan: PasteExecutionPlan,
        on_hide_own_window: HIDE,
        on_complete: C,
    ) -> bool
    where
        H: PasteHost,
        HIDE: Fn() + Send + Sync + 'static,
        C: FnOnce(PasteDispatchResult) + Send + 'static,
    {
        if paste_ids.is_empty() {
            return false;
        }
        if self
            .in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return false;
        }

        let in_flight = self.in_flight.clone();
        let injector = self.injector.clone();
        let suppression = self.suppression.clone();
        std::thread::Builder::new()
            .name("crosspaste-paste-action".into())
            .spawn(move || {
                let result = execute_paste_plan(
                    host.as_ref(),
                    injector.as_ref(),
                    suppression.as_deref(),
                    &paste_ids,
                    mode,
                    &plan,
                    &on_hide_own_window,
                );
                in_flight.store(false, Ordering::Release);
                on_complete(result);
            })
            .expect("failed to spawn CrossPaste paste action thread");

        true
    }

    /// Dispatches a global shortcut paste (`PastePlainText`, `PastePrimaryType`, `PasteLocalLast`,
    /// `PasteRemoteLast`) on a background thread.
    pub fn perform_shortcut_paste<H, C>(
        &self,
        host: Arc<H>,
        plan: ShortcutPastePlan,
        on_complete: C,
    ) -> bool
    where
        H: PasteHost,
        C: FnOnce(PasteDispatchResult) + Send + 'static,
    {
        if self
            .in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return false;
        }

        let in_flight = self.in_flight.clone();
        let injector = self.injector.clone();
        let suppression = self.suppression.clone();
        std::thread::Builder::new()
            .name("crosspaste-shortcut-paste".into())
            .spawn(move || {
                let result = execute_shortcut_paste(
                    host.as_ref(),
                    injector.as_ref(),
                    suppression.as_deref(),
                    &plan,
                );
                in_flight.store(false, Ordering::Release);
                on_complete(result);
            })
            .expect("failed to spawn CrossPaste shortcut paste thread");

        true
    }
}

fn write_item<H: PasteHost>(
    host: &H,
    paste_id: i64,
    mode: PasteWriteMode,
    update_create_time: bool,
) -> Result<PasteWriteOutcome, PasteDispatchResult> {
    let res = if update_create_time {
        host.copy_paste(paste_id, mode, true)
    } else {
        host.paste_selected(paste_id, mode)
    };
    match res {
        Ok(outcome) if outcome.written_to_clipboard => Ok(outcome),
        Ok(_) => Err(PasteDispatchResult::Failed {
            message: "Failed to write item to the system clipboard.".into(),
        }),
        Err(UiError::PasteboardUnavailable) => Err(PasteDispatchResult::PasteboardUnavailable {
            message: "System clipboard is unavailable in this session (no Wayland data-control or X11 display reachable).".into(),
        }),
        Err(err) => Err(PasteDispatchResult::Failed {
            message: err.to_string(),
        }),
    }
}

fn execute_paste_plan<H: PasteHost, I: PasteInjector, HIDE: Fn()>(
    host: &H,
    injector: &I,
    suppression: Option<&HotkeySuppression>,
    paste_ids: &[i64],
    mode: PasteWriteMode,
    plan: &PasteExecutionPlan,
    on_hide_own_window: &HIDE,
) -> PasteDispatchResult {
    let first_id = paste_ids[0];
    let skipped_multi_count = paste_ids.len().saturating_sub(1);

    let first_outcome = match write_item(host, first_id, mode, plan.is_search_window) {
        Ok(out) => out,
        Err(err) => return err,
    };

    if plan.paste_keycodes.is_empty() {
        return PasteDispatchResult::CopiedManualPasteRequired {
            paste_id: first_outcome.paste_id,
            skipped_multi_count,
            shortcut_label: plan.paste_shortcut_label.clone(),
        };
    }

    let use_wayland_portal = if plan.is_search_window {
        plan.is_wayland_session && plan.target_window.is_none()
    } else {
        plan.is_wayland_session && !injector.has_x11_input_focus()
    };

    if use_wayland_portal {
        if plan.is_search_window {
            // Mirror Kotlin `LinuxAppWindowManager.hideSearchWindowAndPaste`: hide CrossPaste's
            // window and let the compositor hand focus back to the native Wayland app first.
            on_hide_own_window();
            injector.sleep_focus_return(WAYLAND_FOCUS_RETURN_DELAY);
        }
        if !injector.wait_keys_released(&plan.wait_release_keycodes, X11_MODIFIER_RELEASE_TIMEOUT) {
            return PasteDispatchResult::CopiedManualPasteRequired {
                paste_id: first_outcome.paste_id,
                skipped_multi_count,
                shortcut_label: plan.paste_shortcut_label.clone(),
            };
        }
        if let Some(sup) = suppression {
            sup.suppress_for(PASTE_INJECTION_SUPPRESS_DURATION);
        }
        if injector
            .inject_portal_keycodes(&plan.paste_keycodes)
            .is_err()
        {
            return PasteDispatchResult::CopiedManualPasteRequired {
                paste_id: first_outcome.paste_id,
                skipped_multi_count,
                shortcut_label: plan.paste_shortcut_label.clone(),
            };
        }

        let mut pasted_count = 1usize;
        for &next_id in &paste_ids[1..] {
            injector.sleep_multi_paste(MULTI_PASTE_INTERVAL);
            if write_item(host, next_id, mode, plan.is_search_window).is_err() {
                break;
            }
            if let Some(sup) = suppression {
                sup.suppress_for(PASTE_INJECTION_SUPPRESS_DURATION);
            }
            if injector
                .inject_portal_keycodes(&plan.paste_keycodes)
                .is_err()
            {
                break;
            }
            pasted_count += 1;
        }
        return PasteDispatchResult::AutoPasted {
            paste_id: first_outcome.paste_id,
            count: pasted_count,
        };
    }

    let target_window_id = if plan.is_search_window {
        // Search Window needs an explicit previous X11 target window so we never inject into
        // CrossPaste's own search box (mirrors Kotlin `LinuxAppWindowManager.bringToBack`).
        let Some(target) = plan.target_window.as_ref() else {
            return PasteDispatchResult::CopiedManualPasteRequired {
                paste_id: first_outcome.paste_id,
                skipped_multi_count,
                shortcut_label: plan.paste_shortcut_label.clone(),
            };
        };

        let mut target_ready = injector.activate_and_await(target.window, X11_ACTIVATION_TIMEOUT);
        if !target_ready {
            // WM refused activation while Search Window was mapped (e.g. KWin X11, issue #5245):
            // hide our own window and wait for focus to fall back to the previous app.
            on_hide_own_window();
            target_ready = injector.await_active(target.window, X11_ACTIVATION_TIMEOUT);
        }
        if !target_ready {
            return PasteDispatchResult::CopiedManualPasteRequired {
                paste_id: first_outcome.paste_id,
                skipped_multi_count,
                shortcut_label: plan.paste_shortcut_label.clone(),
            };
        }
        Some(target.window)
    } else {
        None
    };

    // Wait for physically held trigger/modifier keys (e.g. `Ctrl+1..9`) to release before
    // injecting; if they remain held past timeout, degrade to manual paste rather than losing keys.
    if !injector.wait_keys_released(&plan.wait_release_keycodes, X11_MODIFIER_RELEASE_TIMEOUT) {
        return PasteDispatchResult::CopiedManualPasteRequired {
            paste_id: first_outcome.paste_id,
            skipped_multi_count,
            shortcut_label: plan.paste_shortcut_label.clone(),
        };
    }

    // Re-confirm target focus immediately before the first injection (user may have switched
    // windows while keys were being released).
    if let Some(target_win) = target_window_id
        && !injector.is_window_active(target_win, plan.is_wayland_session)
    {
        return PasteDispatchResult::CopiedManualPasteRequired {
            paste_id: first_outcome.paste_id,
            skipped_multi_count,
            shortcut_label: plan.paste_shortcut_label.clone(),
        };
    }

    if let Some(sup) = suppression {
        sup.suppress_for(PASTE_INJECTION_SUPPRESS_DURATION);
    }
    if injector.inject_keycodes(&plan.paste_keycodes).is_err() {
        return PasteDispatchResult::CopiedManualPasteRequired {
            paste_id: first_outcome.paste_id,
            skipped_multi_count,
            shortcut_label: plan.paste_shortcut_label.clone(),
        };
    }

    // Sequential multi-selection paste (1000 ms between items, matching Kotlin).
    // Re-check target window focus before writing or injecting every subsequent item so switching
    // windows mid-batch never pastes clipboard data into an unintended app.
    let mut pasted_count = 1usize;
    for (idx, &next_id) in paste_ids[1..].iter().enumerate() {
        injector.sleep_multi_paste(MULTI_PASTE_INTERVAL);
        if let Some(target_win) = target_window_id
            && !injector.is_window_active(target_win, plan.is_wayland_session)
        {
            return PasteDispatchResult::PartialAutoPastedFocusChanged {
                pasted_count,
                remaining_count: paste_ids.len() - 1 - idx,
            };
        }
        if write_item(host, next_id, mode, plan.is_search_window).is_err() {
            break;
        }
        if let Some(target_win) = target_window_id
            && !injector.is_window_active(target_win, plan.is_wayland_session)
        {
            return PasteDispatchResult::PartialAutoPastedFocusChanged {
                pasted_count,
                remaining_count: paste_ids.len() - 1 - idx,
            };
        }
        if let Some(sup) = suppression {
            sup.suppress_for(PASTE_INJECTION_SUPPRESS_DURATION);
        }
        if injector.inject_keycodes(&plan.paste_keycodes).is_err() {
            break;
        }
        pasted_count += 1;
    }

    PasteDispatchResult::AutoPasted {
        paste_id: first_outcome.paste_id,
        count: pasted_count,
    }
}

fn execute_shortcut_paste<H: PasteHost, I: PasteInjector>(
    host: &H,
    injector: &I,
    suppression: Option<&HotkeySuppression>,
    plan: &ShortcutPastePlan,
) -> PasteDispatchResult {
    let outcome = match host.prepare_shortcut_paste(plan.kind) {
        Ok(Some(out)) if out.written_to_clipboard => out,
        Ok(None) => return PasteDispatchResult::NoTargetPaste,
        Ok(_) => {
            return PasteDispatchResult::Failed {
                message: "Failed to write item to the system clipboard.".into(),
            };
        }
        Err(UiError::PasteboardUnavailable) => {
            return PasteDispatchResult::PasteboardUnavailable {
                message: "System clipboard is unavailable in this session.".into(),
            };
        }
        Err(err) => {
            return PasteDispatchResult::Failed {
                message: err.to_string(),
            };
        }
    };

    if plan.paste_keycodes.is_empty() {
        return PasteDispatchResult::CopiedManualPasteRequired {
            paste_id: outcome.paste_id,
            skipped_multi_count: 0,
            shortcut_label: plan.paste_shortcut_label.clone(),
        };
    }

    // Wait for both trigger primary key and modifiers to release so passive grabs end before
    // synthetic paste; on timeout degrade cleanly to manual paste.
    if !injector.wait_keys_released(&plan.wait_release_keycodes, X11_MODIFIER_RELEASE_TIMEOUT) {
        return PasteDispatchResult::CopiedManualPasteRequired {
            paste_id: outcome.paste_id,
            skipped_multi_count: 0,
            shortcut_label: plan.paste_shortcut_label.clone(),
        };
    }

    if let Some(sup) = suppression {
        sup.suppress_for(PASTE_INJECTION_SUPPRESS_DURATION);
    }

    let inject_res = if plan.is_wayland_session && !injector.has_x11_input_focus() {
        injector.inject_portal_keycodes(&plan.paste_keycodes)
    } else {
        injector.inject_keycodes(&plan.paste_keycodes)
    };
    match inject_res {
        Ok(()) => PasteDispatchResult::AutoPasted {
            paste_id: outcome.paste_id,
            count: 1,
        },
        Err(_) => PasteDispatchResult::CopiedManualPasteRequired {
            paste_id: outcome.paste_id,
            skipped_multi_count: 0,
            shortcut_label: plan.paste_shortcut_label.clone(),
        },
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::{Mutex, mpsc};

    use super::*;

    struct FakePasteHost {
        result: Result<PasteWriteOutcome, UiError>,
        recorded: Mutex<Vec<(i64, bool)>>,
    }

    impl FakePasteHost {
        fn new(result: Result<PasteWriteOutcome, UiError>) -> Self {
            Self {
                result,
                recorded: Mutex::new(Vec::new()),
            }
        }
    }

    impl PasteHost for FakePasteHost {
        fn copy_paste(
            &self,
            paste_id: i64,
            _mode: PasteWriteMode,
            update_create_time: bool,
        ) -> Result<PasteWriteOutcome, UiError> {
            self.recorded
                .lock()
                .unwrap()
                .push((paste_id, update_create_time));
            self.result.clone().map(|mut out| {
                out.paste_id = paste_id;
                out
            })
        }

        fn paste_selected(
            &self,
            paste_id: i64,
            _mode: PasteWriteMode,
        ) -> Result<PasteWriteOutcome, UiError> {
            self.recorded.lock().unwrap().push((paste_id, false));
            self.result.clone().map(|mut out| {
                out.paste_id = paste_id;
                out
            })
        }

        fn prepare_shortcut_paste(
            &self,
            _kind: ShortcutPasteKind,
        ) -> Result<Option<PasteWriteOutcome>, UiError> {
            self.result.clone().map(Some)
        }
    }

    struct FakeInjector {
        x_focus: bool,
        active_checks: Mutex<VecDeque<bool>>,
        default_active: bool,
        activate_ok: bool,
        await_ok: bool,
        release_ok: bool,
        inject_ok: bool,
        portal_ok: bool,
        injections: Mutex<Vec<Vec<u8>>>,
        portal_injections: Mutex<Vec<Vec<u8>>>,
        focus_return_sleeps: Mutex<Vec<Duration>>,
        sleeps: Mutex<Vec<Duration>>,
        waited_keys: Mutex<Vec<Vec<u8>>>,
    }

    impl FakeInjector {
        fn success() -> Self {
            Self {
                x_focus: true,
                active_checks: Mutex::new(VecDeque::new()),
                default_active: true,
                activate_ok: true,
                await_ok: true,
                release_ok: true,
                inject_ok: true,
                portal_ok: false,
                injections: Mutex::new(Vec::new()),
                portal_injections: Mutex::new(Vec::new()),
                focus_return_sleeps: Mutex::new(Vec::new()),
                sleeps: Mutex::new(Vec::new()),
                waited_keys: Mutex::new(Vec::new()),
            }
        }
    }

    impl PasteInjector for FakeInjector {
        fn has_x11_input_focus(&self) -> bool {
            self.x_focus
        }

        fn is_window_active(&self, _window: u32, _require_x_input_focus: bool) -> bool {
            self.active_checks
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(self.default_active)
        }

        fn activate_and_await(&self, _window: u32, _timeout: Duration) -> bool {
            self.activate_ok
        }

        fn await_active(&self, _window: u32, _timeout: Duration) -> bool {
            self.await_ok
        }

        fn wait_keys_released(&self, keycodes: &[u8], _timeout: Duration) -> bool {
            self.waited_keys.lock().unwrap().push(keycodes.to_vec());
            self.release_ok
        }

        fn inject_keycodes(&self, keycodes: &[u8]) -> Result<(), String> {
            self.injections.lock().unwrap().push(keycodes.to_vec());
            if self.inject_ok {
                Ok(())
            } else {
                Err("xtest unavailable".into())
            }
        }

        fn inject_portal_keycodes(&self, keycodes: &[u8]) -> Result<(), String> {
            self.portal_injections
                .lock()
                .unwrap()
                .push(keycodes.to_vec());
            if self.portal_ok {
                Ok(())
            } else {
                Err("portal unavailable".into())
            }
        }

        fn sleep_focus_return(&self, duration: Duration) {
            self.focus_return_sleeps.lock().unwrap().push(duration);
        }

        fn sleep_multi_paste(&self, duration: Duration) {
            self.sleeps.lock().unwrap().push(duration);
        }
    }

    fn ok_outcome() -> PasteWriteOutcome {
        PasteWriteOutcome {
            paste_id: 7,
            written_to_clipboard: true,
            ready_to_paste: true,
        }
    }

    #[test]
    fn search_window_auto_pastes_multi_selection_with_update_create_time() {
        let injector = Arc::new(FakeInjector::success());
        let sup = Arc::new(HotkeySuppression::new());
        let controller = PasteActionController::with_injector(injector.clone(), Some(sup.clone()));
        let host = Arc::new(FakePasteHost::new(Ok(ok_outcome())));

        let plan = PasteExecutionPlan {
            is_search_window: true,
            target_window: Some(X11AppWindow {
                window: 0x1234,
                class_name: "Firefox".into(),
            }),
            is_wayland_session: false,
            paste_keycodes: vec![37, 55],
            paste_shortcut_label: "Ctrl+V".into(),
            wait_release_keycodes: vec![37, 105],
        };

        let (tx, rx) = mpsc::channel();
        assert!(controller.perform_paste_with_plan(
            host.clone(),
            vec![10, 30, 20],
            PasteWriteMode::Default,
            plan,
            || {},
            move |res| {
                let _ = tx.send(res);
            },
        ));
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            PasteDispatchResult::AutoPasted {
                paste_id: 10,
                count: 3,
            }
        );
        assert_eq!(
            *host.recorded.lock().unwrap(),
            vec![(10, true), (30, true), (20, true)]
        );
        assert_eq!(injector.injections.lock().unwrap().len(), 3);
        assert_eq!(
            *injector.sleeps.lock().unwrap(),
            vec![MULTI_PASTE_INTERVAL, MULTI_PASTE_INTERVAL]
        );
        assert_eq!(*injector.waited_keys.lock().unwrap(), vec![vec![37, 105]]);
        assert!(sup.is_suppressed());
    }

    #[test]
    fn multi_paste_stops_immediately_when_target_window_loses_focus_mid_batch() {
        let injector = Arc::new(FakeInjector::success());
        // First item pre-inject check passes (true); before second item focus has switched (false).
        *injector.active_checks.lock().unwrap() = VecDeque::from(vec![true, false]);
        let controller = PasteActionController::with_injector(injector.clone(), None);
        let host = Arc::new(FakePasteHost::new(Ok(ok_outcome())));

        let plan = PasteExecutionPlan {
            is_search_window: true,
            target_window: Some(X11AppWindow {
                window: 0x9999,
                class_name: "Editor".into(),
            }),
            is_wayland_session: false,
            paste_keycodes: vec![37, 55],
            paste_shortcut_label: "Ctrl+V".into(),
            wait_release_keycodes: vec![],
        };

        let (tx, rx) = mpsc::channel();
        controller.perform_paste_with_plan(
            host.clone(),
            vec![10, 20, 30],
            PasteWriteMode::Default,
            plan,
            || {},
            move |res| {
                let _ = tx.send(res);
            },
        );
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            PasteDispatchResult::PartialAutoPastedFocusChanged {
                pasted_count: 1,
                remaining_count: 2,
            }
        );
        // Must NOT overwrite clipboard with item 20 or inject into the new window.
        assert_eq!(*host.recorded.lock().unwrap(), vec![(10, true)]);
        assert_eq!(injector.injections.lock().unwrap().len(), 1);
    }

    #[test]
    fn search_window_hides_own_window_and_retries_await_when_wm_refuses_activation() {
        let mut fake = FakeInjector::success();
        fake.activate_ok = false;
        fake.await_ok = true;
        let injector = Arc::new(fake);
        let controller = PasteActionController::with_injector(injector.clone(), None);
        let host = Arc::new(FakePasteHost::new(Ok(ok_outcome())));
        let hid = Arc::new(AtomicBool::new(false));
        let hid_flag = hid.clone();

        let plan = PasteExecutionPlan {
            is_search_window: true,
            target_window: Some(X11AppWindow {
                window: 42,
                class_name: "Konsole".into(),
            }),
            is_wayland_session: false,
            paste_keycodes: vec![37, 55],
            paste_shortcut_label: "Ctrl+V".into(),
            wait_release_keycodes: vec![],
        };

        let (tx, rx) = mpsc::channel();
        controller.perform_paste_with_plan(
            host,
            vec![5],
            PasteWriteMode::Default,
            plan,
            move || hid_flag.store(true, Ordering::SeqCst),
            move |res| {
                let _ = tx.send(res);
            },
        );
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            PasteDispatchResult::AutoPasted {
                paste_id: 5,
                count: 1,
            }
        );
        assert!(hid.load(Ordering::SeqCst));
        assert_eq!(injector.injections.lock().unwrap().len(), 1);
    }

    #[test]
    fn search_window_without_target_copies_only_first_item_without_overwriting() {
        let injector = Arc::new(FakeInjector::success());
        let controller = PasteActionController::with_injector(injector.clone(), None);
        let host = Arc::new(FakePasteHost::new(Ok(ok_outcome())));

        let plan = PasteExecutionPlan {
            is_search_window: true,
            target_window: None,
            is_wayland_session: true,
            paste_keycodes: vec![37, 55],
            paste_shortcut_label: "Ctrl+Shift+V".into(),
            wait_release_keycodes: vec![],
        };

        let (tx, rx) = mpsc::channel();
        controller.perform_paste_with_plan(
            host.clone(),
            vec![10, 30, 20],
            PasteWriteMode::Default,
            plan,
            || {},
            move |res| {
                let _ = tx.send(res);
            },
        );
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            PasteDispatchResult::CopiedManualPasteRequired {
                paste_id: 10,
                skipped_multi_count: 2,
                shortcut_label: "Ctrl+Shift+V".into(),
            }
        );
        assert_eq!(*host.recorded.lock().unwrap(), vec![(10, true)]);
        assert!(injector.injections.lock().unwrap().is_empty());
    }

    #[test]
    fn paste_panel_keeps_create_time_stable_and_degrades_on_native_wayland_focus() {
        let mut fake = FakeInjector::success();
        fake.x_focus = false;
        let injector = Arc::new(fake);
        let controller = PasteActionController::with_injector(injector.clone(), None);
        let host = Arc::new(FakePasteHost::new(Ok(ok_outcome())));

        let plan = PasteExecutionPlan {
            is_search_window: false,
            target_window: None,
            is_wayland_session: true,
            paste_keycodes: vec![37, 55],
            paste_shortcut_label: "Ctrl+V".into(),
            wait_release_keycodes: vec![],
        };

        let (tx, rx) = mpsc::channel();
        controller.perform_paste_with_plan(
            host.clone(),
            vec![88],
            PasteWriteMode::Default,
            plan,
            || {},
            move |res| {
                let _ = tx.send(res);
            },
        );
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            PasteDispatchResult::CopiedManualPasteRequired {
                paste_id: 88,
                skipped_multi_count: 0,
                shortcut_label: "Ctrl+V".into(),
            }
        );
        assert_eq!(*host.recorded.lock().unwrap(), vec![(88, false)]);
        assert!(injector.injections.lock().unwrap().is_empty());
    }

    #[test]
    fn shortcut_paste_waits_for_trigger_and_modifiers_and_falls_back_on_timeout() {
        let mut fake = FakeInjector::success();
        fake.release_ok = false;
        let injector = Arc::new(fake);
        let controller = PasteActionController::with_injector(injector.clone(), None);
        let host = Arc::new(FakePasteHost::new(Ok(ok_outcome())));

        let (tx, rx) = mpsc::channel();
        assert!(controller.perform_shortcut_paste(
            host,
            ShortcutPastePlan {
                kind: ShortcutPasteKind::PlainText,
                is_wayland_session: false,
                paste_keycodes: vec![37, 55],
                paste_shortcut_label: "Ctrl+V".into(),
                wait_release_keycodes: vec![55, 37, 50],
            },
            move |res| {
                let _ = tx.send(res);
            },
        ));
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            PasteDispatchResult::CopiedManualPasteRequired {
                paste_id: 7,
                skipped_multi_count: 0,
                shortcut_label: "Ctrl+V".into(),
            }
        );
        assert_eq!(
            *injector.waited_keys.lock().unwrap(),
            vec![vec![55, 37, 50]]
        );
        assert!(injector.injections.lock().unwrap().is_empty());
    }

    #[test]
    fn shortcut_paste_waits_for_modifiers_suppresses_hotkeys_and_injects() {
        let injector = Arc::new(FakeInjector::success());
        let sup = Arc::new(HotkeySuppression::new());
        let controller = PasteActionController::with_injector(injector.clone(), Some(sup.clone()));
        let host = Arc::new(FakePasteHost::new(Ok(ok_outcome())));

        let (tx, rx) = mpsc::channel();
        assert!(controller.perform_shortcut_paste(
            host,
            ShortcutPastePlan {
                kind: ShortcutPasteKind::PlainText,
                is_wayland_session: false,
                paste_keycodes: vec![37, 55],
                paste_shortcut_label: "Ctrl+V".into(),
                wait_release_keycodes: vec![55, 37, 50],
            },
            move |res| {
                let _ = tx.send(res);
            },
        ));
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            PasteDispatchResult::AutoPasted {
                paste_id: 7,
                count: 1,
            }
        );
        assert_eq!(
            *injector.waited_keys.lock().unwrap(),
            vec![vec![55, 37, 50]]
        );
        assert_eq!(*injector.injections.lock().unwrap(), vec![vec![37, 55]]);
        assert!(sup.is_suppressed());
    }

    #[test]
    fn search_window_uses_wayland_portal_with_hide_and_focus_delay_for_multi_paste() {
        let mut fake = FakeInjector::success();
        fake.x_focus = false;
        fake.portal_ok = true;
        let injector = Arc::new(fake);
        let sup = Arc::new(HotkeySuppression::new());
        let controller = PasteActionController::with_injector(injector.clone(), Some(sup.clone()));
        let host = Arc::new(FakePasteHost::new(Ok(ok_outcome())));
        let hid = Arc::new(AtomicBool::new(false));
        let hid_flag = hid.clone();

        let plan = PasteExecutionPlan {
            is_search_window: true,
            target_window: None,
            is_wayland_session: true,
            paste_keycodes: vec![37, 55],
            paste_shortcut_label: "Ctrl+V".into(),
            wait_release_keycodes: vec![],
        };

        let (tx, rx) = mpsc::channel();
        controller.perform_paste_with_plan(
            host.clone(),
            vec![10, 20],
            PasteWriteMode::Default,
            plan,
            move || hid_flag.store(true, Ordering::SeqCst),
            move |res| {
                let _ = tx.send(res);
            },
        );
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            PasteDispatchResult::AutoPasted {
                paste_id: 10,
                count: 2,
            }
        );
        assert!(hid.load(Ordering::SeqCst));
        assert_eq!(
            *injector.focus_return_sleeps.lock().unwrap(),
            vec![WAYLAND_FOCUS_RETURN_DELAY]
        );
        assert_eq!(
            *injector.portal_injections.lock().unwrap(),
            vec![vec![37, 55], vec![37, 55]]
        );
        assert!(injector.injections.lock().unwrap().is_empty());
        assert_eq!(*host.recorded.lock().unwrap(), vec![(10, true), (20, true)]);
        assert!(sup.is_suppressed());
    }

    #[test]
    fn paste_panel_and_shortcut_paste_use_wayland_portal_when_available() {
        let mut fake = FakeInjector::success();
        fake.x_focus = false;
        fake.portal_ok = true;
        let injector = Arc::new(fake);
        let controller = PasteActionController::with_injector(injector.clone(), None);
        let host = Arc::new(FakePasteHost::new(Ok(ok_outcome())));

        let (tx, rx) = mpsc::channel();
        controller.perform_paste_with_plan(
            host.clone(),
            vec![99],
            PasteWriteMode::Default,
            PasteExecutionPlan {
                is_search_window: false,
                target_window: None,
                is_wayland_session: true,
                paste_keycodes: vec![37, 55],
                paste_shortcut_label: "Ctrl+V".into(),
                wait_release_keycodes: vec![],
            },
            || {},
            move |res| {
                let _ = tx.send(res);
            },
        );
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            PasteDispatchResult::AutoPasted {
                paste_id: 99,
                count: 1,
            }
        );
        // Quick Paste Panel never hides or waits for focus return.
        assert!(injector.focus_return_sleeps.lock().unwrap().is_empty());

        let (tx2, rx2) = mpsc::channel();
        controller.perform_shortcut_paste(
            host,
            ShortcutPastePlan {
                kind: ShortcutPasteKind::RemoteLast,
                is_wayland_session: true,
                paste_keycodes: vec![37, 55],
                paste_shortcut_label: "Ctrl+V".into(),
                wait_release_keycodes: vec![],
            },
            move |res| {
                let _ = tx2.send(res);
            },
        );
        assert_eq!(
            rx2.recv_timeout(Duration::from_secs(2)).unwrap(),
            PasteDispatchResult::AutoPasted {
                paste_id: 7,
                count: 1,
            }
        );
        assert_eq!(injector.portal_injections.lock().unwrap().len(), 2);
        assert!(injector.injections.lock().unwrap().is_empty());
    }
}
