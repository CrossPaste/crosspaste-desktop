//! The Linux system clipboard implementing [`Pasteboard`], selecting the best backend for the
//! active desktop session:
//!
//! 1. **Wayland (`ext-data-control-v1` / `zwlr-data-control-v1`)** on Wayland compositors that
//!    advertise data-control (KDE Plasma, Sway, Hyprland, wlroots compositors).
//! 2. **X11 (`XFixes` + ICCCM)** on X11 sessions and on Wayland compositors without data-control
//!    (such as GNOME Mutter via XWayland).
//!
//! When neither a Wayland data-control compositor nor an X11 display is reachable (for example,
//! headless servers without a desktop session), [`LinuxPasteboard::try_system`] returns `None`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use tracing::{info, warn};
use x11rb::protocol::xproto::Window;

use crate::pasteboard::{
    ActiveApp, ClearClipboardOutcome, FullscreenState, Pasteboard, PasteboardChange,
    PasteboardContents, PasteboardReadOptions, PasteboardSnapshot,
};

use super::active_app::{ActiveAppResolver, LinuxActiveApp, is_wayland_session};
use super::app_icon::resolve_app_icon_png;
use super::wayland::WaylandBackend;
use super::x11::X11Backend;

type SubscriberEntry = (u64, Arc<dyn Fn() + Send + Sync>);

#[derive(Default)]
struct PasteboardSubscribers {
    next_id: AtomicU64,
    callbacks: Mutex<Vec<SubscriberEntry>>,
}

impl PasteboardSubscribers {
    fn add(&self, callback: Box<dyn Fn() + Send + Sync>) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        self.callbacks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((id, Arc::from(callback)));
        id
    }

    fn remove(&self, id: u64) {
        self.callbacks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(entry_id, _)| *entry_id != id);
    }

    fn notify_all(&self) {
        let listeners: Vec<Arc<dyn Fn() + Send + Sync>> = self
            .callbacks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|(_, cb)| cb.clone())
            .collect();
        for cb in listeners {
            cb();
        }
    }
}

struct LinuxSubscriptionGuard {
    id: u64,
    registry: Arc<PasteboardSubscribers>,
}

impl Drop for LinuxSubscriptionGuard {
    fn drop(&mut self) {
        self.registry.remove(self.id);
    }
}

enum Backend {
    Wayland(WaylandBackend),
    X11(X11Backend),
}

struct ActiveBackend {
    backend: Backend,
    /// Monotonic offset added to the underlying backend's `change_count` so a runtime fallback
    /// from Wayland to X11 never causes `change_count` to move backwards.
    change_count_offset: i64,
    /// Keeps the internal forwarding subscription to `LinuxPasteboard.subscribers` alive.
    _forward_guard: Box<dyn Send + Sync>,
}

impl ActiveBackend {
    fn new_wayland(wayland: WaylandBackend, subscribers: Arc<PasteboardSubscribers>) -> Self {
        let guard = wayland.subscribe_changes(Box::new(move || {
            subscribers.notify_all();
        }));
        Self {
            backend: Backend::Wayland(wayland),
            change_count_offset: 0,
            _forward_guard: Box::new(guard),
        }
    }

    fn new_x11(
        x11: X11Backend,
        change_count_offset: i64,
        subscribers: Arc<PasteboardSubscribers>,
    ) -> Self {
        let guard = x11.subscribe_changes(Box::new(move || {
            subscribers.notify_all();
        }));
        Self {
            backend: Backend::X11(x11),
            change_count_offset,
            _forward_guard: Box::new(guard),
        }
    }

    fn change_count(&self) -> i64 {
        let raw = match &self.backend {
            Backend::Wayland(w) => w.change_count(),
            Backend::X11(x) => x.change_count(),
        };
        self.change_count_offset.saturating_add(raw)
    }
}

/// The Linux system clipboard adapter.
pub struct LinuxPasteboard {
    active: RwLock<ActiveBackend>,
    subscribers: Arc<PasteboardSubscribers>,
    active_app_resolver: Arc<ActiveAppResolver>,
    x11_fallback_attempted: AtomicBool,
    /// Most recently seen X11 window per `bundle_id` / `WM_CLASS`, used to capture `_NET_WM_ICON`
    /// when `app_icon_png` runs asynchronously after a capture.
    known_x11_windows: Mutex<HashMap<String, Window>>,
}

impl LinuxPasteboard {
    /// Connects to the active Linux desktop session's clipboard backend, returning `None` if no
    /// Wayland data-control or X11 display server is reachable.
    pub fn try_system() -> Option<Self> {
        let active_app_resolver = Arc::new(ActiveAppResolver::detect_current());
        let subscribers = Arc::new(PasteboardSubscribers::default());

        if is_wayland_session(|k| std::env::var(k).ok())
            && let Some(wayland) = WaylandBackend::try_start(active_app_resolver.clone())
        {
            info!("LinuxPasteboard initialized with Wayland data-control backend");
            return Some(Self {
                active: RwLock::new(ActiveBackend::new_wayland(wayland, subscribers.clone())),
                subscribers,
                active_app_resolver,
                x11_fallback_attempted: AtomicBool::new(false),
                known_x11_windows: Mutex::new(HashMap::new()),
            });
        }

        if let Some(x11) = X11Backend::try_start(active_app_resolver.clone()) {
            info!("LinuxPasteboard initialized with X11 XFixes backend");
            return Some(Self {
                active: RwLock::new(ActiveBackend::new_x11(x11, 0, subscribers.clone())),
                subscribers,
                active_app_resolver,
                x11_fallback_attempted: AtomicBool::new(true),
                known_x11_windows: Mutex::new(HashMap::new()),
            });
        }

        info!("LinuxPasteboard unavailable (no Wayland data-control or X11 display reachable)");
        None
    }

    /// Mirrors Kotlin `LinuxPasteboardService`: if the Wayland data-control backend finishes or
    /// disconnects at runtime, transparently fall back to X11 once while keeping `change_count`
    /// monotonic and preserving all registered subscribers.
    fn maybe_fallback_to_x11(&self) {
        let needs_fallback = {
            let guard = self.active.read().unwrap_or_else(|e| e.into_inner());
            matches!(&guard.backend, Backend::Wayland(w) if !w.is_alive())
        };
        if !needs_fallback {
            return;
        }
        if self.x11_fallback_attempted.swap(true, Ordering::AcqRel) {
            return;
        }
        warn!("Wayland data-control backend stopped; attempting runtime fallback to X11");
        if let Some(x11) = X11Backend::try_start(self.active_app_resolver.clone()) {
            {
                let mut guard = self.active.write().unwrap_or_else(|e| e.into_inner());
                let prev_count = guard.change_count();
                *guard = ActiveBackend::new_x11(x11, prev_count, self.subscribers.clone());
            }
            info!("LinuxPasteboard fell back to X11 backend at runtime");
            self.subscribers.notify_all();
        } else {
            warn!("Runtime fallback to X11 clipboard backend unavailable");
        }
    }

    fn record_active_app(&self, app: LinuxActiveApp) -> ActiveApp {
        if let Some(window) = app.x11_window {
            let mut map = self
                .known_x11_windows
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if map.len() >= 128 && !map.contains_key(&app.app_name) {
                map.clear();
            }
            map.insert(app.app_name.clone(), window);
        }
        ActiveApp {
            bundle_id: app.app_name.clone(),
            name: app.app_name,
        }
    }
}

impl Pasteboard for LinuxPasteboard {
    fn change_count(&self) -> i64 {
        self.maybe_fallback_to_x11();
        self.active
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .change_count()
    }

    fn own_write_origin_change_count(&self, live_change_count: i64) -> Option<i64> {
        self.maybe_fallback_to_x11();
        let guard = self.active.read().unwrap_or_else(|e| e.into_inner());
        let offset = guard.change_count_offset;
        let live_raw = live_change_count.checked_sub(offset)?;
        let origin_raw = match &guard.backend {
            Backend::Wayland(w) => w.own_write_origin_change_count(live_raw)?,
            Backend::X11(_) => return None,
        };
        Some(offset.saturating_add(origin_raw))
    }

    fn change(&self, known: i64) -> PasteboardChange {
        self.maybe_fallback_to_x11();
        let guard = self.active.read().unwrap_or_else(|e| e.into_inner());
        let offset = guard.change_count_offset;
        let known_raw = known.saturating_sub(offset);
        let mut ch = match &guard.backend {
            Backend::Wayland(w) => w.change(known_raw),
            Backend::X11(x) => x.change(known_raw),
        };
        ch.change_count = offset.saturating_add(ch.change_count);
        ch
    }

    fn read(&self) -> Option<PasteboardContents> {
        self.read_with_options(PasteboardReadOptions::default())
            .map(|snapshot| snapshot.contents)
    }

    fn can_skip_read(&self, change: &PasteboardChange, options: PasteboardReadOptions) -> bool {
        !options.include_image && super::mime::is_image_only_mimes(&change.types)
    }

    fn read_with_options(&self, options: PasteboardReadOptions) -> Option<PasteboardSnapshot> {
        self.maybe_fallback_to_x11();
        let guard = self.active.read().unwrap_or_else(|e| e.into_inner());
        match &guard.backend {
            Backend::Wayland(w) => w.read_with_options(options),
            Backend::X11(x) => x.read_with_options(options),
        }
    }

    fn active_app(&self) -> Option<ActiveApp> {
        self.maybe_fallback_to_x11();
        let (current_count, cached) = {
            let guard = self.active.read().unwrap_or_else(|e| e.into_inner());
            let offset = guard.change_count_offset;
            let count = guard.change_count();
            let cached = match &guard.backend {
                Backend::Wayland(w) => w.cached_active_app(),
                Backend::X11(x) => x.cached_active_app(),
            }
            .map(|(c, app)| (offset.saturating_add(c), app));
            (count, cached)
        };
        if let Some((count, app)) = cached
            && count == current_count
        {
            return Some(self.record_active_app(app));
        }
        self.active_app_resolver
            .get_active_app()
            .map(|app| self.record_active_app(app))
    }

    fn app_icon_png(&self, bundle_id: &str) -> Option<Vec<u8>> {
        let x11_window = self
            .known_x11_windows
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(bundle_id)
            .copied();
        resolve_app_icon_png(bundle_id, x11_window)
    }

    fn running_app_names(&self) -> Vec<String> {
        self.active_app_resolver
            .list_running_apps(std::process::id(), "com.crosspaste.desktop")
    }

    fn fullscreen_state(&self) -> FullscreenState {
        self.active_app_resolver
            .wayland_fullscreen_state(std::process::id(), "com.crosspaste.desktop")
    }

    fn write(&self, contents: &PasteboardContents, local_only: bool) -> Option<i64> {
        self.maybe_fallback_to_x11();
        let guard = self.active.read().unwrap_or_else(|e| e.into_inner());
        let offset = guard.change_count_offset;
        let written = match &guard.backend {
            Backend::Wayland(w) => w.write(contents, local_only),
            Backend::X11(x) => x.write(contents, local_only),
        };
        written.map(|raw| offset.saturating_add(raw))
    }

    fn clear_if_unchanged(&self, expected_change_count: i64) -> ClearClipboardOutcome {
        self.maybe_fallback_to_x11();
        let guard = self.active.read().unwrap_or_else(|e| e.into_inner());
        let offset = guard.change_count_offset;
        let Some(expected_raw) = expected_change_count.checked_sub(offset) else {
            return ClearClipboardOutcome::Changed;
        };
        match match &guard.backend {
            Backend::Wayland(w) => w.clear_if_unchanged(expected_raw),
            Backend::X11(x) => x.clear_if_unchanged(expected_raw),
        } {
            ClearClipboardOutcome::Cleared(raw) => {
                ClearClipboardOutcome::Cleared(offset.saturating_add(raw))
            }
            other => other,
        }
    }

    fn subscribe_changes(
        &self,
        on_change: Box<dyn Fn() + Send + Sync>,
    ) -> Option<Box<dyn Send + Sync>> {
        let id = self.subscribers.add(on_change);
        Some(Box::new(LinuxSubscriptionGuard {
            id,
            registry: self.subscribers.clone(),
        }))
    }
}
