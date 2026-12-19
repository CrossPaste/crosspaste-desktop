//! Pure-Rust X11 active-pointer and bottom-docked window positioning helpers (`x11rb`).
//!
//! GTK4 intentionally dropped `gtk_window_move`, so on X11 sessions (Openbox, KWin X11, XFCE,
//! etc.) we locate the mapped `"CrossPaste Search"` window owned by this process and position it
//! at the bottom edge of the active monitor using X11 `ConfigureWindow` + EWMH
//! `_NET_MOVERESIZE_WINDOW`. Wayland sessions without global positioning skip this cleanly and
//! keep the normal-window fallback.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    AtomEnum, ClientMessageEvent, ConfigureWindowAux, ConnectionExt, EventMask, KEY_PRESS_EVENT,
    KEY_RELEASE_EVENT, KeyButMask, MapState, PropMode, StackMode, Window, WindowClass,
};
use x11rb::protocol::xtest::ConnectionExt as XTestConnectionExt;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as WrapperConnectionExt;

use crate::layout_metrics::WindowBounds;
use crate::stores::paste_panel_store::{StackedWindow, is_fullscreen_on_top};

/// Default timeout when waiting for an X11 window manager to honor `_NET_ACTIVE_WINDOW`
/// (matches Kotlin `X11Api.ACTIVATION_TIMEOUT`).
pub const X11_ACTIVATION_TIMEOUT: Duration = Duration::from_millis(500);
/// Polling interval for `_NET_ACTIVE_WINDOW` and modifier release checks
/// (matches Kotlin `X11Api.ACTIVATION_POLL_INTERVAL`).
const X11_POLL_INTERVAL: Duration = Duration::from_millis(10);
/// Duration the synthetic paste keys are held before releasing (matches Kotlin `X11Api.KEY_HOLD`).
const X11_KEY_HOLD: Duration = Duration::from_millis(100);
/// Default timeout waiting for physically held shortcut modifiers (e.g. `Ctrl+1..9`) to release.
pub const X11_MODIFIER_RELEASE_TIMEOUT: Duration = Duration::from_millis(500);
/// Interval between X11 XDND `XdndPosition` heartbeat checks while no drop target has accepted yet.
pub const X11_XDND_HEARTBEAT_INTERVAL: Duration = Duration::from_millis(35);
/// Minimum XDND protocol version required for `XdndPosition` nudges.
const MIN_XDND_VERSION: u32 = 3;
/// Maximum number of synthetic `XdndPosition` nudges sent per stationary pointer stop.
const MAX_STATIONARY_NUDGES: u8 = 3;

/// An external X11 application window captured before CrossPaste takes focus.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct X11AppWindow {
    pub window: u32,
    pub class_name: String,
}

/// Returns `true` when a real X11 window currently holds X input focus (`focus > 1`).
///
/// Under Wayland, XWayland withdraws X input focus (`None` = 0 or `PointerRoot` = 1) while a
/// native Wayland surface is focused, leaving `_NET_ACTIVE_WINDOW` pointing at a stale X client.
/// Matches Kotlin `X11Api.hasXInputFocus`.
pub fn has_x11_input_focus() -> bool {
    let Ok((conn, _)) = RustConnection::connect(None) else {
        return false;
    };
    has_x11_input_focus_on(&conn)
}

fn has_x11_input_focus_on(conn: &RustConnection) -> bool {
    conn.get_input_focus()
        .ok()
        .and_then(|c| c.reply().ok())
        .is_some_and(|r| r.focus > 1)
}

/// Queries the currently active external X11 window (`_NET_ACTIVE_WINDOW` + `WM_CLASS`),
/// ignoring windows owned by `own_pid`.
///
/// When `require_x_input_focus` is `true` (Wayland session), returns `None` whenever X input
/// focus is withdrawn so CrossPaste never targets a stale XWayland window.
/// Matches Kotlin `X11Api.getActiveWindow`.
pub fn query_active_x11_window(require_x_input_focus: bool, own_pid: u32) -> Option<X11AppWindow> {
    let (conn, screen_num) = RustConnection::connect(None).ok()?;
    let root = conn.setup().roots.get(screen_num)?.root;

    if require_x_input_focus && !has_x11_input_focus_on(&conn) {
        return None;
    }

    let net_active = intern_atom(&conn, b"_NET_ACTIVE_WINDOW")?;
    let active_win = read_u32_prop(&conn, root, net_active, AtomEnum::WINDOW)?;
    if active_win == 0 {
        return None;
    }

    if let Some(pid_atom) = intern_atom(&conn, b"_NET_WM_PID")
        && let Some(pid) = read_u32_prop(&conn, active_win, pid_atom, AtomEnum::CARDINAL)
        && pid == own_pid
    {
        return None;
    }

    let class_name = read_window_class(&conn, active_win)?;
    Some(X11AppWindow {
        window: active_win,
        class_name,
    })
}

/// Lists sorted, deduplicated `WM_CLASS` names of currently running external X11 application
/// windows via `_NET_CLIENT_LIST`, skipping windows owned by `own_pid` (matches Kotlin
/// `LinuxAppWindowManager.getRunningAppNames` / `X11Api.getRunningWindows`).
pub fn list_running_x11_app_names(own_pid: u32) -> Vec<String> {
    let Ok((conn, screen_num)) = RustConnection::connect(None) else {
        return Vec::new();
    };
    let Some(root) = conn.setup().roots.get(screen_num).map(|s| s.root) else {
        return Vec::new();
    };
    let Some(client_list_atom) = intern_atom(&conn, b"_NET_CLIENT_LIST") else {
        return Vec::new();
    };
    let pid_atom = intern_atom(&conn, b"_NET_WM_PID");
    let Ok(cookie) = conn.get_property(false, root, client_list_atom, AtomEnum::WINDOW, 0, 4096)
    else {
        return Vec::new();
    };
    let Ok(reply) = cookie.reply() else {
        return Vec::new();
    };
    let Some(windows) = reply.value32() else {
        return Vec::new();
    };

    let mut names = std::collections::BTreeSet::new();
    for win in windows {
        if win == 0 {
            continue;
        }
        if let Some(pid_atom) = pid_atom
            && let Some(pid) = read_u32_prop(&conn, win, pid_atom, AtomEnum::CARDINAL)
            && pid == own_pid
        {
            continue;
        }
        if let Some(class_name) = read_window_class(&conn, win)
            && !class_name.trim().is_empty()
        {
            names.insert(class_name);
        }
    }
    names.into_iter().collect()
}

/// Requests EWMH activation (`_NET_ACTIVE_WINDOW`, source = 2 / pager) of `target_window` and
/// polls until the window manager reports it as active (up to `timeout`).
///
/// Using source indication `2` avoids focus-stealing prevention on WMs like KWin X11 when
/// returning focus to the user's app after selecting a paste item (matches Kotlin
/// `X11Api.activateAndAwait`).
pub fn activate_x11_window_and_await(target_window: u32, timeout: Duration) -> bool {
    let Ok((conn, screen_num)) = RustConnection::connect(None) else {
        return false;
    };
    let Some(screen) = conn.setup().roots.get(screen_num) else {
        return false;
    };
    let root = screen.root;
    let Some(net_active) = intern_atom(&conn, b"_NET_ACTIVE_WINDOW") else {
        return false;
    };

    send_active_window_request(&conn, root, target_window, net_active, 2);
    await_active_window_on(&conn, root, target_window, net_active, timeout)
}

/// Waits for `target_window` to become `_NET_ACTIVE_WINDOW` without sending an activation
/// request — used after hiding CrossPaste's own window when the WM ignored the initial request
/// (matches Kotlin `X11Api.awaitActive`, issue #5245).
pub fn await_x11_window_active(target_window: u32, timeout: Duration) -> bool {
    let Ok((conn, screen_num)) = RustConnection::connect(None) else {
        return false;
    };
    let Some(screen) = conn.setup().roots.get(screen_num) else {
        return false;
    };
    let root = screen.root;
    let Some(net_active) = intern_atom(&conn, b"_NET_ACTIVE_WINDOW") else {
        return false;
    };

    await_active_window_on(&conn, root, target_window, net_active, timeout)
}

/// Returns `true` when `target_window` is currently the active X11 window (`_NET_ACTIVE_WINDOW`).
///
/// When `require_x_input_focus` is `true` (Wayland session), also verifies that a real X11 window
/// still holds X input focus (`focus > 1`).
pub fn is_x11_window_active(target_window: u32, require_x_input_focus: bool) -> bool {
    let Ok((conn, screen_num)) = RustConnection::connect(None) else {
        return false;
    };
    let Some(screen) = conn.setup().roots.get(screen_num) else {
        return false;
    };
    if require_x_input_focus && !has_x11_input_focus_on(&conn) {
        return false;
    }
    let Some(net_active) = intern_atom(&conn, b"_NET_ACTIVE_WINDOW") else {
        return false;
    };
    read_u32_prop(&conn, screen.root, net_active, AtomEnum::WINDOW) == Some(target_window)
}

/// Sends a best-effort `_NET_ACTIVE_WINDOW` (source = 2 / pager) request to return focus to
/// `target_window` when dismissing the Search Window without pasting.
pub fn return_focus_to_x11_window(target_window: u32) -> bool {
    let Ok((conn, screen_num)) = RustConnection::connect(None) else {
        return false;
    };
    let Some(screen) = conn.setup().roots.get(screen_num) else {
        return false;
    };
    let root = screen.root;
    let Some(net_active) = intern_atom(&conn, b"_NET_ACTIVE_WINDOW") else {
        return false;
    };

    send_active_window_request(&conn, root, target_window, net_active, 2);
    true
}

/// Polls X11 `QueryKeymap` until none of `keycodes` are currently pressed, or `timeout` elapses.
///
/// Returns `true` when all watched keys are released (immediately with zero sleep if already up),
/// or `false` if one or more watched keys remained pressed until `timeout` expired.
pub fn wait_until_x11_keys_released(keycodes: &[u8], timeout: Duration) -> bool {
    if keycodes.is_empty() {
        return true;
    }
    let Ok((conn, _)) = RustConnection::connect(None) else {
        return false;
    };
    let deadline = Instant::now() + timeout;
    loop {
        let Ok(cookie) = conn.query_keymap() else {
            return false;
        };
        let Ok(reply) = cookie.reply() else {
            return false;
        };
        if !any_keycode_pressed(&reply.keys, keycodes) {
            return true;
        }
        let now = Instant::now();
        if now >= deadline {
            return false;
        }
        let remaining = deadline.saturating_duration_since(now);
        std::thread::sleep(remaining.min(X11_POLL_INTERVAL));
    }
}

/// Injects a synthetic key chord (such as `Ctrl+V`) via the X11 `XTEST` extension.
///
/// Presses each keycode in order, syncs with the X server, holds for [`X11_KEY_HOLD`] (100 ms),
/// then releases all pressed keycodes in reverse order and syncs again before closing the
/// connection so no modifier or key can remain stuck on the X server (matches Kotlin
/// `X11Api.toPaste` + `XCloseDisplay`'s implicit `XSync`).
pub fn inject_x11_paste_keycodes(keycodes: &[u8]) -> Result<(), String> {
    let valid: Vec<u8> = keycodes.iter().copied().filter(|&kc| kc != 0).collect();
    if valid.is_empty() {
        return Err("No valid X11 keycodes configured for paste shortcut.".into());
    }

    let (conn, _screen_num) =
        RustConnection::connect(None).map_err(|e| format!("X11 display unreachable: {e}"))?;

    conn.xtest_get_version(2, 2)
        .map_err(|e| format!("XTEST extension unavailable: {e}"))?
        .reply()
        .map_err(|e| format!("XTEST extension unavailable: {e}"))?;

    let mut pressed = Vec::with_capacity(valid.len());
    let mut press_err: Option<String> = None;

    for kc in valid {
        match conn.xtest_fake_input(KEY_PRESS_EVENT, kc, 0, x11rb::NONE, 0, 0, 0) {
            Ok(_) => pressed.push(kc),
            Err(e) => {
                press_err = Some(format!("XTEST key press failed for keycode {kc}: {e}"));
                break;
            }
        }
    }

    if press_err.is_none() {
        if let Err(e) = conn.sync() {
            press_err = Some(format!("X11 sync failed during paste press: {e}"));
        } else {
            std::thread::sleep(X11_KEY_HOLD);
        }
    }

    // Always release in reverse order and wait for an X11 round-trip (`sync`) before dropping
    // `conn`. Unlike libX11's `XCloseDisplay`, `RustConnection::drop` closes the Unix socket
    // immediately; closing right after `flush()` lets Xorg/Xwayland observe `POLLHUP` and tear
    // down the client before dispatching the queued `KeyRelease` events, leaving Ctrl+V stuck.
    for kc in pressed.into_iter().rev() {
        let _ = conn.xtest_fake_input(KEY_RELEASE_EVENT, kc, 0, x11rb::NONE, 0, 0, 0);
    }
    let _ = conn.sync();

    match press_err {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

fn send_active_window_request(
    conn: &RustConnection,
    root: Window,
    target_window: Window,
    net_active: u32,
    source_indication: u32,
) {
    let msg = ClientMessageEvent::new(
        32,
        target_window,
        net_active,
        [source_indication, 0, 0, 0, 0],
    );
    let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
    let _ = conn.send_event(false, root, mask, msg);
    let _ = conn.flush();
}

fn await_active_window_on(
    conn: &RustConnection,
    root: Window,
    target_window: Window,
    net_active: u32,
    timeout: Duration,
) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if read_u32_prop(conn, root, net_active, AtomEnum::WINDOW) == Some(target_window) {
            return true;
        }
        let now = Instant::now();
        if now >= deadline {
            return false;
        }
        let remaining = deadline.saturating_duration_since(now);
        std::thread::sleep(remaining.min(X11_POLL_INTERVAL));
    }
}

fn read_window_class(conn: &RustConnection, win: Window) -> Option<String> {
    let reply = conn
        .get_property(false, win, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 256)
        .ok()?
        .reply()
        .ok()?;
    parse_wm_class(&reply.value)
}

/// Extracts the application class name from an X11 `WM_CLASS` property (`"instance\0Class\0"`),
/// matching Kotlin `WMCtrl.getWindowClass` (`second`, falling back to `first` if class is empty).
pub fn parse_wm_class(raw: &[u8]) -> Option<String> {
    let mut parts = raw.split(|&b| b == 0).filter(|p| !p.is_empty());
    let first = parts.next()?;
    let chosen = parts.next().unwrap_or(first);
    let text = String::from_utf8_lossy(chosen).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

/// Checks whether any keycode in `keycodes` has its bit set in a 32-byte X11 `QueryKeymap` vector.
pub fn any_keycode_pressed(keymap: &[u8; 32], keycodes: &[u8]) -> bool {
    keycodes.iter().any(|&kc| {
        let byte_idx = usize::from(kc / 8);
        let bit_mask = 1u8 << (kc % 8);
        (keymap[byte_idx] & bit_mask) != 0
    })
}

/// Returns the current global X11 pointer `(root_x, root_y)` if an X11 server is reachable.
pub fn query_x11_pointer_position() -> Option<(i32, i32)> {
    let (conn, screen_num) = RustConnection::connect(None).ok()?;
    let root = conn.setup().roots.get(screen_num)?.root;
    let reply = conn.query_pointer(root).ok()?.reply().ok()?;
    Some((i32::from(reply.root_x), i32::from(reply.root_y)))
}

/// Returns the active EWMH `_NET_WORKAREA` rectangle `(x, y, width, height)` in X11 device pixels
/// for the current desktop, if published by the window manager.
pub fn query_x11_workarea() -> Option<(i32, i32, i32, i32)> {
    let (conn, screen_num) = RustConnection::connect(None).ok()?;
    let root = conn.setup().roots.get(screen_num)?.root;

    let net_workarea = intern_atom(&conn, b"_NET_WORKAREA")?;
    let current_desktop = intern_atom(&conn, b"_NET_CURRENT_DESKTOP")
        .and_then(|atom| {
            conn.get_property(false, root, atom, AtomEnum::CARDINAL, 0, 1)
                .ok()?
                .reply()
                .ok()?
                .value32()?
                .next()
        })
        .unwrap_or(0) as usize;

    let reply = conn
        .get_property(false, root, net_workarea, AtomEnum::CARDINAL, 0, 64)
        .ok()?
        .reply()
        .ok()?;
    let values: Vec<u32> = reply.value32()?.collect();
    if values.len() < 4 {
        return None;
    }
    let base = if (current_desktop + 1) * 4 <= values.len() {
        current_desktop * 4
    } else {
        0
    };
    let x = values[base] as i32;
    let y = values[base + 1] as i32;
    let w = values[base + 2] as i32;
    let h = values[base + 3] as i32;
    (w > 0 && h > 0).then_some((x, y, w, h))
}

/// Moves and resizes the X11 window matching `title` and `pid` to `bounds` (in X11 device/physical
/// pixels).
///
/// Sends both `ConfigureWindow` and an EWMH `_NET_MOVERESIZE_WINDOW` client message so
/// reparenting window managers (such as Openbox, KWin X11, and Xfwm4) honor exact bottom-edge
/// placement. Returns `true` if a matching window was found and configured.
pub fn dock_x11_window(title: &str, pid: u32, bounds: WindowBounds) -> bool {
    let Ok((conn, screen_num)) = RustConnection::connect(None) else {
        return false;
    };
    let Some(screen) = conn.setup().roots.get(screen_num) else {
        return false;
    };
    let root = screen.root;

    let net_wm_pid = intern_atom(&conn, b"_NET_WM_PID");
    let net_wm_name = intern_atom(&conn, b"_NET_WM_NAME");
    let utf8_string = intern_atom(&conn, b"UTF8_STRING");
    let net_moveresize = intern_atom(&conn, b"_NET_MOVERESIZE_WINDOW");

    let Some(win) = find_window_by_pid_and_title(
        &conn,
        root,
        pid,
        title,
        net_wm_pid,
        net_wm_name,
        utf8_string,
    ) else {
        return false;
    };

    let width = u32::try_from(bounds.width.max(1)).unwrap_or(1);
    let height = u32::try_from(bounds.height.max(1)).unwrap_or(1);

    let aux = ConfigureWindowAux::new()
        .x(bounds.x)
        .y(bounds.y)
        .width(width)
        .height(height);
    let _ = conn.configure_window(win, &aux);

    if let Some(moveresize_atom) = net_moveresize {
        // Gravity NorthWest (1) | X(1<<8) | Y(1<<9) | W(1<<10) | H(1<<11) | source=application(1<<12)
        let flags: u32 = 1 | (1 << 8) | (1 << 9) | (1 << 10) | (1 << 11) | (1 << 12);
        let msg = ClientMessageEvent::new(
            32,
            win,
            moveresize_atom,
            [flags, bounds.x as u32, bounds.y as u32, width, height],
        );
        let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        let _ = conn.send_event(false, root, mask, msg);
    }

    let _ = conn.sync();
    true
}

/// Toggles EWMH `_NET_WM_STATE_ABOVE` (always-on-top) on the X11 window matching `title` and `pid`.
///
/// Returns `true` when the request was sent to the window manager; returns `false` cleanly on
/// Wayland or when no matching X11 window is mapped yet.
pub fn set_x11_always_on_top(title: &str, pid: u32, always_on_top: bool) -> bool {
    let Ok((conn, screen_num)) = RustConnection::connect(None) else {
        return false;
    };
    let Some(screen) = conn.setup().roots.get(screen_num) else {
        return false;
    };
    let root = screen.root;

    let net_wm_pid = intern_atom(&conn, b"_NET_WM_PID");
    let net_wm_name = intern_atom(&conn, b"_NET_WM_NAME");
    let utf8_string = intern_atom(&conn, b"UTF8_STRING");
    let Some(net_wm_state) = intern_atom(&conn, b"_NET_WM_STATE") else {
        return false;
    };
    let Some(net_wm_state_above) = intern_atom(&conn, b"_NET_WM_STATE_ABOVE") else {
        return false;
    };

    let Some(win) = find_window_by_pid_and_title(
        &conn,
        root,
        pid,
        title,
        net_wm_pid,
        net_wm_name,
        utf8_string,
    ) else {
        return false;
    };

    // EWMH _NET_WM_STATE action: 0 = _NET_WM_STATE_REMOVE, 1 = _NET_WM_STATE_ADD
    let action: u32 = if always_on_top { 1 } else { 0 };
    let msg = ClientMessageEvent::new(32, win, net_wm_state, [action, net_wm_state_above, 0, 1, 0]);
    let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
    let _ = conn.send_event(false, root, mask, msg);
    let _ = conn.sync();
    true
}

/// Queries the current root-space geometry `(x, y, width, height)` in X11 device pixels for the
/// mapped window owned by `pid` with `title`.
pub fn query_x11_window_bounds(title: &str, pid: u32) -> Option<WindowBounds> {
    let (conn, screen_num) = RustConnection::connect(None).ok()?;
    let root = conn.setup().roots.get(screen_num)?.root;

    let net_wm_pid = intern_atom(&conn, b"_NET_WM_PID");
    let net_wm_name = intern_atom(&conn, b"_NET_WM_NAME");
    let utf8_string = intern_atom(&conn, b"UTF8_STRING");
    let win = find_window_by_pid_and_title(
        &conn,
        root,
        pid,
        title,
        net_wm_pid,
        net_wm_name,
        utf8_string,
    )?;
    query_window_root_bounds(&conn, root, win)
}

/// Applies ICCCM "No Input" hints (`WM_HINTS.input = 0`, removing `WM_TAKE_FOCUS` from
/// `WM_PROTOCOLS`), `_NET_WM_WINDOW_TYPE_UTILITY`, and initial `_NET_WM_STATE` properties on an
/// unmapped (realized) X11 window BEFORE it is mapped so window managers like Openbox and KWin
/// never transfer keyboard focus away from the target application.
pub fn prepare_x11_non_activating_window(title: &str, pid: u32, bounds: WindowBounds) -> bool {
    let Ok((conn, screen_num)) = RustConnection::connect(None) else {
        return false;
    };
    let Some(screen) = conn.setup().roots.get(screen_num) else {
        return false;
    };
    let root = screen.root;

    let net_wm_pid = intern_atom(&conn, b"_NET_WM_PID");
    let net_wm_name = intern_atom(&conn, b"_NET_WM_NAME");
    let utf8_string = intern_atom(&conn, b"UTF8_STRING");
    let Some(win) = find_window_by_pid_and_title(
        &conn,
        root,
        pid,
        title,
        net_wm_pid,
        net_wm_name,
        utf8_string,
    ) else {
        return false;
    };

    apply_non_activating_hints(&conn, win);

    if let Some(win_type_atom) = intern_atom(&conn, b"_NET_WM_WINDOW_TYPE")
        && let Some(utility) = intern_atom(&conn, b"_NET_WM_WINDOW_TYPE_UTILITY")
    {
        let _ = conn.change_property32(
            PropMode::REPLACE,
            win,
            win_type_atom,
            AtomEnum::ATOM,
            &[utility],
        );
    }

    if let Some(net_wm_state) = intern_atom(&conn, b"_NET_WM_STATE") {
        let mut states = Vec::with_capacity(3);
        if let Some(a) = intern_atom(&conn, b"_NET_WM_STATE_ABOVE") {
            states.push(a);
        }
        if let Some(a) = intern_atom(&conn, b"_NET_WM_STATE_SKIP_TASKBAR") {
            states.push(a);
        }
        if let Some(a) = intern_atom(&conn, b"_NET_WM_STATE_SKIP_PAGER") {
            states.push(a);
        }
        if !states.is_empty() {
            let _ = conn.change_property32(
                PropMode::REPLACE,
                win,
                net_wm_state,
                AtomEnum::ATOM,
                &states,
            );
        }
    }

    let width = u32::try_from(bounds.width.max(1)).unwrap_or(1);
    let height = u32::try_from(bounds.height.max(1)).unwrap_or(1);
    let aux = ConfigureWindowAux::new()
        .x(bounds.x)
        .y(bounds.y)
        .width(width)
        .height(height);
    let _ = conn.configure_window(win, &aux);
    let _ = conn.sync();
    true
}

/// Positions a floating utility window on X11, sets `_NET_WM_STATE_ABOVE` / `SKIP_TASKBAR` /
/// `SKIP_PAGER`, and when `non_activating` is `true`, enforces the ICCCM No-Input model
/// (`WM_HINTS.input = 0` and no `WM_TAKE_FOCUS`) so clicking the button or Quick Paste Panel
/// never steals focus from the target app.
pub fn configure_x11_floating_window(
    title: &str,
    pid: u32,
    bounds: WindowBounds,
    non_activating: bool,
) -> bool {
    let Ok((conn, screen_num)) = RustConnection::connect(None) else {
        return false;
    };
    let Some(screen) = conn.setup().roots.get(screen_num) else {
        return false;
    };
    let root = screen.root;

    let net_wm_pid = intern_atom(&conn, b"_NET_WM_PID");
    let net_wm_name = intern_atom(&conn, b"_NET_WM_NAME");
    let utf8_string = intern_atom(&conn, b"UTF8_STRING");
    let Some(win) = find_window_by_pid_and_title(
        &conn,
        root,
        pid,
        title,
        net_wm_pid,
        net_wm_name,
        utf8_string,
    ) else {
        return false;
    };

    if non_activating {
        apply_non_activating_hints(&conn, win);
    }

    if let Some(net_wm_state) = intern_atom(&conn, b"_NET_WM_STATE") {
        let above = intern_atom(&conn, b"_NET_WM_STATE_ABOVE").unwrap_or(0);
        let skip_taskbar = intern_atom(&conn, b"_NET_WM_STATE_SKIP_TASKBAR").unwrap_or(0);
        let skip_pager = intern_atom(&conn, b"_NET_WM_STATE_SKIP_PAGER").unwrap_or(0);
        let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        if above != 0 || skip_taskbar != 0 {
            let msg =
                ClientMessageEvent::new(32, win, net_wm_state, [1, above, skip_taskbar, 1, 0]);
            let _ = conn.send_event(false, root, mask, msg);
        }
        if skip_pager != 0 {
            let msg = ClientMessageEvent::new(32, win, net_wm_state, [1, skip_pager, 0, 1, 0]);
            let _ = conn.send_event(false, root, mask, msg);
        }
    }

    let width = u32::try_from(bounds.width.max(1)).unwrap_or(1);
    let height = u32::try_from(bounds.height.max(1)).unwrap_or(1);
    let aux = ConfigureWindowAux::new()
        .x(bounds.x)
        .y(bounds.y)
        .width(width)
        .height(height)
        .stack_mode(StackMode::ABOVE);
    let _ = conn.configure_window(win, &aux);

    if let Some(moveresize_atom) = intern_atom(&conn, b"_NET_MOVERESIZE_WINDOW") {
        let flags: u32 = 1 | (1 << 8) | (1 << 9) | (1 << 10) | (1 << 11) | (1 << 12);
        let msg = ClientMessageEvent::new(
            32,
            win,
            moveresize_atom,
            [flags, bounds.x as u32, bounds.y as u32, width, height],
        );
        let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        let _ = conn.send_event(false, root, mask, msg);
    }

    let _ = conn.sync();
    true
}

/// Raises (and optionally activates) the X11 window matching `title` and `pid`.
pub fn raise_x11_window(title: &str, pid: u32, activate: bool) -> bool {
    let Ok((conn, screen_num)) = RustConnection::connect(None) else {
        return false;
    };
    let Some(screen) = conn.setup().roots.get(screen_num) else {
        return false;
    };
    let root = screen.root;

    let net_wm_pid = intern_atom(&conn, b"_NET_WM_PID");
    let net_wm_name = intern_atom(&conn, b"_NET_WM_NAME");
    let utf8_string = intern_atom(&conn, b"UTF8_STRING");
    let Some(win) = find_window_by_pid_and_title(
        &conn,
        root,
        pid,
        title,
        net_wm_pid,
        net_wm_name,
        utf8_string,
    ) else {
        return false;
    };

    let _ = conn.configure_window(win, &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE));
    if activate && let Some(net_active) = intern_atom(&conn, b"_NET_ACTIVE_WINDOW") {
        // Source indication 2 (pager) avoids WM focus-stealing suppression when user clicks
        // the Search Window modal barrier or right-clicks the floating button.
        let msg = ClientMessageEvent::new(32, win, net_active, [2, 0, 0, 0, 0]);
        let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        let _ = conn.send_event(false, root, mask, msg);
    }
    let _ = conn.sync();
    true
}

/// Returns `true` when another application's fullscreen window covers `target_bounds` (in X11
/// device pixels) on the current desktop, matching Kotlin `X11Api.isFullscreenOver`.
pub fn is_x11_fullscreen_over(target_bounds: WindowBounds, own_pid: u32) -> bool {
    const ALL_DESKTOPS: u32 = 0xFFFF_FFFF;

    let Ok((conn, screen_num)) = RustConnection::connect(None) else {
        return false;
    };
    let Some(screen) = conn.setup().roots.get(screen_num) else {
        return false;
    };
    let root = screen.root;

    let Some(client_list_stacking) = intern_atom(&conn, b"_NET_CLIENT_LIST_STACKING") else {
        return false;
    };
    let Some(stacking_reply) = conn
        .get_property(false, root, client_list_stacking, AtomEnum::WINDOW, 0, 512)
        .ok()
        .and_then(|c| c.reply().ok())
    else {
        return false;
    };
    let Some(stacking_iter) = stacking_reply.value32() else {
        return false;
    };
    let stacking: Vec<Window> = stacking_iter.collect();
    if stacking.is_empty() {
        return false;
    }

    let current_desktop = intern_atom(&conn, b"_NET_CURRENT_DESKTOP").and_then(|atom| {
        conn.get_property(false, root, atom, AtomEnum::CARDINAL, 0, 1)
            .ok()?
            .reply()
            .ok()?
            .value32()?
            .next()
    });
    let net_wm_desktop = intern_atom(&conn, b"_NET_WM_DESKTOP");
    let net_wm_state = intern_atom(&conn, b"_NET_WM_STATE");
    let net_wm_state_hidden = intern_atom(&conn, b"_NET_WM_STATE_HIDDEN");
    let net_wm_state_fullscreen = intern_atom(&conn, b"_NET_WM_STATE_FULLSCREEN");
    let net_wm_state_above = intern_atom(&conn, b"_NET_WM_STATE_ABOVE");
    let net_wm_window_type = intern_atom(&conn, b"_NET_WM_WINDOW_TYPE");
    let type_desktop = intern_atom(&conn, b"_NET_WM_WINDOW_TYPE_DESKTOP");
    let type_dock = intern_atom(&conn, b"_NET_WM_WINDOW_TYPE_DOCK");
    let net_wm_pid = intern_atom(&conn, b"_NET_WM_PID");

    let mut windows = Vec::new();
    // _NET_CLIENT_LIST_STACKING runs bottom-to-top; walk front-to-back.
    for &win in stacking.iter().rev() {
        if let Some(pid_atom) = net_wm_pid
            && let Some(pid) = read_u32_prop(&conn, win, pid_atom, AtomEnum::CARDINAL)
            && pid == own_pid
        {
            continue;
        }
        if let (Some(desk_atom), Some(cur_desk)) = (net_wm_desktop, current_desktop)
            && let Some(win_desk) = read_u32_prop(&conn, win, desk_atom, AtomEnum::CARDINAL)
            && win_desk != ALL_DESKTOPS
            && win_desk != cur_desk
        {
            continue;
        }
        let states = net_wm_state
            .map(|a| read_u32_list(&conn, win, a, AtomEnum::ATOM))
            .unwrap_or_default();
        if net_wm_state_hidden.is_some_and(|a| states.contains(&a)) {
            continue;
        }
        let types = net_wm_window_type
            .map(|a| read_u32_list(&conn, win, a, AtomEnum::ATOM))
            .unwrap_or_default();
        if type_desktop.is_some_and(|a| types.contains(&a))
            || type_dock.is_some_and(|a| types.contains(&a))
        {
            continue;
        }
        let Some(bounds) = query_window_root_bounds(&conn, root, win) else {
            continue;
        };
        if !bounds_intersect(bounds, target_bounds) {
            continue;
        }
        let is_transient = read_u32_prop(
            &conn,
            win,
            AtomEnum::WM_TRANSIENT_FOR.into(),
            AtomEnum::WINDOW,
        )
        .is_some_and(|w| w != 0);
        let is_fullscreen = net_wm_state_fullscreen.is_some_and(|a| states.contains(&a));
        let is_above = net_wm_state_above.is_some_and(|a| states.contains(&a));
        windows.push(StackedWindow {
            fullscreen: is_fullscreen,
            ordinary: !is_transient && !is_above,
        });
    }

    is_fullscreen_on_top(&windows)
}

#[derive(Debug, Default)]
struct StationaryNudgeTracker {
    last_pos: Option<(i16, i16)>,
    nudges_at_pos: u8,
}

impl StationaryNudgeTracker {
    fn reset(&mut self) {
        self.last_pos = None;
        self.nudges_at_pos = 0;
    }

    /// Records the latest pointer position and returns `true` when the pointer has stayed
    /// stationary at the same coordinates within the per-stop nudge budget.
    fn observe(&mut self, pos: (i16, i16)) -> bool {
        if self.last_pos == Some(pos) {
            if self.nudges_at_pos < MAX_STATIONARY_NUDGES {
                self.nudges_at_pos += 1;
                true
            } else {
                false
            }
        } else {
            self.last_pos = Some(pos);
            self.nudges_at_pos = 0;
            false
        }
    }
}

fn pack_xdnd_position_coords(x: i16, y: i16) -> Option<u32> {
    let ux = u16::try_from(x).ok()?;
    let uy = u16::try_from(y).ok()?;
    Some((u32::from(ux) << 16) | u32::from(uy))
}

enum TopLevelHit {
    ExternalXdnd(Window, Window),
    Occluded,
    PassThrough,
}

/// Lightweight X11 XDND `XdndPosition` heartbeat for active GTK4 drags.
///
/// Works around a GTK4 X11 + Chromium/Electron interaction where GTK4 drops intermediate
/// `MotionNotify` events during `GDK_DRAG_STATUS_MOTION_WAIT` without flushing the final pointer
/// position, and Chromium's `WebContentsViewAura` evaluates HTML `<input>` / `<textarea>` drop
/// eligibility asynchronously via Blink IPC so the first `XdndPosition` returns a stale
/// `action = None` and Blink's subsequent `UpdateDragOperation(kCopy)` never pushes a follow-up
/// `XdndStatus` until another `XdndPosition` arrives.
///
/// When the pointer stops moving and GTK4 still reports no accepted drag action, this heartbeat
/// sends up to [`MAX_STATIONARY_NUDGES`] standard `XdndPosition` client messages from GTK4's
/// `XdndSelection` owner (`ipc_window`) to the topmost external `XdndAware` window under the
/// pointer so the target replies with its updated `XdndStatus`.
pub struct X11XdndHeartbeat {
    conn: RustConnection,
    root: Window,
    own_pid: u32,
    ipc_window: Window,
    xdnd_selection: u32,
    xdnd_aware: u32,
    xdnd_proxy: u32,
    xdnd_position: u32,
    xdnd_action_copy: u32,
    net_wm_pid: Option<u32>,
    wm_state: Option<u32>,
    tracker: StationaryNudgeTracker,
}

impl X11XdndHeartbeat {
    /// Captures the active GTK4 X11 drag session by reading the current `XdndSelection` owner.
    ///
    /// Callers should call `drag.display().sync()` first so GTK4's `XSetSelectionOwner` request
    /// has been processed by the X server before this separate `x11rb` connection queries it.
    pub fn capture_active_drag(own_pid: u32) -> Option<Self> {
        let (conn, screen_num) = RustConnection::connect(None).ok()?;
        let root = conn.setup().roots.get(screen_num)?.root;

        let xdnd_selection = intern_atom(&conn, b"XdndSelection")?;
        let xdnd_aware = intern_atom(&conn, b"XdndAware")?;
        let xdnd_proxy = intern_atom(&conn, b"XdndProxy")?;
        let xdnd_position = intern_atom(&conn, b"XdndPosition")?;
        let xdnd_action_copy = intern_atom(&conn, b"XdndActionCopy")?;
        let net_wm_pid = intern_atom(&conn, b"_NET_WM_PID");
        let wm_state = intern_atom(&conn, b"WM_STATE");

        let ipc_window = conn
            .get_selection_owner(xdnd_selection)
            .ok()?
            .reply()
            .ok()?
            .owner;
        if ipc_window == x11rb::NONE {
            return None;
        }

        Some(Self {
            conn,
            root,
            own_pid,
            ipc_window,
            xdnd_selection,
            xdnd_aware,
            xdnd_proxy,
            xdnd_position,
            xdnd_action_copy,
            net_wm_pid,
            wm_state,
            tracker: StationaryNudgeTracker::default(),
        })
    }

    /// Resets the per-stop stationary nudge budget (called whenever GTK4 already has an accepted
    /// drag action so hovering out and back starts fresh).
    pub fn reset_stationary(&mut self) {
        self.tracker.reset();
    }

    /// Polls pointer state and sends a bounded `XdndPosition` nudge when stationary over an
    /// external `XdndAware` window.
    ///
    /// Returns `true` while the captured drag session is still active, or `false` once
    /// `XdndSelection` ownership changes, pointer buttons are released, or the X11 connection
    /// drops (signaling the caller to stop the timer).
    pub fn tick(&mut self) -> bool {
        let Some(owner) = self
            .conn
            .get_selection_owner(self.xdnd_selection)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| r.owner)
        else {
            return false;
        };
        if owner != self.ipc_window {
            return false;
        }

        let Some(pointer) = self
            .conn
            .query_pointer(self.root)
            .ok()
            .and_then(|c| c.reply().ok())
        else {
            return false;
        };
        let drag_buttons = KeyButMask::BUTTON1 | KeyButMask::BUTTON2 | KeyButMask::BUTTON3;
        if !pointer.mask.intersects(drag_buttons) {
            return false;
        }

        let pos = (pointer.root_x, pointer.root_y);
        if !self.tracker.observe(pos) {
            return true;
        }

        let Some(packed_coords) = pack_xdnd_position_coords(pos.0, pos.1) else {
            return true;
        };
        let Some((target_window, send_to)) = self.find_external_xdnd_target_at(pos.0, pos.1) else {
            return true;
        };

        let msg = ClientMessageEvent::new(
            32,
            target_window,
            self.xdnd_position,
            [
                self.ipc_window,
                0,
                packed_coords,
                x11rb::CURRENT_TIME,
                self.xdnd_action_copy,
            ],
        );
        let _ = self
            .conn
            .send_event(false, send_to, EventMask::NO_EVENT, msg);
        let _ = self.conn.flush();
        true
    }

    fn find_external_xdnd_target_at(&self, root_x: i16, root_y: i16) -> Option<(Window, Window)> {
        let tree = self.conn.query_tree(self.root).ok()?.reply().ok()?;
        let px = i32::from(root_x);
        let py = i32::from(root_y);

        // `tree.children` is stacked bottom-to-top; inspect topmost viewable windows first.
        for &top in tree.children.iter().rev() {
            let Some(attrs) = self
                .conn
                .get_window_attributes(top)
                .ok()
                .and_then(|c| c.reply().ok())
            else {
                continue;
            };
            if attrs.map_state != MapState::VIEWABLE || attrs.class != WindowClass::INPUT_OUTPUT {
                continue;
            }
            let Some(geom) = self
                .conn
                .get_geometry(top)
                .ok()
                .and_then(|c| c.reply().ok())
            else {
                continue;
            };
            let gx = i32::from(geom.x);
            let gy = i32::from(geom.y);
            let border = i32::from(geom.border_width);
            let gw = i32::from(geom.width) + border * 2;
            let gh = i32::from(geom.height) + border * 2;
            if px < gx || px >= gx + gw || py < gy || py >= gy + gh {
                continue;
            }

            let rel_x = px - gx - border;
            let rel_y = py - gy - border;
            match self.inspect_top_level_window(top, attrs.override_redirect, rel_x, rel_y) {
                TopLevelHit::ExternalXdnd(target, send_to) => return Some((target, send_to)),
                TopLevelHit::Occluded => return None,
                TopLevelHit::PassThrough => continue,
            }
        }
        None
    }

    fn inspect_top_level_window(
        &self,
        top: Window,
        top_override_redirect: bool,
        rel_x: i32,
        rel_y: i32,
    ) -> TopLevelHit {
        if top_override_redirect {
            // Override-redirect top-level windows owned by our own process (such as GTK4's
            // floating `GtkDragIcon` directly under the cursor) must pass through without
            // occluding the real drop target beneath them.
            if self.is_own_process_window(top) {
                return TopLevelHit::PassThrough;
            }
            // Other override-redirect top-level windows may be reparenting WM frames (e.g. i3,
            // AwesomeWM, Mutter/Openbox frames) hosting a managed client child, or unmanaged
            // popups/tooltips. Never treat the override-redirect shell itself as a drop target
            // or occluder; descend into its children to check for a managed client window.
        } else {
            if self.is_own_process_window(top) {
                return TopLevelHit::Occluded;
            }
            if let Some((target, send_to)) = self.resolve_xdnd_target(top) {
                return TopLevelHit::ExternalXdnd(target, send_to);
            }
            if self.has_wm_state(top) {
                return TopLevelHit::Occluded;
            }
        }

        // Reparenting WMs (Mutter, KWin X11, Openbox, Xfwm4, i3, AwesomeWM) host the real client
        // window inside a frame window; BFS viewable children top-to-bottom containing
        // `(rel_x, rel_y)` so direct client windows at depth 1 are found before deeper subwindows.
        let mut queue = VecDeque::from([(top, rel_x, rel_y, 0u8)]);
        let mut visited = 0usize;
        let mut saw_client = false;

        while let Some((parent, px, py, depth)) = queue.pop_front() {
            if depth >= 4 || visited >= 64 {
                continue;
            }
            let Some(tree) = self
                .conn
                .query_tree(parent)
                .ok()
                .and_then(|c| c.reply().ok())
            else {
                continue;
            };
            // `tree.children` is stacked bottom-to-top; inspect topmost children first.
            for &child in tree.children.iter().rev() {
                visited += 1;
                if visited > 64 {
                    break;
                }
                let Some(attrs) = self
                    .conn
                    .get_window_attributes(child)
                    .ok()
                    .and_then(|c| c.reply().ok())
                else {
                    continue;
                };
                if attrs.map_state != MapState::VIEWABLE || attrs.class != WindowClass::INPUT_OUTPUT
                {
                    continue;
                }
                let Some(geom) = self
                    .conn
                    .get_geometry(child)
                    .ok()
                    .and_then(|c| c.reply().ok())
                else {
                    continue;
                };
                let cx = i32::from(geom.x);
                let cy = i32::from(geom.y);
                let cborder = i32::from(geom.border_width);
                let cw = i32::from(geom.width) + cborder * 2;
                let ch = i32::from(geom.height) + cborder * 2;
                if px < cx || px >= cx + cw || py < cy || py >= cy + ch {
                    continue;
                }
                if !attrs.override_redirect {
                    if self.is_own_process_window(child) {
                        return TopLevelHit::Occluded;
                    }
                    if let Some((target, send_to)) = self.resolve_xdnd_target(child) {
                        return TopLevelHit::ExternalXdnd(target, send_to);
                    }
                    if self.has_wm_state(child) {
                        saw_client = true;
                        continue;
                    }
                } else if self.is_own_process_window(child) {
                    continue;
                }
                queue.push_back((child, px - cx - cborder, py - cy - cborder, depth + 1));
            }
        }

        if saw_client {
            TopLevelHit::Occluded
        } else {
            TopLevelHit::PassThrough
        }
    }

    fn resolve_xdnd_target(&self, win: Window) -> Option<(Window, Window)> {
        if let Some(proxy) = read_u32_prop(&self.conn, win, self.xdnd_proxy, AtomEnum::WINDOW)
            && proxy != x11rb::NONE
            && read_u32_prop(&self.conn, proxy, self.xdnd_proxy, AtomEnum::WINDOW) == Some(proxy)
            && self
                .xdnd_aware_version(proxy)
                .is_some_and(|v| v >= MIN_XDND_VERSION)
        {
            return Some((win, proxy));
        }
        self.xdnd_aware_version(win)
            .filter(|&v| v >= MIN_XDND_VERSION)
            .map(|_| (win, win))
    }

    fn xdnd_aware_version(&self, win: Window) -> Option<u32> {
        read_u32_prop(&self.conn, win, self.xdnd_aware, AtomEnum::ANY)
    }

    fn is_own_process_window(&self, win: Window) -> bool {
        self.net_wm_pid
            .and_then(|atom| read_u32_prop(&self.conn, win, atom, AtomEnum::CARDINAL))
            .is_some_and(|pid| pid == self.own_pid)
    }

    fn has_wm_state(&self, win: Window) -> bool {
        self.wm_state
            .and_then(|atom| {
                self.conn
                    .get_property(false, win, atom, AtomEnum::ANY, 0, 1)
                    .ok()?
                    .reply()
                    .ok()
            })
            .is_some_and(|r| r.value_len > 0)
    }
}

fn apply_non_activating_hints(conn: &RustConnection, win: Window) {
    // 1. ICCCM WM_HINTS: InputHint flag (bit 0) = 1, input = False (0).
    let mut hints = [0u32; 9];
    if let Some(existing) = conn
        .get_property(false, win, AtomEnum::WM_HINTS, AtomEnum::WM_HINTS, 0, 9)
        .ok()
        .and_then(|c| c.reply().ok())
        .and_then(|r| r.value32().map(|it| it.collect::<Vec<u32>>()))
    {
        for (dst, src) in hints.iter_mut().zip(existing.iter()) {
            *dst = *src;
        }
    }
    hints[0] |= 1; // InputHint flag
    hints[1] = 0; // input = False
    let _ = conn.change_property32(
        PropMode::REPLACE,
        win,
        AtomEnum::WM_HINTS,
        AtomEnum::WM_HINTS,
        &hints,
    );

    // 2. Remove WM_TAKE_FOCUS from WM_PROTOCOLS so the window uses ICCCM "No Input" mode
    //    instead of "Globally Active" (which still lets WMs focus-switch on MapWindow).
    if let (Some(wm_protocols), Some(wm_take_focus)) = (
        intern_atom(conn, b"WM_PROTOCOLS"),
        intern_atom(conn, b"WM_TAKE_FOCUS"),
    ) {
        let protocols = read_u32_list(conn, win, wm_protocols, AtomEnum::ATOM);
        if protocols.contains(&wm_take_focus) {
            let filtered: Vec<u32> = protocols
                .into_iter()
                .filter(|&a| a != wm_take_focus)
                .collect();
            let _ = conn.change_property32(
                PropMode::REPLACE,
                win,
                wm_protocols,
                AtomEnum::ATOM,
                &filtered,
            );
        }
    }
}

fn query_window_root_bounds(
    conn: &RustConnection,
    root: Window,
    win: Window,
) -> Option<WindowBounds> {
    let geom = conn.get_geometry(win).ok()?.reply().ok()?;
    let translated = conn
        .translate_coordinates(win, root, 0, 0)
        .ok()?
        .reply()
        .ok()?;
    let width = i32::from(geom.width);
    let height = i32::from(geom.height);
    (width > 0 && height > 0).then_some(WindowBounds {
        x: i32::from(translated.dst_x),
        y: i32::from(translated.dst_y),
        width,
        height,
    })
}

fn bounds_intersect(a: WindowBounds, b: WindowBounds) -> bool {
    a.x < b.x + b.width && a.x + a.width > b.x && a.y < b.y + b.height && a.y + a.height > b.y
}

fn read_u32_prop(
    conn: &RustConnection,
    win: Window,
    atom: u32,
    prop_type: AtomEnum,
) -> Option<u32> {
    conn.get_property(false, win, atom, prop_type, 0, 1)
        .ok()?
        .reply()
        .ok()?
        .value32()?
        .next()
}

fn read_u32_list(conn: &RustConnection, win: Window, atom: u32, prop_type: AtomEnum) -> Vec<u32> {
    conn.get_property(false, win, atom, prop_type, 0, 32)
        .ok()
        .and_then(|c| c.reply().ok())
        .and_then(|r| r.value32().map(|it| it.collect()))
        .unwrap_or_default()
}

fn intern_atom(conn: &RustConnection, name: &[u8]) -> Option<u32> {
    conn.intern_atom(false, name)
        .ok()?
        .reply()
        .ok()
        .map(|r| r.atom)
        .filter(|&a| a != 0)
}

fn find_window_by_pid_and_title(
    conn: &RustConnection,
    root: Window,
    target_pid: u32,
    target_title: &str,
    net_wm_pid: Option<u32>,
    net_wm_name: Option<u32>,
    utf8_string: Option<u32>,
) -> Option<Window> {
    let mut stack = vec![root];
    let mut visited = 0usize;
    while let Some(win) = stack.pop() {
        visited += 1;
        if visited > 4096 {
            break;
        }
        let Some(tree) = conn.query_tree(win).ok().and_then(|c| c.reply().ok()) else {
            continue;
        };
        for &child in &tree.children {
            if window_matches(
                conn,
                child,
                target_pid,
                target_title,
                net_wm_pid,
                net_wm_name,
                utf8_string,
            ) {
                return Some(child);
            }
            stack.push(child);
        }
    }
    None
}

fn window_matches(
    conn: &RustConnection,
    win: Window,
    target_pid: u32,
    target_title: &str,
    net_wm_pid: Option<u32>,
    net_wm_name: Option<u32>,
    utf8_string: Option<u32>,
) -> bool {
    let title_ok =
        read_window_title(conn, win, net_wm_name, utf8_string).is_some_and(|t| t == target_title);
    if !title_ok {
        return false;
    }
    if let Some(pid_atom) = net_wm_pid
        && let Some(reply) = conn
            .get_property(false, win, pid_atom, AtomEnum::CARDINAL, 0, 1)
            .ok()
            .and_then(|c| c.reply().ok())
        && let Some(pid) = reply.value32().and_then(|mut it| it.next())
    {
        return pid == target_pid;
    }
    // Fallback if WM did not set _NET_WM_PID yet: title matched uniquely.
    true
}

fn read_window_title(
    conn: &RustConnection,
    win: Window,
    net_wm_name: Option<u32>,
    utf8_string: Option<u32>,
) -> Option<String> {
    if let (Some(name_atom), Some(utf8_atom)) = (net_wm_name, utf8_string)
        && let Some(reply) = conn
            .get_property(false, win, name_atom, utf8_atom, 0, 256)
            .ok()
            .and_then(|c| c.reply().ok())
        && !reply.value.is_empty()
        && let Ok(s) = String::from_utf8(reply.value)
    {
        return Some(s);
    }
    if let Some(reply) = conn
        .get_property(false, win, AtomEnum::WM_NAME, AtomEnum::STRING, 0, 256)
        .ok()
        .and_then(|c| c.reply().ok())
        && !reply.value.is_empty()
    {
        return Some(String::from_utf8_lossy(&reply.value).into_owned());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_wm_class_prefers_class_name_and_falls_back_to_instance() {
        assert_eq!(
            parse_wm_class(b"navigator\0firefox\0").as_deref(),
            Some("firefox")
        );
        assert_eq!(
            parse_wm_class(b"gnome-terminal-server\0Gnome-terminal\0").as_deref(),
            Some("Gnome-terminal")
        );
        assert_eq!(parse_wm_class(b"alacritty\0").as_deref(), Some("alacritty"));
        assert_eq!(parse_wm_class(b"\0\0"), None);
        assert_eq!(parse_wm_class(b""), None);
    }

    #[test]
    fn any_keycode_pressed_reads_x11_keymap_bit_layout() {
        let mut keymap = [0u8; 32];
        // Keycode 37 (Control_L): byte 4, bit 5 (37 / 8 = 4, 37 % 8 = 5).
        keymap[4] = 1 << 5;
        assert!(any_keycode_pressed(&keymap, &[37]));
        assert!(any_keycode_pressed(&keymap, &[50, 37]));
        assert!(!any_keycode_pressed(&keymap, &[50, 64, 105]));
        assert!(!any_keycode_pressed(&keymap, &[]));
    }

    #[test]
    fn pack_xdnd_position_coords_encodes_non_negative_root_xy() {
        assert_eq!(pack_xdnd_position_coords(0, 0), Some(0));
        assert_eq!(
            pack_xdnd_position_coords(1280, 720),
            Some((1280u32 << 16) | 720u32)
        );
        assert_eq!(
            pack_xdnd_position_coords(3840, 2160),
            Some((3840u32 << 16) | 2160u32)
        );
        assert_eq!(pack_xdnd_position_coords(-1, 100), None);
        assert_eq!(pack_xdnd_position_coords(100, -1), None);
    }

    #[test]
    fn stationary_nudge_tracker_bounds_nudges_per_stop_and_resets_on_move() {
        let mut tracker = StationaryNudgeTracker::default();
        // First observation at a position never nudges immediately while moving.
        assert!(!tracker.observe((400, 300)));
        for _ in 0..MAX_STATIONARY_NUDGES {
            assert!(tracker.observe((400, 300)));
        }
        // Budget exhausted at the same coordinates until the pointer moves.
        assert!(!tracker.observe((400, 300)));
        assert!(!tracker.observe((400, 300)));

        // Moving to new coordinates resets the budget.
        assert!(!tracker.observe((405, 300)));
        assert!(tracker.observe((405, 300)));

        // Explicit reset (e.g. target accepted drag) clears history so the next stop starts fresh.
        tracker.reset();
        assert!(!tracker.observe((405, 300)));
        assert!(tracker.observe((405, 300)));
    }

    #[test]
    #[ignore = "requires live X11 display with XTEST (run under Xvfb -noreset)"]
    fn xvfb_live_inject_x11_paste_keycodes_syncs_and_leaves_no_stuck_keys() {
        let (conn, _) = RustConnection::connect(None)
            .expect("live X11 display required for Xvfb XTEST regression test");
        conn.xtest_get_version(2, 2)
            .expect("XTEST get_version request")
            .reply()
            .expect("XTEST extension must be available on test X11 server");
        // Standard evdev keycodes: Control_L (37) + V (55).
        let chord = [37u8, 55u8];
        for iter in 0..3 {
            inject_x11_paste_keycodes(&chord)
                .unwrap_or_else(|e| panic!("inject_x11_paste_keycodes failed on iter {iter}: {e}"));
            let reply = conn
                .query_keymap()
                .expect("query_keymap request")
                .reply()
                .expect("query_keymap reply");
            assert!(
                !any_keycode_pressed(&reply.keys, &chord),
                "XTEST paste injection left keycodes stuck pressed on iter {iter}"
            );
        }
    }
}
