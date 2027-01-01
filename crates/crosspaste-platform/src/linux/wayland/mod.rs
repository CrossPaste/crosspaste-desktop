//! Native Wayland clipboard backend via `ext-data-control-v1` (preferred) or
//! `zwlr-data-control-unstable-v1` (wlroots / KDE Plasma 6.0–6.2 fallback).
//!
//! Pure Rust (`wayland-client` without the C `system` feature), so no `libwayland-client`
//! development headers are required at build time or runtime.

mod echo;
mod monitor;
mod read;
mod write;

#[cfg(test)]
mod tests;

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use tracing::{debug, info, warn};
use wayland_client::{Connection, EventQueue};

use crate::pasteboard::{
    ClearClipboardOutcome, PasteboardChange, PasteboardContents, PasteboardReadOptions,
    PasteboardSnapshot, RemoteSource,
};

use super::active_app::{ActiveAppResolver, LinuxActiveApp};
use super::mime::{MimeReadResult, build_contents_from_reader_with_options, build_mime_payloads};

use monitor::{WaylandState, run_event_loop};
use read::{READ_TIMEOUT, read_fd_with_timeout};

const CMD_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Default)]
pub(crate) struct WaylandSnapshotMeta {
    pub change_count: i64,
    pub own_write_origin_change_count: Option<i64>,
    pub from_crosspaste: bool,
    pub concealed: bool,
    pub mime_types: Vec<String>,
    pub active_app: Option<LinuxActiveApp>,
}

type SubscriberEntry = (u64, Arc<dyn Fn() + Send + Sync>);

#[derive(Default)]
pub(super) struct SubscriberRegistry {
    next_id: AtomicU64,
    callbacks: Mutex<Vec<SubscriberEntry>>,
}

impl SubscriberRegistry {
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

    pub(super) fn notify_all(&self) {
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

pub(crate) struct WaylandSubscriptionGuard {
    id: u64,
    registry: Arc<SubscriberRegistry>,
}

impl Drop for WaylandSubscriptionGuard {
    fn drop(&mut self) {
        self.registry.remove(self.id);
    }
}

pub(super) enum Command {
    ReadMime {
        expected_change_count: i64,
        mime_type: String,
        reply: mpsc::SyncSender<ReadMimeReply>,
    },
    WriteSelection {
        payloads: Vec<(String, Vec<u8>)>,
        local_only: bool,
        reply: mpsc::SyncSender<Option<i64>>,
    },
    ClearSelection {
        expected_change_count: i64,
        reply: mpsc::SyncSender<ClearClipboardOutcome>,
    },
    Shutdown,
}

pub(super) enum ReadMimeReply {
    Inline(Arc<Vec<u8>>),
    Pipe(OwnedFd),
    Unavailable,
}

/// Active native Wayland clipboard backend running a dedicated event-loop thread.
pub(crate) struct WaylandBackend {
    meta: Arc<Mutex<WaylandSnapshotMeta>>,
    subscribers: Arc<SubscriberRegistry>,
    alive: Arc<AtomicBool>,
    cmd_tx: mpsc::Sender<Command>,
    wake_write_fd: OwnedFd,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl WaylandBackend {
    /// Connects to the Wayland display and attempts to bind `ext-data-control-v1` (preferred) or
    /// `zwlr-data-control-v1`. Returns `None` if Wayland or data-control is unavailable (for
    /// example on X11 or GNOME Mutter), allowing the caller to fall back to X11.
    pub(crate) fn try_start(active_app_resolver: Arc<ActiveAppResolver>) -> Option<Self> {
        let conn = match Connection::connect_to_env() {
            Ok(conn) => conn,
            Err(e) => {
                debug!("No Wayland display to connect to: {e}");
                return None;
            }
        };

        let mut event_queue: EventQueue<WaylandState> = conn.new_event_queue();
        let qh = event_queue.handle();

        let display = conn.display();
        let _registry = display.get_registry(&qh, ());

        let meta = Arc::new(Mutex::new(WaylandSnapshotMeta::default()));
        let subscribers = Arc::new(SubscriberRegistry::default());

        let mut state = WaylandState::new(
            conn.clone(),
            qh.clone(),
            meta.clone(),
            subscribers.clone(),
            active_app_resolver,
        );

        if let Err(e) = event_queue.roundtrip(&mut state) {
            debug!("Wayland initial registry roundtrip failed: {e}");
            return None;
        }

        if !state.bind_data_device(&qh) {
            info!(
                "Wayland compositor does not advertise data-control protocol; falling back to X11"
            );
            return None;
        }

        // Receive the compositor's initial (pre-launch) clipboard selection synchronously.
        if let Err(e) = event_queue.roundtrip(&mut state) {
            warn!("Wayland data-control setup roundtrip failed: {e}");
            return None;
        }
        state.initial_roundtrip_done = true;

        let (wake_read_fd, wake_write_fd) = create_nonblocking_pipe().ok()?;
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let alive = Arc::new(AtomicBool::new(true));
        let alive_for_thread = alive.clone();
        let subs_for_exit = subscribers.clone();

        let thread = thread::Builder::new()
            .name("crosspaste-wayland-clipboard".into())
            .spawn(move || {
                run_event_loop(conn, event_queue, state, cmd_rx, wake_read_fd);
                alive_for_thread.store(false, Ordering::Release);
                // Wake subscribers so `LinuxPasteboard` can immediately fall back to X11 if the
                // Wayland data-control device finished or disconnected unexpectedly.
                subs_for_exit.notify_all();
            })
            .ok()?;

        Some(Self {
            meta,
            subscribers,
            alive,
            cmd_tx,
            wake_write_fd,
            thread: Mutex::new(Some(thread)),
        })
    }

    pub(crate) fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    pub(crate) fn change_count(&self) -> i64 {
        self.meta
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .change_count
    }

    pub(crate) fn own_write_origin_change_count(&self, live_change_count: i64) -> Option<i64> {
        let guard = self.meta.lock().unwrap_or_else(|e| e.into_inner());
        if guard.change_count == live_change_count {
            guard.own_write_origin_change_count
        } else {
            None
        }
    }

    pub(crate) fn change(&self, known: i64) -> PasteboardChange {
        let guard = self.meta.lock().unwrap_or_else(|e| e.into_inner());
        if guard.change_count == known {
            return PasteboardChange {
                change_count: guard.change_count,
                remote: RemoteSource::Local,
                from_crosspaste: false,
                concealed: false,
                types: Vec::new(),
            };
        }
        PasteboardChange {
            change_count: guard.change_count,
            remote: RemoteSource::Local,
            from_crosspaste: guard.from_crosspaste,
            concealed: guard.concealed,
            types: guard.mime_types.clone(),
        }
    }

    pub(crate) fn cached_active_app(&self) -> Option<(i64, LinuxActiveApp)> {
        let guard = self.meta.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .active_app
            .clone()
            .map(|app| (guard.change_count, app))
    }

    pub(crate) fn read_with_options(
        &self,
        options: PasteboardReadOptions,
    ) -> Option<PasteboardSnapshot> {
        if !self.is_alive() {
            return None;
        }
        let (expected_change_count, mime_types) = {
            let guard = self.meta.lock().unwrap_or_else(|e| e.into_inner());
            (guard.change_count, guard.mime_types.clone())
        };
        if mime_types.is_empty() {
            return None;
        }

        let snapshot =
            build_contents_from_reader_with_options(&mime_types, options, |mime, max_bytes| {
                self.read_mime(expected_change_count, mime, max_bytes)
            })?;

        // Discard if a newer selection replaced this one mid-read.
        if self.change_count() != expected_change_count {
            return None;
        }
        Some(snapshot)
    }

    pub(crate) fn write(&self, contents: &PasteboardContents, local_only: bool) -> Option<i64> {
        if !self.is_alive() {
            return None;
        }
        let payloads = build_mime_payloads(contents, local_only);
        if payloads.is_empty() {
            return None;
        }
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.send_command(Command::WriteSelection {
            payloads,
            local_only,
            reply: reply_tx,
        })?;
        reply_rx.recv_timeout(CMD_TIMEOUT).ok().flatten()
    }

    pub(crate) fn clear_if_unchanged(&self, expected_change_count: i64) -> ClearClipboardOutcome {
        if !self.is_alive() {
            return ClearClipboardOutcome::TemporaryFailure;
        }
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        if self
            .send_command(Command::ClearSelection {
                expected_change_count,
                reply: reply_tx,
            })
            .is_none()
        {
            return ClearClipboardOutcome::TemporaryFailure;
        }
        reply_rx
            .recv_timeout(CMD_TIMEOUT)
            .unwrap_or(ClearClipboardOutcome::TemporaryFailure)
    }

    pub(crate) fn subscribe_changes(
        &self,
        on_change: Box<dyn Fn() + Send + Sync>,
    ) -> WaylandSubscriptionGuard {
        let id = self.subscribers.add(on_change);
        WaylandSubscriptionGuard {
            id,
            registry: self.subscribers.clone(),
        }
    }

    fn read_mime(
        &self,
        expected_change_count: i64,
        mime_type: &str,
        max_bytes: usize,
    ) -> MimeReadResult {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        if self
            .send_command(Command::ReadMime {
                expected_change_count,
                mime_type: mime_type.to_owned(),
                reply: reply_tx,
            })
            .is_none()
        {
            return MimeReadResult::Unavailable;
        }
        let Ok(reply) = reply_rx.recv_timeout(CMD_TIMEOUT) else {
            return MimeReadResult::Unavailable;
        };
        match reply {
            ReadMimeReply::Inline(bytes) => {
                if bytes.len() > max_bytes {
                    warn!(
                        mime_type,
                        len = bytes.len(),
                        max_bytes,
                        "Wayland inline clipboard payload exceeded read limit; skipping"
                    );
                    MimeReadResult::Oversized
                } else {
                    MimeReadResult::Data(bytes.as_ref().clone())
                }
            }
            ReadMimeReply::Pipe(fd) => read_fd_with_timeout(fd, READ_TIMEOUT, max_bytes),
            ReadMimeReply::Unavailable => MimeReadResult::Unavailable,
        }
    }

    fn send_command(&self, cmd: Command) -> Option<()> {
        self.cmd_tx.send(cmd).ok()?;
        wake_pipe(&self.wake_write_fd);
        Some(())
    }
}

impl Drop for WaylandBackend {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(Command::Shutdown);
        wake_pipe(&self.wake_write_fd);
        if let Some(handle) = self.thread.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = handle.join();
        }
    }
}

// ---- Unix pipe helpers ----

pub(crate) fn create_nonblocking_pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [-1; 2];
    // SAFETY: `fds` is a valid 2-element array for `pipe2`.
    let rc = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_NONBLOCK | libc::O_CLOEXEC) };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `pipe2` succeeded and returned two newly opened file descriptors.
    unsafe { Ok((OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1]))) }
}

pub(crate) fn wake_pipe(fd: &OwnedFd) {
    let byte = [1u8];
    // SAFETY: `fd` is an open non-blocking pipe write end.
    let _ = unsafe { libc::write(fd.as_raw_fd(), byte.as_ptr().cast(), 1) };
}

pub(crate) fn drain_pipe(fd: &OwnedFd) {
    let mut buf = [0u8; 64];
    loop {
        // SAFETY: `fd` is an open non-blocking pipe read end.
        let n = unsafe { libc::read(fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
        if n <= 0 {
            break;
        }
    }
}
