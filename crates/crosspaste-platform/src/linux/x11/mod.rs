//! Native X11 clipboard backend via pure-Rust `x11rb` (`XFixes` + ICCCM).
//!
//! - Watches `CLIPBOARD` ownership changes via `XFixesSelectSelectionInput` (`SET_SELECTION_OWNER`).
//! - Serves CrossPaste's own clipboard writes from a dedicated background event thread handling
//!   `SelectionRequest` (`TARGETS`, `TIMESTAMP`, `MULTIPLE`, direct property writes, and outgoing
//!   `INCR` transfers for large payloads such as screenshots).
//! - Reads external clipboard targets and payloads on a separate short-lived connection (matching
//!   Kotlin `X11ClipboardReader`), including XWayland readiness probing on `TARGETS` and incoming
//!   `INCR` transfer assembly up to 64 MiB.

mod atoms;
mod echo;
mod incr;
mod monitor;
mod read;
mod write;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::os::fd::OwnedFd;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use tracing::{debug, info, warn};
use x11rb::connection::Connection;
use x11rb::protocol::xfixes::{ConnectionExt as XfixesExt, SelectionEventMask};
use x11rb::protocol::xproto::{ConnectionExt, CreateWindowAux, EventMask, Window, WindowClass};
use x11rb::rust_connection::RustConnection;

use crate::pasteboard::{
    ClearClipboardOutcome, PasteboardChange, PasteboardContents, PasteboardReadOptions,
    PasteboardSnapshot, RemoteSource,
};

use super::active_app::{ActiveAppResolver, LinuxActiveApp};
use super::mime::{
    MimeReadResult, build_contents_from_reader_with_options, build_mime_payloads, is_concealed,
    is_from_crosspaste,
};
use super::wayland::{create_nonblocking_pipe, wake_pipe};

use atoms::X11Atoms;
use monitor::run_x11_loop;
use read::{
    TARGETS_PROBE_TIMEOUT, TargetsProbeResult, probe_clipboard_targets, read_external_clipboard,
};

const CMD_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct SelectionIdentity {
    pub(super) owner: Window,
    pub(super) timestamp: Option<u32>,
}

/// Returns whether the X11 selection identity remained unchanged across a clipboard read.
///
/// Rejects owner changes, cleared selections (`owner == 0`), and same-owner `TIMESTAMP` updates
/// (when the owner advertised and answered `TIMESTAMP` before the read).
pub(super) fn selection_identity_unchanged(
    before: SelectionIdentity,
    after: SelectionIdentity,
) -> bool {
    if before.owner == 0 || after.owner != before.owner {
        return false;
    }
    if before.timestamp.is_some() && after.timestamp != before.timestamp {
        return false;
    }
    true
}

#[derive(Debug, Clone, Default)]
pub(super) struct X11SnapshotMeta {
    pub(super) change_count: i64,
    pub(super) own_written: bool,
    pub(super) own_local_only: bool,
    pub(super) active_app: Option<LinuxActiveApp>,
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

pub(crate) struct X11SubscriptionGuard {
    id: u64,
    registry: Arc<SubscriberRegistry>,
}

impl Drop for X11SubscriptionGuard {
    fn drop(&mut self) {
        self.registry.remove(self.id);
    }
}

pub(super) type MimePayloads = Vec<(String, Vec<u8>)>;
pub(super) type SharedMimePayloads = Vec<(String, Arc<Vec<u8>>)>;

pub(super) enum Command {
    WriteSelection {
        payloads: MimePayloads,
        local_only: bool,
        reply: mpsc::SyncSender<Option<i64>>,
    },
    ClearSelection {
        expected_change_count: i64,
        reply: mpsc::SyncSender<ClearClipboardOutcome>,
    },
    ReadOwnPayloads {
        reply: mpsc::SyncSender<Option<SharedMimePayloads>>,
    },
    Shutdown,
}

/// Active X11 clipboard backend running a dedicated XFixes + selection-owner event thread.
pub(crate) struct X11Backend {
    owner_window: Window,
    meta: Arc<Mutex<X11SnapshotMeta>>,
    subscribers: Arc<SubscriberRegistry>,
    alive: Arc<AtomicBool>,
    cmd_tx: mpsc::Sender<Command>,
    wake_write_fd: OwnedFd,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl X11Backend {
    /// Connects to `$DISPLAY`, checks `XFixes`, creates a hidden selection-owner window, and
    /// spawns the X11 clipboard event loop. Returns `None` if no X11 display is reachable.
    pub(crate) fn try_start(active_app_resolver: Arc<ActiveAppResolver>) -> Option<Self> {
        let (conn, screen_num) = match RustConnection::connect(None) {
            Ok(pair) => pair,
            Err(e) => {
                debug!("No X11 display to connect to: {e}");
                return None;
            }
        };

        let root = conn.setup().roots.get(screen_num)?.root;
        let atoms = X11Atoms::intern(&conn)?;

        // Query XFixes extension (required for real-time selection ownership notifications).
        let xfixes_available = conn
            .xfixes_query_version(5, 0)
            .ok()
            .and_then(|c| c.reply().ok())
            .is_some();

        let owner_window = conn.generate_id().ok()?;
        conn.create_window(
            x11rb::COPY_FROM_PARENT as u8,
            owner_window,
            root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_OUTPUT,
            0,
            &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        )
        .ok()?;

        let mut xfixes_active = false;
        if xfixes_available {
            if let Err(e) = conn.xfixes_select_selection_input(
                root,
                atoms.clipboard,
                SelectionEventMask::SET_SELECTION_OWNER,
            ) {
                warn!("XFixesSelectSelectionInput failed: {e}; falling back to polling");
            } else {
                info!("X11 clipboard monitor bound via XFixes");
                xfixes_active = true;
            }
        } else {
            warn!("XFixes extension unavailable; X11 clipboard will rely on fallback polling");
        }

        // Initialize change_count to 1 if CLIPBOARD already has an owner at launch.
        let initial_owner = conn
            .get_selection_owner(atoms.clipboard)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| r.owner)
            .unwrap_or(0);
        let _ = conn.flush();

        let meta = Arc::new(Mutex::new(X11SnapshotMeta {
            change_count: i64::from(initial_owner != 0),
            own_written: false,
            own_local_only: false,
            active_app: None,
        }));
        let subscribers = Arc::new(SubscriberRegistry::default());
        let alive = Arc::new(AtomicBool::new(true));
        let (wake_read_fd, wake_write_fd) = create_nonblocking_pipe().ok()?;
        let (cmd_tx, cmd_rx) = mpsc::channel();

        let alive_for_thread = alive.clone();
        let meta_for_thread = meta.clone();
        let subs_for_thread = subscribers.clone();
        let thread = thread::Builder::new()
            .name("crosspaste-x11-clipboard".into())
            .spawn(move || {
                run_x11_loop(
                    conn,
                    owner_window,
                    atoms,
                    xfixes_active,
                    initial_owner,
                    meta_for_thread,
                    subs_for_thread,
                    active_app_resolver,
                    cmd_rx,
                    wake_read_fd,
                );
                alive_for_thread.store(false, Ordering::Release);
            })
            .ok()?;

        Some(Self {
            owner_window,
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

    pub(crate) fn change(&self, known: i64) -> PasteboardChange {
        let (change_count, own_written, own_local_only) = {
            let guard = self.meta.lock().unwrap_or_else(|e| e.into_inner());
            (guard.change_count, guard.own_written, guard.own_local_only)
        };
        if change_count == known {
            return PasteboardChange {
                change_count,
                remote: RemoteSource::Local,
                from_crosspaste: false,
                concealed: false,
                types: Vec::new(),
            };
        }
        if own_written {
            return PasteboardChange {
                change_count,
                remote: RemoteSource::Local,
                from_crosspaste: own_local_only,
                concealed: false,
                types: Vec::new(),
            };
        }

        match probe_clipboard_targets(TARGETS_PROBE_TIMEOUT) {
            TargetsProbeResult::Ready { targets, .. } => {
                let from_crosspaste = is_from_crosspaste(&targets);
                let concealed = is_concealed(&targets);
                PasteboardChange {
                    change_count,
                    remote: RemoteSource::Local,
                    from_crosspaste,
                    concealed,
                    types: targets,
                }
            }
            TargetsProbeResult::NoOwner => PasteboardChange {
                change_count,
                remote: RemoteSource::Local,
                from_crosspaste: false,
                concealed: false,
                types: Vec::new(),
            },
            TargetsProbeResult::Unavailable => {
                // Fail safe: if `TARGETS` could not be inspected within the readiness window,
                // never allow uninspected content (which may carry `x-kde-passwordManagerHint`)
                // through to capture.
                warn!(
                    "X11 CLIPBOARD TARGETS probe timed out at change_count={change_count}; \
                     skipping capture to avoid bypassing privacy hints"
                );
                PasteboardChange {
                    change_count,
                    remote: RemoteSource::Local,
                    from_crosspaste: false,
                    concealed: true,
                    types: Vec::new(),
                }
            }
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

        // If we are the current CLIPBOARD owner, read directly from our in-memory payloads to
        // avoid unnecessary X11 round trips.
        if let Some(own_payloads) = self.read_own_payloads() {
            let mimes: Vec<String> = own_payloads.iter().map(|(m, _)| m.clone()).collect();
            let map: HashMap<&str, &Arc<Vec<u8>>> =
                own_payloads.iter().map(|(m, b)| (m.as_str(), b)).collect();
            return build_contents_from_reader_with_options(&mimes, options, |mime, max_bytes| {
                match map.get(mime) {
                    Some(bytes) if bytes.len() > max_bytes => {
                        warn!(
                            mime,
                            len = bytes.len(),
                            max_bytes,
                            "X11 own clipboard payload exceeded read limit; skipping"
                        );
                        MimeReadResult::Oversized
                    }
                    Some(bytes) => MimeReadResult::Data(bytes.as_ref().clone()),
                    None => MimeReadResult::Unavailable,
                }
            });
        }

        let expected_change_count = self.change_count();
        let snapshot = read_external_clipboard(self.owner_window, options)?;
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
    ) -> X11SubscriptionGuard {
        let id = self.subscribers.add(on_change);
        X11SubscriptionGuard {
            id,
            registry: self.subscribers.clone(),
        }
    }

    fn read_own_payloads(&self) -> Option<SharedMimePayloads> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.send_command(Command::ReadOwnPayloads { reply: reply_tx })?;
        reply_rx.recv_timeout(CMD_TIMEOUT).ok().flatten()
    }

    fn send_command(&self, cmd: Command) -> Option<()> {
        self.cmd_tx.send(cmd).ok()?;
        wake_pipe(&self.wake_write_fd);
        Some(())
    }
}

impl Drop for X11Backend {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(Command::Shutdown);
        wake_pipe(&self.wake_write_fd);
        if let Some(handle) = self.thread.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = handle.join();
        }
    }
}
