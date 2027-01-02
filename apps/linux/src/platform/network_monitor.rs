//! Linux network-change (`RTNETLINK`) and sleep/wake monitor.
//!
//! Mirrors Kotlin `LinuxNetworkStateMonitor.kt` plus macOS/Windows sleep/wake recovery:
//! - Opens an `AF_NETLINK` / `NETLINK_ROUTE` socket subscribed to `RTMGRP_LINK`,
//!   `RTMGRP_IPV4_IFADDR`, and `RTMGRP_IPV6_IFADDR`, polling with a bounded 1000 ms timeout so
//!   shutdown is deterministic and joins the worker thread cleanly.
//! - On every poll cycle, compares `CLOCK_BOOTTIME` against `CLOCK_MONOTONIC`: because
//!   `CLOCK_BOOTTIME` advances during system suspend while `CLOCK_MONOTONIC` pauses, a positive
//!   jump in `(boottime - monotonic)` reliably detects system wake across all Linux distros
//!   without requiring D-Bus or systemd permissions.
//! - Debounces burst notifications before invoking `AppHost::notify_network_changed` and
//!   `AppHost::notify_system_wake`.

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const POLL_TIMEOUT_MS: i32 = 1000;
const NETWORK_DEBOUNCE: Duration = Duration::from_millis(500);
const WAKE_DEBOUNCE: Duration = Duration::from_millis(3000);
/// Minimum positive jump in `(CLOCK_BOOTTIME - CLOCK_MONOTONIC)` treated as a system suspend/wake.
const WAKE_SUSPEND_THRESHOLD_MS: i64 = 2000;

/// Stateful detector that recognizes system suspend/wake from `(CLOCK_BOOTTIME - CLOCK_MONOTONIC)`
/// drift with built-in wake deduplication.
#[derive(Debug, Clone)]
pub struct WakeDetector {
    last_suspend_offset_ms: Option<i64>,
    last_wake_boottime_ms: Option<i64>,
}

impl Default for WakeDetector {
    fn default() -> Self {
        Self::new()
    }
}

impl WakeDetector {
    pub fn new() -> Self {
        Self {
            last_suspend_offset_ms: None,
            last_wake_boottime_ms: None,
        }
    }

    /// Feeds the current `(boottime_ms, monotonic_ms)` clock sample and returns `true` when a new
    /// system wake event should be emitted.
    pub fn observe(&mut self, boottime_ms: i64, monotonic_ms: i64) -> bool {
        let offset = boottime_ms.saturating_sub(monotonic_ms);
        let Some(prev_offset) = self.last_suspend_offset_ms else {
            self.last_suspend_offset_ms = Some(offset);
            return false;
        };

        let jump = offset.saturating_sub(prev_offset);
        self.last_suspend_offset_ms = Some(offset);

        if jump < WAKE_SUSPEND_THRESHOLD_MS {
            return false;
        }

        if let Some(last_wake) = self.last_wake_boottime_ms
            && boottime_ms.saturating_sub(last_wake) < WAKE_DEBOUNCE.as_millis() as i64
        {
            return false;
        }
        self.last_wake_boottime_ms = Some(boottime_ms);
        true
    }
}

/// Debounce gate collapsing rapid RTNETLINK bursts (e.g. DHCP + IPv6 SLAAC + link up).
#[derive(Debug, Clone)]
pub struct CoalescingGate {
    min_interval: Duration,
    last_emit: Option<Instant>,
}

impl CoalescingGate {
    pub fn new(min_interval: Duration) -> Self {
        Self {
            min_interval,
            last_emit: None,
        }
    }

    pub fn should_emit(&mut self, now: Instant) -> bool {
        match self.last_emit {
            Some(prev) if now.saturating_duration_since(prev) < self.min_interval => false,
            _ => {
                self.last_emit = Some(now);
                true
            }
        }
    }
}

/// Background RTNETLINK + suspend/wake monitor.
pub struct LinuxNetworkWakeMonitor {
    stop: Arc<AtomicBool>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl LinuxNetworkWakeMonitor {
    /// Starts the background monitor. Both callbacks run on the background thread.
    pub fn start<N, W>(on_network_changed: N, on_system_wake: W) -> Self
    where
        N: Fn() + Send + 'static,
        W: Fn() + Send + 'static,
    {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = stop.clone();

        let handle = std::thread::Builder::new()
            .name("crosspaste-net-monitor".into())
            .spawn(move || {
                run_monitor_loop(stop_bg, on_network_changed, on_system_wake);
            })
            .ok();

        Self {
            stop,
            thread: Mutex::new(handle),
        }
    }

    /// Signals the monitor thread to stop and joins it cleanly before returning.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.thread.lock().unwrap_or_else(|p| p.into_inner()).take() {
            let _ = handle.join();
        }
    }
}

impl Drop for LinuxNetworkWakeMonitor {
    fn drop(&mut self) {
        self.stop();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PollAction {
    Continue,
    Recv,
    DegradeToWakeOnly,
}

fn classify_poll_result(
    ready: libc::c_int,
    revents: libc::c_short,
    errno: Option<i32>,
) -> PollAction {
    if ready < 0 {
        return if errno == Some(libc::EINTR) {
            PollAction::Continue
        } else {
            PollAction::DegradeToWakeOnly
        };
    }
    if ready == 0 {
        return PollAction::Continue;
    }
    if (revents & (libc::POLLHUP | libc::POLLNVAL)) != 0 {
        return PollAction::DegradeToWakeOnly;
    }
    if (revents & (libc::POLLIN | libc::POLLERR)) != 0 {
        return PollAction::Recv;
    }
    PollAction::DegradeToWakeOnly
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecvOutcome {
    NotifyNetworkChanged,
    Ignore,
    DegradeToWakeOnly,
}

fn classify_recv_result(n: isize, revents: libc::c_short, errno: Option<i32>) -> RecvOutcome {
    if n > 0 {
        return RecvOutcome::NotifyNetworkChanged;
    }
    if n == 0 {
        return if (revents & libc::POLLERR) != 0 {
            RecvOutcome::DegradeToWakeOnly
        } else {
            RecvOutcome::Ignore
        };
    }
    match errno {
        // On AF_NETLINK sockets, a burst of events overflows the receive buffer and sets
        // `sk_err = ENOBUFS` (signaled as `POLLERR`). `recv()` clears the error and reports
        // `ENOBUFS`; treat it as a debounced network change instead of spinning on `POLLERR`.
        Some(libc::ENOBUFS) => RecvOutcome::NotifyNetworkChanged,
        Some(libc::EINTR) => RecvOutcome::Ignore,
        Some(e)
            if (e == libc::EAGAIN || e == libc::EWOULDBLOCK) && (revents & libc::POLLERR) == 0 =>
        {
            RecvOutcome::Ignore
        }
        _ => RecvOutcome::DegradeToWakeOnly,
    }
}

fn run_monitor_loop<N, W>(stop: Arc<AtomicBool>, on_network_changed: N, on_system_wake: W)
where
    N: Fn(),
    W: Fn(),
{
    let netlink_fd = open_rtnetlink_socket();
    let mut wake_detector = WakeDetector::new();
    let mut net_gate = CoalescingGate::new(NETWORK_DEBOUNCE);
    let mut buf = [0u8; 8192];

    if let Some((boot, mono)) = read_linux_clocks_ms() {
        let _ = wake_detector.observe(boot, mono);
    }

    while !stop.load(Ordering::Acquire) {
        if let Some(raw_fd) = netlink_fd.as_ref().map(AsRawFd::as_raw_fd) {
            let mut pfd = libc::pollfd {
                fd: raw_fd,
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: `pfd` points to a single valid `pollfd` struct.
            let ready = unsafe { libc::poll(&mut pfd, 1, POLL_TIMEOUT_MS) };
            if stop.load(Ordering::Acquire) {
                break;
            }
            let poll_errno = (ready < 0)
                .then(|| std::io::Error::last_os_error().raw_os_error())
                .flatten();
            match classify_poll_result(ready, pfd.revents, poll_errno) {
                PollAction::Continue => {}
                PollAction::DegradeToWakeOnly => {
                    tracing::warn!(
                        ready,
                        revents = pfd.revents,
                        errno = ?poll_errno,
                        "RTNETLINK poll failed; switching to wake-only"
                    );
                    drop(netlink_fd);
                    run_wake_only_loop(&stop, &mut wake_detector, &on_system_wake);
                    return;
                }
                PollAction::Recv => {
                    // SAFETY: `raw_fd` is a valid open netlink socket owned by `netlink_fd` and
                    // `buf` is writable for `buf.len()`.
                    let n = unsafe {
                        libc::recv(
                            raw_fd,
                            buf.as_mut_ptr().cast::<libc::c_void>(),
                            buf.len(),
                            libc::MSG_DONTWAIT,
                        )
                    };
                    let recv_errno = (n < 0)
                        .then(|| std::io::Error::last_os_error().raw_os_error())
                        .flatten();
                    match classify_recv_result(n, pfd.revents, recv_errno) {
                        RecvOutcome::NotifyNetworkChanged => {
                            if recv_errno == Some(libc::ENOBUFS) {
                                tracing::debug!(
                                    "RTNETLINK socket overflowed (ENOBUFS); notifying network change"
                                );
                            }
                            if net_gate.should_emit(Instant::now()) {
                                on_network_changed();
                            }
                        }
                        RecvOutcome::Ignore => {}
                        RecvOutcome::DegradeToWakeOnly => {
                            tracing::warn!(
                                n,
                                revents = pfd.revents,
                                errno = ?recv_errno,
                                "RTNETLINK recv failed; switching to wake-only"
                            );
                            drop(netlink_fd);
                            run_wake_only_loop(&stop, &mut wake_detector, &on_system_wake);
                            return;
                        }
                    }
                }
            }
        } else {
            // Restricted environment without netlink access: still check for suspend/wake.
            std::thread::sleep(Duration::from_millis(POLL_TIMEOUT_MS as u64));
        }

        if let Some((boot, mono)) = read_linux_clocks_ms()
            && wake_detector.observe(boot, mono)
        {
            on_system_wake();
        }
    }
}

fn run_wake_only_loop<W: Fn()>(
    stop: &AtomicBool,
    wake_detector: &mut WakeDetector,
    on_system_wake: &W,
) {
    while !stop.load(Ordering::Acquire) {
        std::thread::sleep(Duration::from_millis(POLL_TIMEOUT_MS as u64));
        if stop.load(Ordering::Acquire) {
            break;
        }
        if let Some((boot, mono)) = read_linux_clocks_ms()
            && wake_detector.observe(boot, mono)
        {
            on_system_wake();
        }
    }
}

fn open_rtnetlink_socket() -> Option<OwnedFd> {
    // SAFETY: Standard POSIX/Linux socket creation with valid AF_NETLINK / NETLINK_ROUTE constants.
    let fd = unsafe {
        libc::socket(
            libc::AF_NETLINK,
            libc::SOCK_RAW | libc::SOCK_CLOEXEC,
            libc::NETLINK_ROUTE,
        )
    };
    if fd < 0 {
        tracing::warn!(
            "Failed to open RTNETLINK socket: {}",
            std::io::Error::last_os_error()
        );
        return None;
    }
    // SAFETY: `fd` is a newly created, valid, uniquely owned file descriptor.
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };

    // SAFETY: `sockaddr_nl` is a POD C struct; zero-initialization is valid.
    let mut addr: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
    addr.nl_family = libc::AF_NETLINK as libc::sa_family_t;
    addr.nl_groups =
        (libc::RTMGRP_LINK | libc::RTMGRP_IPV4_IFADDR | libc::RTMGRP_IPV6_IFADDR) as u32;

    // SAFETY: `addr` is properly initialized and sized for `bind`.
    let rc = unsafe {
        libc::bind(
            owned.as_raw_fd(),
            (&addr as *const libc::sockaddr_nl).cast::<libc::sockaddr>(),
            std::mem::size_of::<libc::sockaddr_nl>() as libc::socklen_t,
        )
    };
    if rc < 0 {
        tracing::warn!(
            "Failed to bind RTNETLINK socket: {}",
            std::io::Error::last_os_error()
        );
        return None;
    }

    Some(owned)
}

fn read_linux_clocks_ms() -> Option<(i64, i64)> {
    let boot = read_clock_ms(libc::CLOCK_BOOTTIME)?;
    let mono = read_clock_ms(libc::CLOCK_MONOTONIC)?;
    Some((boot, mono))
}

fn read_clock_ms(clock_id: libc::clockid_t) -> Option<i64> {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` is a valid mutable `libc::timespec`.
    if unsafe { libc::clock_gettime(clock_id, &mut ts) } != 0 {
        return None;
    }
    Some(ts.tv_sec.saturating_mul(1000) + (ts.tv_nsec / 1_000_000))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wake_detector_triggers_only_on_suspend_offset_jump_and_deduplicates() {
        let mut det = WakeDetector::new();
        // Initial baseline sample
        assert!(!det.observe(10_000, 10_000));
        // Normal running (both clocks advance equally)
        assert!(!det.observe(11_000, 11_000));
        assert!(!det.observe(12_000, 11_995));
        // System suspended for 30 seconds: boottime advances +30_000 while monotonic stays flat
        assert!(det.observe(42_000, 12_000));
        // Another jump inside 3s debounce window is suppressed
        assert!(!det.observe(44_500, 12_100));
        // Subsequent jump after debounce window triggers again
        assert!(det.observe(60_000, 15_000));
    }

    #[test]
    fn coalescing_gate_collapses_rapid_netlink_bursts() {
        let t0 = Instant::now();
        let mut gate = CoalescingGate::new(Duration::from_millis(500));
        assert!(gate.should_emit(t0));
        assert!(!gate.should_emit(t0 + Duration::from_millis(100)));
        assert!(!gate.should_emit(t0 + Duration::from_millis(499)));
        assert!(gate.should_emit(t0 + Duration::from_millis(500)));
    }

    #[test]
    fn classify_poll_and_recv_handle_pollerr_enobufs_and_fatal_events() {
        assert_eq!(classify_poll_result(0, 0, None), PollAction::Continue);
        assert_eq!(
            classify_poll_result(-1, 0, Some(libc::EINTR)),
            PollAction::Continue
        );
        assert_eq!(
            classify_poll_result(-1, 0, Some(libc::EBADF)),
            PollAction::DegradeToWakeOnly
        );
        assert_eq!(
            classify_poll_result(1, libc::POLLHUP, None),
            PollAction::DegradeToWakeOnly
        );
        assert_eq!(
            classify_poll_result(1, libc::POLLNVAL, None),
            PollAction::DegradeToWakeOnly
        );
        assert_eq!(
            classify_poll_result(1, libc::POLLERR | libc::POLLHUP, None),
            PollAction::DegradeToWakeOnly
        );
        assert_eq!(
            classify_poll_result(1, libc::POLLIN, None),
            PollAction::Recv
        );
        assert_eq!(
            classify_poll_result(1, libc::POLLERR, None),
            PollAction::Recv
        );

        assert_eq!(
            classify_recv_result(64, libc::POLLIN, None),
            RecvOutcome::NotifyNetworkChanged
        );
        assert_eq!(
            classify_recv_result(-1, libc::POLLERR, Some(libc::ENOBUFS)),
            RecvOutcome::NotifyNetworkChanged
        );
        assert_eq!(
            classify_recv_result(-1, libc::POLLIN, Some(libc::EAGAIN)),
            RecvOutcome::Ignore
        );
        assert_eq!(
            classify_recv_result(-1, libc::POLLERR, Some(libc::EAGAIN)),
            RecvOutcome::DegradeToWakeOnly
        );
        assert_eq!(
            classify_recv_result(-1, libc::POLLERR, Some(libc::EBADF)),
            RecvOutcome::DegradeToWakeOnly
        );
        assert_eq!(
            classify_recv_result(0, libc::POLLERR, None),
            RecvOutcome::DegradeToWakeOnly
        );
    }
}
