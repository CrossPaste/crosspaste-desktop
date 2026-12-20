//! Live Wayland toplevel tracker backed by `zwlr_foreign_toplevel_management_v1`.
//!
//! Covers wlroots-family and compatible Wayland compositors (Labwc, Wayfire, River, COSMIC,
//! Niri, Sway, Hyprland, etc.) with a single background Wayland event loop that tracks:
//! - The currently activated application's `app_id` (clipboard source attribution & exclusion).
//! - All open toplevel `app_id`s (running application candidates in Source Control).
//! - Whether a non-CrossPaste fullscreen toplevel is active (floating paste button suppression).
//!
//! Compositors that do not advertise `zwlr_foreign_toplevel_manager_v1` (such as GNOME Shell,
//! KDE Plasma, or X11 sessions) return `None` from [`WaylandToplevelMonitor::try_start`] during
//! the initial registry roundtrip without spawning any background thread.

use std::collections::{BTreeSet, HashMap};
use std::hash::Hash;
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use tracing::{debug, info, warn};
use wayland_client::backend::ObjectId;
use wayland_client::protocol::wl_registry;
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_protocols_wlr::foreign_toplevel::v1::client::{
    zwlr_foreign_toplevel_handle_v1::{self, ZwlrForeignToplevelHandleV1},
    zwlr_foreign_toplevel_manager_v1::{self, ZwlrForeignToplevelManagerV1},
};

use super::wayland::{create_nonblocking_pipe, drain_pipe, wake_pipe};

const MAX_TOPLEVEL_MANAGER_VERSION: u32 = 3;

/// Decoded `zwlr_foreign_toplevel_handle_v1::State` flags.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ToplevelStateFlags {
    pub maximized: bool,
    pub minimized: bool,
    pub activated: bool,
    pub fullscreen: bool,
}

impl ToplevelStateFlags {
    /// Parses the raw `wl_array` byte payload of `zwlr_foreign_toplevel_handle_v1.state`.
    ///
    /// Wayland `array` arguments carry native-endian `u32` enum discriminants:
    /// `0 = maximized`, `1 = minimized`, `2 = activated`, `3 = fullscreen`.
    pub fn from_wl_array(raw: &[u8]) -> Self {
        let mut flags = Self::default();
        for chunk in raw.as_chunks::<4>().0 {
            let value = u32::from_ne_bytes(*chunk);
            match value {
                0 => flags.maximized = true,
                1 => flags.minimized = true,
                2 => flags.activated = true,
                3 => flags.fullscreen = true,
                _ => {}
            }
        }
        flags
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct ToplevelFields {
    app_id: String,
    flags: ToplevelStateFlags,
}

#[derive(Debug, Clone, Default)]
struct ToplevelEntry {
    pending: ToplevelFields,
    committed: Option<CommittedToplevel>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CommittedToplevel {
    app_id: String,
    flags: ToplevelStateFlags,
    activation_seq: u64,
}

/// Pure double-buffered state store for `zwlr_foreign_toplevel_handle_v1` events.
///
/// Generic over handle ID so unit tests can drive protocol sequences deterministically without a
/// live Wayland compositor.
#[derive(Debug)]
pub struct ToplevelStore<Id: Eq + Hash> {
    entries: HashMap<Id, ToplevelEntry>,
    next_activation_seq: u64,
}

impl<Id: Eq + Hash> Default for ToplevelStore<Id> {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            next_activation_seq: 0,
        }
    }
}

impl<Id: Eq + Hash> ToplevelStore<Id> {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn on_toplevel(&mut self, id: Id) {
        self.entries.entry(id).or_default();
    }

    pub fn on_app_id(&mut self, id: &Id, app_id: &str) {
        if let Some(entry) = self.entries.get_mut(id) {
            entry.pending.app_id = app_id.trim().to_owned();
        }
    }

    pub fn on_state(&mut self, id: &Id, raw_state: &[u8]) {
        if let Some(entry) = self.entries.get_mut(id) {
            entry.pending.flags = ToplevelStateFlags::from_wl_array(raw_state);
        }
    }

    pub fn on_done(&mut self, id: &Id) {
        let Some(entry) = self.entries.get_mut(id) else {
            return;
        };
        let was_activated = entry
            .committed
            .as_ref()
            .is_some_and(|committed| committed.flags.activated);
        let prev_seq = entry
            .committed
            .as_ref()
            .map_or(0, |committed| committed.activation_seq);

        let activation_seq = if entry.pending.flags.activated {
            if was_activated {
                prev_seq
            } else {
                self.next_activation_seq = self.next_activation_seq.saturating_add(1);
                self.next_activation_seq
            }
        } else {
            0
        };

        entry.committed = Some(CommittedToplevel {
            app_id: entry.pending.app_id.clone(),
            flags: entry.pending.flags,
            activation_seq,
        });
    }

    pub fn on_closed(&mut self, id: &Id) {
        self.entries.remove(id);
    }

    /// Returns the `app_id` of the currently activated non-minimized toplevel, breaking ties by
    /// most recent activation sequence.
    pub fn active_app_id(&self) -> Option<String> {
        self.entries
            .values()
            .filter_map(|entry| entry.committed.as_ref())
            .filter(|c| c.flags.activated && !c.flags.minimized && !c.app_id.is_empty())
            .max_by_key(|c| c.activation_seq)
            .map(|c| c.app_id.clone())
    }

    /// Returns deduplicated, sorted non-empty `app_id`s across all committed toplevels,
    /// optionally excluding CrossPaste's own `app_id`.
    pub fn running_app_ids(&self, exclude_app_id: Option<&str>) -> Vec<String> {
        let mut names = BTreeSet::new();
        for committed in self.entries.values().filter_map(|e| e.committed.as_ref()) {
            if committed.app_id.is_empty() || is_excluded_app_id(&committed.app_id, exclude_app_id)
            {
                continue;
            }
            names.insert(committed.app_id.clone());
        }
        names.into_iter().collect()
    }

    /// Returns `true` when another application's non-minimized fullscreen toplevel is currently
    /// activated.
    ///
    /// Because `zwlr_foreign_toplevel_management_v1` does not expose workspace visibility, an
    /// unactivated fullscreen toplevel may live on an inactive background workspace (for example
    /// when switching to an empty workspace in Niri or wlroots compositors) and must not keep the
    /// floating paste button hidden.
    pub fn has_fullscreen_window(&self, exclude_app_id: Option<&str>) -> bool {
        self.entries
            .values()
            .filter_map(|e| e.committed.as_ref())
            .any(|committed| {
                !committed.flags.minimized
                    && committed.flags.fullscreen
                    && committed.flags.activated
                    && !is_excluded_app_id(&committed.app_id, exclude_app_id)
            })
    }
}

fn is_excluded_app_id(app_id: &str, exclude_app_id: Option<&str>) -> bool {
    exclude_app_id.is_some_and(|ex| !ex.is_empty() && app_id.eq_ignore_ascii_case(ex))
}

/// Live Wayland `zwlr_foreign_toplevel_management_v1` monitor running on a background thread.
pub struct WaylandToplevelMonitor {
    store: Arc<Mutex<ToplevelStore<ObjectId>>>,
    alive: Arc<AtomicBool>,
    shutdown: Arc<AtomicBool>,
    wake_write_fd: OwnedFd,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl std::fmt::Debug for WaylandToplevelMonitor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WaylandToplevelMonitor")
            .field("alive", &self.is_alive())
            .finish()
    }
}

impl WaylandToplevelMonitor {
    /// Connects to the active Wayland display and binds `zwlr_foreign_toplevel_manager_v1`.
    ///
    /// Returns `None` without spawning a thread if no Wayland display is reachable or the
    /// compositor does not expose `zwlr_foreign_toplevel_manager_v1`.
    pub fn try_start() -> Option<Self> {
        let conn = match Connection::connect_to_env() {
            Ok(conn) => conn,
            Err(e) => {
                debug!("No Wayland display for foreign-toplevel monitor: {e}");
                return None;
            }
        };

        let mut event_queue: EventQueue<WaylandToplevelState> = conn.new_event_queue();
        let qh = event_queue.handle();
        let _registry = conn.display().get_registry(&qh, ());

        let store = Arc::new(Mutex::new(ToplevelStore::new()));
        let mut state = WaylandToplevelState {
            manager: None,
            handles: HashMap::new(),
            store: store.clone(),
            finished: false,
        };

        if let Err(e) = event_queue.roundtrip(&mut state) {
            debug!("Wayland foreign-toplevel registry roundtrip failed: {e}");
            return None;
        }
        if state.manager.is_none() {
            debug!("Wayland compositor does not advertise zwlr_foreign_toplevel_manager_v1");
            return None;
        }

        // Populate initial toplevels (`toplevel` -> `app_id` / `state` -> `done`) synchronously.
        if let Err(e) = event_queue.roundtrip(&mut state) {
            warn!("Wayland foreign-toplevel initial state roundtrip failed: {e}");
            state.teardown();
            return None;
        }
        if state.finished {
            state.teardown();
            return None;
        }

        let (wake_read_fd, wake_write_fd) = create_nonblocking_pipe().ok()?;
        let alive = Arc::new(AtomicBool::new(true));
        let shutdown = Arc::new(AtomicBool::new(false));
        let alive_for_thread = alive.clone();
        let shutdown_for_thread = shutdown.clone();

        let thread = thread::Builder::new()
            .name("crosspaste-wayland-toplevel".into())
            .spawn(move || {
                run_toplevel_loop(conn, event_queue, state, shutdown_for_thread, wake_read_fd);
                alive_for_thread.store(false, Ordering::Release);
            })
            .ok()?;

        info!("Wayland foreign-toplevel monitor started (zwlr_foreign_toplevel_management_v1)");
        Some(Self {
            store,
            alive,
            shutdown,
            wake_write_fd,
            thread: Mutex::new(Some(thread)),
        })
    }

    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    pub fn active_app_id(&self) -> Option<String> {
        if !self.is_alive() {
            return None;
        }
        self.store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active_app_id()
    }

    pub fn running_app_ids(&self, exclude_app_id: Option<&str>) -> Vec<String> {
        if !self.is_alive() {
            return Vec::new();
        }
        self.store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .running_app_ids(exclude_app_id)
    }

    pub fn has_fullscreen_window(&self, exclude_app_id: Option<&str>) -> bool {
        if !self.is_alive() {
            return false;
        }
        self.store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .has_fullscreen_window(exclude_app_id)
    }
}

impl Drop for WaylandToplevelMonitor {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        wake_pipe(&self.wake_write_fd);
        if let Some(handle) = self.thread.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = handle.join();
        }
    }
}

struct WaylandToplevelState {
    manager: Option<ZwlrForeignToplevelManagerV1>,
    handles: HashMap<ObjectId, ZwlrForeignToplevelHandleV1>,
    store: Arc<Mutex<ToplevelStore<ObjectId>>>,
    finished: bool,
}

impl WaylandToplevelState {
    fn teardown(&mut self) {
        for (_, handle) in self.handles.drain() {
            handle.destroy();
        }
        if let Some(manager) = self.manager.take() {
            manager.stop();
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for WaylandToplevelState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
            && interface == ZwlrForeignToplevelManagerV1::interface().name
            && state.manager.is_none()
        {
            let bind_version = version.min(MAX_TOPLEVEL_MANAGER_VERSION);
            let manager =
                registry.bind::<ZwlrForeignToplevelManagerV1, _, _>(name, bind_version, qh, ());
            state.manager = Some(manager);
        }
    }
}

impl Dispatch<ZwlrForeignToplevelManagerV1, ()> for WaylandToplevelState {
    fn event(
        state: &mut Self,
        _: &ZwlrForeignToplevelManagerV1,
        event: zwlr_foreign_toplevel_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_foreign_toplevel_manager_v1::Event::Toplevel { toplevel } => {
                let id = toplevel.id();
                state.handles.insert(id.clone(), toplevel);
                state
                    .store
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .on_toplevel(id);
            }
            zwlr_foreign_toplevel_manager_v1::Event::Finished => {
                debug!("zwlr_foreign_toplevel_manager_v1 finished");
                state.finished = true;
            }
            _ => {}
        }
    }

    wayland_client::event_created_child!(WaylandToplevelState, ZwlrForeignToplevelManagerV1, [
        zwlr_foreign_toplevel_manager_v1::EVT_TOPLEVEL_OPCODE => (ZwlrForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ZwlrForeignToplevelHandleV1, ()> for WaylandToplevelState {
    fn event(
        state: &mut Self,
        proxy: &ZwlrForeignToplevelHandleV1,
        event: zwlr_foreign_toplevel_handle_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let id = proxy.id();
        match event {
            zwlr_foreign_toplevel_handle_v1::Event::AppId { app_id } => {
                state
                    .store
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .on_app_id(&id, &app_id);
            }
            zwlr_foreign_toplevel_handle_v1::Event::State { state: raw_state } => {
                state
                    .store
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .on_state(&id, &raw_state);
            }
            zwlr_foreign_toplevel_handle_v1::Event::Done => {
                state
                    .store
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .on_done(&id);
            }
            zwlr_foreign_toplevel_handle_v1::Event::Closed => {
                state
                    .store
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .on_closed(&id);
                state.handles.remove(&id);
                proxy.destroy();
            }
            _ => {}
        }
    }
}

fn run_toplevel_loop(
    conn: Connection,
    mut event_queue: EventQueue<WaylandToplevelState>,
    mut state: WaylandToplevelState,
    shutdown: Arc<AtomicBool>,
    wake_read_fd: OwnedFd,
) {
    while !state.finished && !shutdown.load(Ordering::Acquire) {
        if let Err(e) = event_queue.dispatch_pending(&mut state) {
            warn!("Wayland foreign-toplevel dispatch_pending failed: {e}");
            break;
        }
        if state.finished || shutdown.load(Ordering::Acquire) {
            break;
        }
        if let Err(e) = conn.flush() {
            warn!("Wayland foreign-toplevel flush failed: {e}");
            break;
        }

        if let Some(guard) = event_queue.prepare_read() {
            let mut pollfds = [
                libc::pollfd {
                    fd: guard.connection_fd().as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                },
                libc::pollfd {
                    fd: wake_read_fd.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                },
            ];
            // SAFETY: `pollfds` holds 2 valid live file descriptors.
            let ret = unsafe { libc::poll(pollfds.as_mut_ptr(), 2, -1) };
            if ret < 0 {
                let err = io::Error::last_os_error();
                drop(guard);
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                warn!("Wayland foreign-toplevel poll failed: {err}");
                break;
            }
            if (pollfds[1].revents & libc::POLLIN) != 0 {
                drain_pipe(&wake_read_fd);
            }
            if (pollfds[0].revents & libc::POLLIN) != 0 {
                if let Err(e) = guard.read() {
                    let is_would_block = matches!(
                        e,
                        wayland_client::backend::WaylandError::Io(ref io_err)
                            if io_err.kind() == io::ErrorKind::WouldBlock
                    );
                    if !is_would_block {
                        warn!("Wayland foreign-toplevel read failed: {e}");
                        break;
                    }
                }
            } else {
                drop(guard);
                if (pollfds[0].revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL)) != 0 {
                    debug!(
                        "Wayland foreign-toplevel connection closed (revents={})",
                        pollfds[0].revents
                    );
                    break;
                }
            }
        }
    }

    state.teardown();
    let _ = conn.flush();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_states(states: &[u32]) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(states.len() * 4);
        for &s in states {
            bytes.extend_from_slice(&s.to_ne_bytes());
        }
        bytes
    }

    #[test]
    fn double_buffered_state_commits_on_done_and_tracks_latest_activation() {
        let mut store = ToplevelStore::<u32>::new();
        store.on_toplevel(1);
        store.on_app_id(&1, "firefox");
        store.on_state(&1, &encode_states(&[2])); // Activated
        // Not committed yet until `done`.
        assert_eq!(store.active_app_id(), None);

        store.on_done(&1);
        assert_eq!(store.active_app_id().as_deref(), Some("firefox"));

        // Second toplevel becomes activated later -> wins tie-breaker.
        store.on_toplevel(2);
        store.on_app_id(&2, "Alacritty");
        store.on_state(&2, &encode_states(&[2]));
        store.on_done(&2);
        assert_eq!(store.active_app_id().as_deref(), Some("Alacritty"));

        // Minimized toplevel is ignored for active_app_id.
        store.on_state(&2, &encode_states(&[1, 2])); // Minimized + Activated
        store.on_done(&2);
        assert_eq!(store.active_app_id().as_deref(), Some("firefox"));

        // Closing removes handle cleanly.
        store.on_closed(&1);
        assert_eq!(store.active_app_id(), None);
    }

    #[test]
    fn running_app_ids_deduplicates_sorts_and_excludes_self() {
        let mut store = ToplevelStore::<u32>::new();
        for (id, app) in [
            (1, "firefox"),
            (2, "com.crosspaste.desktop"),
            (3, "Alacritty"),
            (4, "firefox"),
            (5, "   "),
        ] {
            store.on_toplevel(id);
            store.on_app_id(&id, app);
            store.on_done(&id);
        }

        assert_eq!(
            store.running_app_ids(Some("com.crosspaste.desktop")),
            vec!["Alacritty".to_owned(), "firefox".to_owned()]
        );
    }

    #[test]
    fn fullscreen_detection_handles_activated_background_workspace_and_self_exclusion() {
        let mut store = ToplevelStore::<u32>::new();
        // Fullscreen game is activated -> suppressed.
        store.on_toplevel(1);
        store.on_app_id(&1, "mpv");
        store.on_state(&1, &encode_states(&[2, 3])); // Activated + Fullscreen
        store.on_done(&1);
        assert!(store.has_fullscreen_window(Some("com.crosspaste.desktop")));

        // User switches to an empty workspace (fullscreen window stays Fullscreen without
        // Activated, and no other window is activated) -> must NOT keep button hidden.
        store.on_state(&1, &encode_states(&[3])); // Fullscreen only
        store.on_done(&1);
        assert!(!store.has_fullscreen_window(Some("com.crosspaste.desktop")));

        // Another normal window is activated -> not suppressed.
        store.on_toplevel(2);
        store.on_app_id(&2, "Alacritty");
        store.on_state(&2, &encode_states(&[2])); // Activated
        store.on_done(&2);
        assert!(!store.has_fullscreen_window(Some("com.crosspaste.desktop")));

        // Minimized fullscreen window does not suppress even if Activated flag is set.
        store.on_closed(&2);
        store.on_state(&1, &encode_states(&[1, 2, 3])); // Minimized + Activated + Fullscreen
        store.on_done(&1);
        assert!(!store.has_fullscreen_window(Some("com.crosspaste.desktop")));

        // Self-excluded fullscreen window does not suppress.
        store.on_closed(&1);
        store.on_toplevel(3);
        store.on_app_id(&3, "com.crosspaste.desktop");
        store.on_state(&3, &encode_states(&[2, 3]));
        store.on_done(&3);
        assert!(!store.has_fullscreen_window(Some("com.crosspaste.desktop")));
    }

    #[test]
    fn ignores_trailing_truncated_bytes_in_wl_array_state() {
        let mut raw = encode_states(&[2, 3]);
        raw.extend_from_slice(&[0xFF, 0xEE]); // trailing 2 bytes
        let flags = ToplevelStateFlags::from_wl_array(&raw);
        assert!(flags.activated);
        assert!(flags.fullscreen);
        assert!(!flags.maximized);
        assert!(!flags.minimized);
    }
}
