//! Native Wayland `zwlr_layer_shell_v1` integration (via statically vendored `gtk4-layer-shell`)
//! and Wayland CSD borderless fallback for KDE Plasma / wlroots / GNOME.
//!
//! - On compositors advertising `zwlr_layer_shell_v1` (KDE Plasma 5.27/6, Sway, Hyprland, COSMIC,
//!   Wayfire, River, Labwc, Niri), Search Window, Floating Paste Panel Button, Paste Panel,
//!   Context Menu, and Bubble Editor are realized as borderless layer surfaces with explicit edge
//!   anchors and margins.
//! - On Wayland compositors without `zwlr_layer_shell_v1` (such as GNOME Shell), borderless
//!   `xdg_toplevel` windows attach an empty hidden `titlebar` with `decorated(true)` so GTK4
//!   negotiates client-side decorations (`mode = CLIENT`) instead of requesting KWin server-side
//!   titlebars (`mode = SERVER`).
//! - On X11, existing EWMH/Motif undecorated positioning in `x11_window` remains untouched.

use std::ffi::{CString, c_char, c_int};

use gtk4::gdk;
use gtk4::glib::translate::ToGlibPtr;
use gtk4::prelude::*;

use crate::controllers::session::DisplayServer;
use crate::layout_metrics::WindowBounds;
use crate::stores::bubble_editor_store::BubbleLayerPlacement;

/// Layer-shell z-order layer (`GtkLayerShellLayer`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layer {
    Background = 0,
    Bottom = 1,
    Top = 2,
    Overlay = 3,
}

/// Screen edge for anchoring and margins (`GtkLayerShellEdge`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    Left = 0,
    Right = 1,
    Top = 2,
    Bottom = 3,
}

/// Keyboard focus interactivity mode (`GtkLayerShellKeyboardMode`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyboardMode {
    None = 0,
    Exclusive = 1,
    OnDemand = 2,
}

#[cfg(target_os = "linux")]
mod ffi {
    use super::{Edge, KeyboardMode, Layer};
    use std::ffi::{c_char, c_int, c_uint};

    unsafe extern "C" {
        pub fn gtk_layer_is_supported() -> c_int;
        pub fn gtk_layer_get_protocol_version() -> c_uint;
        pub fn gtk_layer_init_for_window(window: *mut gtk4::ffi::GtkWindow);
        pub fn gtk_layer_is_layer_window(window: *mut gtk4::ffi::GtkWindow) -> c_int;
        pub fn gtk_layer_set_namespace(
            window: *mut gtk4::ffi::GtkWindow,
            name_space: *const c_char,
        );
        pub fn gtk_layer_set_layer(window: *mut gtk4::ffi::GtkWindow, layer: Layer);
        pub fn gtk_layer_set_monitor(
            window: *mut gtk4::ffi::GtkWindow,
            monitor: *mut gtk4::gdk::ffi::GdkMonitor,
        );
        pub fn gtk_layer_get_monitor(
            window: *mut gtk4::ffi::GtkWindow,
        ) -> *mut gtk4::gdk::ffi::GdkMonitor;
        pub fn gtk_layer_set_anchor(
            window: *mut gtk4::ffi::GtkWindow,
            edge: Edge,
            anchor_to_edge: c_int,
        );
        pub fn gtk_layer_set_margin(
            window: *mut gtk4::ffi::GtkWindow,
            edge: Edge,
            margin_size: c_int,
        );
        pub fn gtk_layer_set_exclusive_zone(
            window: *mut gtk4::ffi::GtkWindow,
            exclusive_zone: c_int,
        );
        pub fn gtk_layer_set_keyboard_mode(window: *mut gtk4::ffi::GtkWindow, mode: KeyboardMode);
        pub fn cp_layer_query_usable_size(
            monitor: *mut gtk4::gdk::ffi::GdkMonitor,
            out_width: *mut c_int,
            out_height: *mut c_int,
        ) -> c_int;
    }
}

/// Returns `true` when running on a Wayland compositor exposing `zwlr_layer_shell_v1`.
pub fn is_supported() -> bool {
    #[cfg(target_os = "linux")]
    {
        // SAFETY: `gtk_layer_is_supported` only queries the active GDK Wayland display; returns
        // FALSE cleanly when running on X11 or without a layer-shell global.
        unsafe { ffi::gtk_layer_is_supported() != 0 }
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

/// Returns the compositor's advertised `zwlr_layer_shell_v1` protocol version, or `0` if unsupported.
pub fn protocol_version() -> u32 {
    #[cfg(target_os = "linux")]
    {
        // SAFETY: C API returns 0 when unsupported.
        unsafe { ffi::gtk_layer_get_protocol_version() }
    }
    #[cfg(not(target_os = "linux"))]
    {
        0
    }
}

/// Selects the appropriate interactive keyboard focus mode for a `zwlr_layer_shell_v1` version.
///
/// Protocol v4 introduced `ON_DEMAND`; v1–v3 compositors (including KDE Plasma 5.27) only support
/// `NONE` and `EXCLUSIVE`.
pub fn interactive_keyboard_mode_for_protocol(version: u32) -> KeyboardMode {
    if version >= 4 {
        KeyboardMode::OnDemand
    } else {
        KeyboardMode::Exclusive
    }
}

/// Returns the interactive keyboard mode supported by the active compositor.
pub fn interactive_keyboard_mode() -> KeyboardMode {
    interactive_keyboard_mode_for_protocol(protocol_version())
}

/// Initializes `window` as a Wayland layer-shell surface. Must be called before realization.
pub fn init_for_window(window: &impl IsA<gtk4::Window>) {
    #[cfg(target_os = "linux")]
    {
        let ptr: *mut gtk4::ffi::GtkWindow = window.as_ref().to_glib_none().0;
        // SAFETY: `ptr` is a valid non-null `GtkWindow*` owned by `window`.
        unsafe { ffi::gtk_layer_init_for_window(ptr) };
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = window;
    }
}

/// Returns `true` if `window` has been initialized as a Wayland layer-shell surface.
pub fn is_layer_window(window: &impl IsA<gtk4::Window>) -> bool {
    #[cfg(target_os = "linux")]
    {
        let ptr: *mut gtk4::ffi::GtkWindow = window.as_ref().to_glib_none().0;
        // SAFETY: `ptr` is a valid non-null `GtkWindow*`.
        unsafe { ffi::gtk_layer_is_layer_window(ptr) != 0 }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = window;
        false
    }
}

pub fn set_namespace(window: &impl IsA<gtk4::Window>, namespace: &str) {
    #[cfg(target_os = "linux")]
    {
        if let Ok(cstr) = CString::new(namespace) {
            let ptr: *mut gtk4::ffi::GtkWindow = window.as_ref().to_glib_none().0;
            // SAFETY: `gtk_layer_set_namespace` copies `cstr` immediately.
            unsafe { ffi::gtk_layer_set_namespace(ptr, cstr.as_ptr() as *const c_char) };
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (window, namespace);
    }
}

pub fn set_layer(window: &impl IsA<gtk4::Window>, layer: Layer) {
    #[cfg(target_os = "linux")]
    {
        let ptr: *mut gtk4::ffi::GtkWindow = window.as_ref().to_glib_none().0;
        // SAFETY: `ptr` is a valid `GtkWindow*`.
        unsafe { ffi::gtk_layer_set_layer(ptr, layer) };
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (window, layer);
    }
}

pub fn set_monitor(window: &impl IsA<gtk4::Window>, monitor: Option<&gdk::Monitor>) {
    #[cfg(target_os = "linux")]
    {
        let win_ptr: *mut gtk4::ffi::GtkWindow = window.as_ref().to_glib_none().0;
        let mon_ptr: *mut gdk::ffi::GdkMonitor = monitor
            .map(|m| m.to_glib_none().0)
            .unwrap_or(std::ptr::null_mut());
        // SAFETY: `gtk_layer_get_monitor` returns the currently bound `GdkMonitor*` (or NULL).
        // Avoid redundant signal churn when the monitor has not changed.
        if unsafe { ffi::gtk_layer_get_monitor(win_ptr) } == mon_ptr {
            return;
        }
        // SAFETY: `gtk_layer_set_monitor` accepts NULL to let the compositor choose the output.
        unsafe { ffi::gtk_layer_set_monitor(win_ptr, mon_ptr) };
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (window, monitor);
    }
}

pub fn set_anchor(window: &impl IsA<gtk4::Window>, edge: Edge, anchored: bool) {
    #[cfg(target_os = "linux")]
    {
        let ptr: *mut gtk4::ffi::GtkWindow = window.as_ref().to_glib_none().0;
        // SAFETY: `ptr` is a valid `GtkWindow*`.
        unsafe { ffi::gtk_layer_set_anchor(ptr, edge, c_int::from(anchored)) };
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (window, edge, anchored);
    }
}

pub fn set_margin(window: &impl IsA<gtk4::Window>, edge: Edge, margin: i32) {
    #[cfg(target_os = "linux")]
    {
        let ptr: *mut gtk4::ffi::GtkWindow = window.as_ref().to_glib_none().0;
        // SAFETY: `ptr` is a valid `GtkWindow*`.
        unsafe { ffi::gtk_layer_set_margin(ptr, edge, margin as c_int) };
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (window, edge, margin);
    }
}

pub fn set_exclusive_zone(window: &impl IsA<gtk4::Window>, zone: i32) {
    #[cfg(target_os = "linux")]
    {
        let ptr: *mut gtk4::ffi::GtkWindow = window.as_ref().to_glib_none().0;
        // SAFETY: `ptr` is a valid `GtkWindow*`.
        unsafe { ffi::gtk_layer_set_exclusive_zone(ptr, zone as c_int) };
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (window, zone);
    }
}

pub fn set_keyboard_mode(window: &impl IsA<gtk4::Window>, mode: KeyboardMode) {
    #[cfg(target_os = "linux")]
    {
        let ptr: *mut gtk4::ffi::GtkWindow = window.as_ref().to_glib_none().0;
        // SAFETY: `ptr` is a valid `GtkWindow*`.
        unsafe { ffi::gtk_layer_set_keyboard_mode(ptr, mode) };
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (window, mode);
    }
}

/// Ensures an undecorated window never gets a compositor-drawn server-side titlebar on Wayland
/// (e.g., KDE KWin draws a Breeze titlebar when GTK4 sends `org_kde_kwin_server_decoration`
/// `mode = SERVER` for `decorated(false)` `xdg_toplevel` windows).
///
/// Using `decorated(true)` with an empty hidden `titlebar` forces GTK4 into CSD `mode = CLIENT`
/// with a 0 px titlebar. Layer-shell surfaces and X11 windows remain `decorated(false)`.
pub fn apply_borderless_window_chrome(
    window: &impl IsA<gtk4::Window>,
    display_server: DisplayServer,
) {
    if display_server == DisplayServer::Wayland && !is_layer_window(window) {
        window.set_decorated(true);
        let empty_titlebar = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        empty_titlebar.set_visible(false);
        window.set_titlebar(Some(&empty_titlebar));
    } else {
        window.set_decorated(false);
    }
}

/// Configures the Search Window as a bottom-docked, full-width, borderless layer surface when
/// supported, or falls back to borderless CSD / X11 undecorated chrome otherwise.
///
/// Returns `true` if `zwlr_layer_shell_v1` was activated on `window`.
pub fn configure_bottom_docked_search_window(
    window: &impl IsA<gtk4::Window>,
    display_server: DisplayServer,
) -> bool {
    if display_server == DisplayServer::Wayland && is_supported() {
        init_for_window(window);
        set_namespace(window, "crosspaste-search");
        set_layer(window, Layer::Top);
        set_anchor(window, Edge::Bottom, true);
        set_anchor(window, Edge::Left, true);
        set_anchor(window, Edge::Right, true);
        set_anchor(window, Edge::Top, false);
        set_exclusive_zone(window, 0);
        set_keyboard_mode(window, interactive_keyboard_mode());
        window.set_decorated(false);
        // Layer surfaces anchored to opposite edges (`Left | Right`) require `resizable(true)` so
        // GTK4 honors the compositor's stretched output width in `configure` instead of pinning to
        // minimum content width. Users cannot manually resize layer surfaces.
        window.set_resizable(true);
        true
    } else {
        apply_borderless_window_chrome(window, display_server);
        false
    }
}

/// Configures a floating window (edge button, quick paste panel, or context menu) anchored from
/// the top-left corner via `Edge::Top` + `Edge::Left` margins when layer-shell is supported.
///
/// When `monitor` is `Some`, binds the layer surface to that output before mapping so the
/// compositor places the surface on the exact monitor used to calculate `left_margin`/`top_margin`.
#[allow(clippy::too_many_arguments)]
pub fn configure_top_left_floating_window(
    window: &impl IsA<gtk4::Window>,
    display_server: DisplayServer,
    layer: Layer,
    namespace: &str,
    keyboard_mode: KeyboardMode,
    monitor: Option<&gdk::Monitor>,
    left_margin: i32,
    top_margin: i32,
) -> bool {
    if display_server == DisplayServer::Wayland && is_supported() {
        init_for_window(window);
        set_namespace(window, namespace);
        set_layer(window, layer);
        set_monitor(window, monitor);
        set_anchor(window, Edge::Top, true);
        set_anchor(window, Edge::Left, true);
        set_anchor(window, Edge::Right, false);
        set_anchor(window, Edge::Bottom, false);
        set_exclusive_zone(window, 0);
        set_keyboard_mode(window, keyboard_mode);
        set_margin(window, Edge::Left, left_margin.max(0));
        set_margin(window, Edge::Top, top_margin.max(0));
        window.set_decorated(false);
        true
    } else {
        apply_borderless_window_chrome(window, display_server);
        false
    }
}

/// Updates top-left margins (and target output binding) of an already-configured floating
/// layer-shell window.
pub fn position_top_left_layer_window(
    window: &impl IsA<gtk4::Window>,
    monitor: Option<&gdk::Monitor>,
    left_margin: i32,
    top_margin: i32,
) {
    if is_layer_window(window) {
        // Update margins before changing monitor so any remap triggered by `set_monitor` creates
        // the new layer surface with the destination monitor's margins on its first frame.
        set_margin(window, Edge::Left, left_margin.max(0));
        set_margin(window, Edge::Top, top_margin.max(0));
        set_monitor(window, monitor);
    }
}

/// Queries the compositor's usable logical size `(width, height)` on `monitor` (output size minus
/// positive exclusive zones such as panels/status bars) via a bufferless `zwlr_layer_surface_v1`
/// configure roundtrip on a private Wayland event queue.
pub fn query_usable_size(monitor: Option<&gdk::Monitor>) -> Option<(i32, i32)> {
    #[cfg(target_os = "linux")]
    {
        if !is_supported() {
            return None;
        }
        let mon_ptr: *mut gdk::ffi::GdkMonitor = monitor
            .map(|m| m.to_glib_none().0)
            .unwrap_or(std::ptr::null_mut());
        let mut width: c_int = 0;
        let mut height: c_int = 0;
        // SAFETY: `cp_layer_query_usable_size` validates pointers, uses a private `wl_event_queue`
        // without dispatching GTK's default queue, and writes `width`/`height` only when returning 1.
        let ok = unsafe { ffi::cp_layer_query_usable_size(mon_ptr, &mut width, &mut height) };
        if ok != 0 && width > 0 && height > 0 {
            Some((width as i32, height as i32))
        } else {
            None
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = monitor;
        None
    }
}

/// Applies the vertical anchor and margins for [`BubbleLayerPlacement`] on a layer-shell window.
fn apply_bubble_placement(window: &impl IsA<gtk4::Window>, placement: BubbleLayerPlacement) {
    set_anchor(window, Edge::Left, true);
    set_anchor(window, Edge::Right, false);
    match placement {
        BubbleLayerPlacement::BottomLeft {
            left_margin,
            bottom_margin,
        } => {
            set_anchor(window, Edge::Top, false);
            set_anchor(window, Edge::Bottom, true);
            set_margin(window, Edge::Left, left_margin.max(0));
            set_margin(window, Edge::Top, 0);
            set_margin(window, Edge::Bottom, bottom_margin.max(0));
        }
        BubbleLayerPlacement::TopLeft {
            left_margin,
            top_margin,
        } => {
            set_anchor(window, Edge::Bottom, false);
            set_anchor(window, Edge::Top, true);
            set_margin(window, Edge::Left, left_margin.max(0));
            set_margin(window, Edge::Bottom, 0);
            set_margin(window, Edge::Top, top_margin.max(0));
        }
    }
}

/// Configures the Bubble Editor overlay window on Wayland layer-shell using a usable-area-aware
/// [`BubbleLayerPlacement`], or falls back to borderless CSD / X11 chrome otherwise.
pub fn configure_bubble_layer_window(
    window: &impl IsA<gtk4::Window>,
    display_server: DisplayServer,
    layer: Layer,
    namespace: &str,
    keyboard_mode: KeyboardMode,
    monitor: Option<&gdk::Monitor>,
    placement: BubbleLayerPlacement,
) -> bool {
    if display_server == DisplayServer::Wayland && is_supported() {
        init_for_window(window);
        set_namespace(window, namespace);
        set_layer(window, layer);
        set_monitor(window, monitor);
        set_exclusive_zone(window, 0);
        set_keyboard_mode(window, keyboard_mode);
        apply_bubble_placement(window, placement);
        window.set_decorated(false);
        true
    } else {
        apply_borderless_window_chrome(window, display_server);
        false
    }
}

/// Updates margins, anchor edge, and target output binding of an already-configured Bubble Editor
/// layer-shell window.
pub fn position_bubble_layer_window(
    window: &impl IsA<gtk4::Window>,
    monitor: Option<&gdk::Monitor>,
    placement: BubbleLayerPlacement,
) {
    if is_layer_window(window) {
        apply_bubble_placement(window, placement);
        set_monitor(window, monitor);
    }
}

/// Computes `(left_margin, top_margin)` clamped to a monitor's logical rectangle.
pub fn clamp_top_left_margins(bounds: WindowBounds, monitor: WindowBounds) -> (i32, i32) {
    let max_left = (monitor.width - bounds.width).max(0);
    let max_top = (monitor.height - bounds.height).max(0);
    let left = (bounds.x - monitor.x).clamp(0, max_left);
    let top = (bounds.y - monitor.y).clamp(0, max_top);
    (left, top)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interactive_keyboard_mode_respects_protocol_v4_threshold() {
        assert_eq!(
            interactive_keyboard_mode_for_protocol(0),
            KeyboardMode::Exclusive
        );
        assert_eq!(
            interactive_keyboard_mode_for_protocol(3),
            KeyboardMode::Exclusive
        );
        assert_eq!(
            interactive_keyboard_mode_for_protocol(4),
            KeyboardMode::OnDemand
        );
        assert_eq!(
            interactive_keyboard_mode_for_protocol(5),
            KeyboardMode::OnDemand
        );
    }

    #[test]
    fn clamp_top_left_margins_keeps_floating_windows_within_monitor() {
        let mon_primary = WindowBounds {
            x: 0,
            y: 0,
            width: 2560,
            height: 1440,
        };
        assert_eq!(
            clamp_top_left_margins(
                WindowBounds {
                    x: 2496,
                    y: 696,
                    width: 48,
                    height: 48,
                },
                mon_primary
            ),
            (2496, 696)
        );
        assert_eq!(
            clamp_top_left_margins(
                WindowBounds {
                    x: -20,
                    y: 2000,
                    width: 48,
                    height: 48,
                },
                mon_primary
            ),
            (0, 1392)
        );
        assert_eq!(
            clamp_top_left_margins(
                WindowBounds {
                    x: 1950,
                    y: 120,
                    width: 300,
                    height: 420,
                },
                WindowBounds {
                    x: 1920,
                    y: 0,
                    width: 1920,
                    height: 1080,
                }
            ),
            (30, 120)
        );
    }
}
