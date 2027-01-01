//! Wayland clipboard MIME read-back (inline own-source lookup and timed external pipe reads).

use std::io::{self, Read};
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tracing::warn;

use crate::linux::mime::MimeReadResult;

use super::echo::ReadMimeTarget;
use super::monitor::WaylandState;
use super::{ReadMimeReply, create_nonblocking_pipe};

pub(super) const READ_TIMEOUT: Duration = Duration::from_secs(2);

impl WaylandState {
    pub(super) fn handle_read_mime(
        &self,
        expected_change_count: i64,
        mime_type: &str,
    ) -> ReadMimeReply {
        let current_count = self
            .meta
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .change_count;
        if current_count != expected_change_count {
            return ReadMimeReply::Unavailable;
        }

        // Serve directly from memory only when the active selection matches our current own source.
        match self.echo_tracker.resolve_read_target(expected_change_count) {
            ReadMimeTarget::InlineOwn(source_id) => self
                .active_sources
                .get(source_id)
                .and_then(|src| src.payloads.get(mime_type))
                .map_or(ReadMimeReply::Unavailable, |data| {
                    ReadMimeReply::Inline(Arc::clone(data))
                }),
            ReadMimeTarget::ExternalOffer(expected_offer_id) => {
                let Some(offer) = self
                    .current_offer
                    .as_ref()
                    .filter(|offer| offer.id() == *expected_offer_id)
                else {
                    return ReadMimeReply::Unavailable;
                };

                let Ok((read_fd, write_fd)) = create_nonblocking_pipe() else {
                    return ReadMimeReply::Unavailable;
                };
                offer.receive(mime_type.to_owned(), write_fd.as_fd());
                let _ = self.conn.flush();
                // Close our write end immediately so the reader receives EOF once the source finishes.
                drop(write_fd);
                ReadMimeReply::Pipe(read_fd)
            }
            ReadMimeTarget::Unavailable => ReadMimeReply::Unavailable,
        }
    }
}

pub(super) fn read_fd_with_timeout(
    fd: OwnedFd,
    timeout: Duration,
    max_bytes: usize,
) -> MimeReadResult {
    let deadline = Instant::now() + timeout;
    let raw_fd = fd.as_raw_fd();
    let mut file = std::fs::File::from(fd);
    let mut out = Vec::new();
    let mut buf = [0u8; 16 * 1024];

    loop {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return MimeReadResult::Unavailable;
        };
        let timeout_ms = i32::try_from(remaining.as_millis().min(i32::MAX as u128)).unwrap_or(1000);
        let mut pfd = libc::pollfd {
            fd: raw_fd,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: `pfd` references `raw_fd` owned by `file` in this scope.
        let rc = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
        if rc < 0 {
            if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return MimeReadResult::Unavailable;
        }
        if rc == 0 {
            return MimeReadResult::Unavailable;
        }

        match file.read(&mut buf) {
            Ok(0) => return MimeReadResult::Data(out),
            Ok(n) => {
                if out.len().saturating_add(n) > max_bytes {
                    warn!("Wayland clipboard payload exceeded {max_bytes} bytes; aborting read");
                    return MimeReadResult::Oversized;
                }
                out.extend_from_slice(&buf[..n]);
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return MimeReadResult::Unavailable,
        }
    }
}
