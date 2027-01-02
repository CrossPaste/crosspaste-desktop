//! Wayland clipboard selection writing, clearing, cancellation, and non-blocking send streaming.

use std::collections::HashMap;
use std::io::{self, Write};
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use tracing::{debug, warn};
use wayland_client::Proxy;
use wayland_client::backend::ObjectId;

use crate::pasteboard::ClearClipboardOutcome;

use super::echo::make_echo_token_mime;
use super::monitor::{ActiveDevice, ActiveManager, WaylandState};

const SEND_STALL_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_CONCURRENT_SENDS: usize = 32;

pub(super) struct StoredSource {
    pub(super) payloads: HashMap<String, Arc<Vec<u8>>>,
    pub(super) mime_set: Vec<String>,
}

impl WaylandState {
    pub(super) fn on_source_send(&self, source_id: ObjectId, mime_type: &str, fd: OwnedFd) {
        let Some(data) = self
            .active_sources
            .get(&source_id)
            .and_then(|src| src.payloads.get(mime_type))
            .cloned()
        else {
            return;
        };
        // Bound concurrent send workers so stalled peers cannot spawn unbounded threads.
        let prev = self.active_send_threads.fetch_add(1, Ordering::AcqRel);
        if prev >= MAX_CONCURRENT_SENDS {
            self.active_send_threads.fetch_sub(1, Ordering::AcqRel);
            warn!(
                active = prev,
                "Dropping Wayland selection send: too many concurrent transfers"
            );
            return;
        }
        let active_sends = self.active_send_threads.clone();
        // Write on a short-lived worker thread so a slow consumer never stalls the Wayland loop.
        let spawn_result = thread::Builder::new()
            .name("crosspaste-wl-send".into())
            .spawn(move || {
                struct SendCountGuard(Arc<AtomicUsize>);
                impl Drop for SendCountGuard {
                    fn drop(&mut self) {
                        self.0.fetch_sub(1, Ordering::AcqRel);
                    }
                }
                let _guard = SendCountGuard(active_sends);
                if !write_fd_with_timeout(fd, &data, SEND_STALL_TIMEOUT) {
                    debug!("Wayland selection send did not complete (peer closed or stalled)");
                }
            });
        if spawn_result.is_err() {
            self.active_send_threads.fetch_sub(1, Ordering::AcqRel);
        }
    }

    pub(super) fn on_source_cancelled(&mut self, source_id: ObjectId) {
        self.active_sources.remove(&source_id);
        if self.echo_tracker.on_source_cancelled(&source_id) {
            self.meta
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .own_write_origin_change_count = None;
        }
    }

    pub(super) fn handle_write_selection(
        &mut self,
        payloads: Vec<(String, Vec<u8>)>,
        local_only: bool,
    ) -> Option<i64> {
        let mut map = HashMap::with_capacity(payloads.len());
        let mut mime_set = Vec::with_capacity(payloads.len());
        for (mime, bytes) in payloads {
            mime_set.push(mime.clone());
            map.insert(mime, Arc::new(bytes));
        }

        self.next_echo_seq = self.next_echo_seq.wrapping_add(1);
        let echo_token_mime = make_echo_token_mime(self.next_echo_seq);

        let source_id = match (&self.manager, &self.device) {
            (Some(ActiveManager::Ext(mgr)), Some(ActiveDevice::Ext(dev))) => {
                let source = mgr.create_data_source(&self.qh, ());
                for mime in &mime_set {
                    source.offer(mime.clone());
                }
                source.offer(echo_token_mime.clone());
                let id = source.id();
                dev.set_selection(Some(&source));
                id
            }
            (Some(ActiveManager::Wlr(mgr)), Some(ActiveDevice::Wlr(dev))) => {
                let source = mgr.create_data_source(&self.qh, ());
                for mime in &mime_set {
                    source.offer(mime.clone());
                }
                source.offer(echo_token_mime.clone());
                let id = source.id();
                dev.set_selection(Some(&source));
                id
            }
            _ => return None,
        };

        if let Err(e) = self.conn.flush() {
            warn!("Failed to flush Wayland selection write: {e}");
            return None;
        }

        self.active_sources.insert(
            source_id.clone(),
            StoredSource {
                payloads: map,
                mime_set: mime_set.clone(),
            },
        );

        let new_count = {
            let mut guard = self.meta.lock().unwrap_or_else(|e| e.into_inner());
            guard.change_count += 1;
            guard.own_write_origin_change_count = None;
            guard.mime_types = mime_set.clone();
            guard.from_crosspaste = local_only;
            guard.concealed = false;
            guard.active_app = None;
            guard.change_count
        };
        self.echo_tracker.record_own_write(
            source_id,
            echo_token_mime,
            &mime_set,
            local_only,
            new_count,
            self.next_echo_seq,
        );
        Some(new_count)
    }

    pub(super) fn handle_clear_selection(
        &mut self,
        expected_change_count: i64,
    ) -> ClearClipboardOutcome {
        let matches = {
            let guard = self.meta.lock().unwrap_or_else(|e| e.into_inner());
            guard.change_count == expected_change_count
                || guard.own_write_origin_change_count == Some(expected_change_count)
        };
        if !matches {
            return ClearClipboardOutcome::Changed;
        }
        match &self.device {
            Some(ActiveDevice::Ext(dev)) => dev.set_selection(None),
            Some(ActiveDevice::Wlr(dev)) => dev.set_selection(None),
            None => return ClearClipboardOutcome::TemporaryFailure,
        }
        if let Err(e) = self.conn.flush() {
            warn!("Failed to flush Wayland selection clear: {e}");
            return ClearClipboardOutcome::TemporaryFailure;
        }
        if let Some(old) = self.current_offer.take() {
            old.destroy();
        }
        self.next_echo_seq = self.next_echo_seq.wrapping_add(1);
        self.echo_tracker.record_own_clear(self.next_echo_seq);
        let mut guard = self.meta.lock().unwrap_or_else(|e| e.into_inner());
        guard.change_count += 1;
        guard.own_write_origin_change_count = None;
        guard.mime_types.clear();
        guard.from_crosspaste = false;
        guard.concealed = false;
        guard.active_app = None;
        ClearClipboardOutcome::Cleared(guard.change_count)
    }
}

/// Sets `O_NONBLOCK` on a file descriptor so writes never block indefinitely in the kernel
/// when a requesting Wayland client hands over a blocking pipe and stops draining it.
fn set_fd_nonblocking(raw_fd: RawFd) -> bool {
    // SAFETY: `raw_fd` is a valid open file descriptor owned by the caller.
    unsafe {
        let flags = libc::fcntl(raw_fd, libc::F_GETFL);
        if flags < 0 {
            return false;
        }
        if (flags & libc::O_NONBLOCK) != 0 {
            return true;
        }
        libc::fcntl(raw_fd, libc::F_SETFL, flags | libc::O_NONBLOCK) == 0
    }
}

/// Writes `data` completely to `fd`, forcing `O_NONBLOCK` on blocking peer pipes and polling
/// for `POLLOUT` whenever the kernel pipe buffer fills (`WouldBlock`).
pub(super) fn write_fd_with_timeout(fd: OwnedFd, data: &[u8], stall_timeout: Duration) -> bool {
    let raw_fd = fd.as_raw_fd();
    let _ = set_fd_nonblocking(raw_fd);
    let mut file = std::fs::File::from(fd);
    let mut written = 0usize;
    let mut deadline = Instant::now() + stall_timeout;

    while written < data.len() {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return false;
        };
        match file.write(&data[written..]) {
            Ok(0) => return false,
            Ok(n) => {
                written += n;
                deadline = Instant::now() + stall_timeout;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                let timeout_ms =
                    i32::try_from(remaining.as_millis().min(i32::MAX as u128)).unwrap_or(1000);
                let mut pfd = libc::pollfd {
                    fd: raw_fd,
                    events: libc::POLLOUT,
                    revents: 0,
                };
                // SAFETY: `pfd` references `raw_fd` owned by `file` in this scope.
                let rc = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
                if rc < 0 {
                    if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                        continue;
                    }
                    return false;
                }
                if rc == 0 {
                    return false;
                }
                if (pfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL)) != 0 {
                    return false;
                }
            }
            Err(_) => return false,
        }
    }
    true
}
