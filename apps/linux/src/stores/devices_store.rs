//! GTK-free devices & Pairing v3 store backed by [`LatestValueMailbox`].
//!
//! Canonical L2 store matching macOS `DevicesStore.swift` and Windows `DevicesStore.cs`.

use crosspaste_ui_core::{
    DEFAULT_SYNC_PORT, PAIRING_ACCEPTANCE_WINDOW_RENEW_INTERVAL_SECS,
    PAIRING_DEFAULT_PIN_LIFETIME_SECONDS, PAIRING_PIN_LENGTH, PAIRING_QR_BITMAP_SIZE,
    PAIRING_QR_LIFETIME_SECONDS, PAIRING_QR_MAX_DISPLAY_SIZE, PAIRING_QR_MIN_DISPLAY_SIZE,
    PAIRING_QR_QUIET_ZONE_MODULES, PAIRING_QR_WIDTH_RATIO, PairingSessionState,
    PairingSessionViewModel,
};
use qrcodegen::{QrCode, QrCodeEcc};

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use crosspaste_ui_core::{
    AppHost, DeviceUiModel, DevicesListener, DevicesSnapshot, NearbyDeviceViewModel, UiError,
};

use crate::mailbox::{CoalescedSubscription, LatestValueMailbox};
use crate::stores::CancelableSubscription;

/// Abstract host seam for [`DevicesStore`].
pub trait DevicesHost: Send + Sync {
    fn subscribe_devices(
        &self,
        listener: Arc<dyn DevicesListener>,
    ) -> Result<Box<dyn CancelableSubscription>, UiError>;
}

impl DevicesHost for AppHost {
    fn subscribe_devices(
        &self,
        listener: Arc<dyn DevicesListener>,
    ) -> Result<Box<dyn CancelableSubscription>, UiError> {
        AppHost::subscribe_devices(self, listener)
            .map(|handle| Box::new(handle) as Box<dyn CancelableSubscription>)
    }
}

struct MailboxDevicesListener<W>
where
    W: Fn() + Send + Sync + 'static,
{
    mailbox: Arc<LatestValueMailbox<DevicesSnapshot>>,
    /// Captures the `show_pairing_code_seq` of the very first snapshot delivered by this
    /// subscription before mailbox coalescing can overwrite it, so a remote `/sync/showPairingCode`
    /// update (`0 -> 1`) coalesced with the initial snapshot before the first GTK drain still
    /// wakes the Main Window.
    first_delivered_seq: Arc<Mutex<Option<u64>>>,
    schedule_wakeup: W,
}

impl<W> DevicesListener for MailboxDevicesListener<W>
where
    W: Fn() + Send + Sync + 'static,
{
    fn on_devices_changed(&self, snapshot: DevicesSnapshot) {
        if !self.mailbox.is_closed() {
            let seq = snapshot.show_pairing_code_seq;
            let mut guard = self
                .first_delivered_seq
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if guard.is_none() {
                *guard = Some(seq);
            }
        }
        if self.mailbox.push(snapshot) {
            (self.schedule_wakeup)();
        }
    }
}

/// Side-effect instructions computed when a new [`DevicesSnapshot`] is applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DevicesDrainOutcome {
    /// Whether the Main Window should be brought forward on its current route (remote
    /// `/sync/showPairingCode` wakeup or a newly arrived visible acceptor PIN token).
    pub should_wake_window: bool,
    /// Acceptor session IDs that newly entered a self-dismissing state (`TRUSTED` / `CANCELLED`)
    /// and should be dismissed via `AppHost::pairing_v3_dismiss`.
    pub self_dismiss_ids: Vec<String>,
}

/// App-scoped GTK-free store for local/paired/nearby devices, Pairing v3 sessions, and manual
/// refresh state.
pub struct DevicesStore {
    snapshot: Option<DevicesSnapshot>,
    show_offline_devices: bool,
    last_show_pairing_code_seq: Option<u64>,
    known_visible_acceptor_ids: HashSet<String>,
    dismissing_session_ids: HashSet<String>,
    has_observed_initial_devices: bool,
    manual_refreshing_devices: HashSet<String>,
    subscription: CoalescedSubscription<DevicesSnapshot>,
    first_delivered_seq: Option<Arc<Mutex<Option<u64>>>>,
}

impl Default for DevicesStore {
    fn default() -> Self {
        Self::new()
    }
}

impl DevicesStore {
    pub fn new() -> Self {
        Self {
            snapshot: None,
            show_offline_devices: false,
            last_show_pairing_code_seq: None,
            known_visible_acceptor_ids: HashSet::new(),
            dismissing_session_ids: HashSet::new(),
            has_observed_initial_devices: false,
            manual_refreshing_devices: HashSet::new(),
            subscription: CoalescedSubscription::new(),
            first_delivered_seq: None,
        }
    }

    pub fn attach<W>(&mut self, host: &dyn DevicesHost, schedule_wakeup: W) -> Result<(), UiError>
    where
        W: Fn() + Send + Sync + 'static,
    {
        self.detach();
        let mailbox = LatestValueMailbox::new();
        let first_delivered_seq = Arc::new(Mutex::new(None));
        let listener: Arc<dyn DevicesListener> = Arc::new(MailboxDevicesListener {
            mailbox: mailbox.clone(),
            first_delivered_seq: first_delivered_seq.clone(),
            schedule_wakeup,
        });
        match host.subscribe_devices(listener) {
            Ok(sub) => {
                self.subscription.install(mailbox, sub);
                self.first_delivered_seq = Some(first_delivered_seq);
                Ok(())
            }
            Err(err) => {
                mailbox.close();
                Err(err)
            }
        }
    }

    pub fn detach(&mut self) {
        self.subscription.detach();
        self.first_delivered_seq = None;
    }

    /// Drains the latest coalesced [`DevicesSnapshot`] from the mailbox and computes wake/dismiss
    /// actions for the UI shell.
    pub fn drain_mailbox(&mut self) -> Option<DevicesDrainOutcome> {
        let snapshot = self.subscription.take_latest()?;
        if self.last_show_pairing_code_seq.is_none()
            && let Some(baseline) = self.first_delivered_seq.as_ref()
            && let Some(first_seq) = *baseline
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
        {
            self.last_show_pairing_code_seq = Some(first_seq);
        }
        Some(self.apply_snapshot(snapshot))
    }

    /// Applies `snapshot` to store state and returns any wake/self-dismiss side effects.
    pub fn apply_snapshot(&mut self, snapshot: DevicesSnapshot) -> DevicesDrainOutcome {
        let next_seq = snapshot.show_pairing_code_seq;
        let prev_seq = self.last_show_pairing_code_seq.replace(next_seq);

        let visible_acceptors =
            PairingTokenCardLogic::visible_token_card_sessions(&snapshot.pairing_sessions);
        let visible_acceptor_ids: HashSet<String> = visible_acceptors
            .iter()
            .map(|s| s.session_id.clone())
            .collect();
        let current_session_ids: HashSet<String> = snapshot
            .pairing_sessions
            .iter()
            .map(|s| s.session_id.clone())
            .collect();
        self.dismissing_session_ids
            .retain(|id| current_session_ids.contains(id));

        let has_new_visible_acceptor = if !self.has_observed_initial_devices {
            self.has_observed_initial_devices = true;
            !visible_acceptor_ids.is_empty()
        } else {
            visible_acceptor_ids
                .iter()
                .any(|id| !self.known_visible_acceptor_ids.contains(id))
        };
        self.known_visible_acceptor_ids = visible_acceptor_ids;

        let mut self_dismiss_ids = Vec::new();
        for sid in PairingTokenCardLogic::self_dismissing_session_ids(&snapshot.pairing_sessions) {
            if self.dismissing_session_ids.insert(sid.clone()) {
                self_dismiss_ids.push(sid);
            }
        }

        self.snapshot = Some(snapshot);

        DevicesDrainOutcome {
            should_wake_window: should_wake_on_pairing_code_seq(prev_seq, next_seq)
                || has_new_visible_acceptor,
            self_dismiss_ids,
        }
    }

    /// Replaces the stored snapshot directly without triggering wake/dismiss transitions (intended
    /// for unit/UI test fixtures).
    pub fn set_snapshot_for_test(&mut self, snapshot: Option<DevicesSnapshot>) {
        self.snapshot = snapshot;
    }

    pub fn snapshot(&self) -> Option<&DevicesSnapshot> {
        self.snapshot.as_ref()
    }

    pub fn snapshot_mut(&mut self) -> Option<&mut DevicesSnapshot> {
        self.snapshot.as_mut()
    }

    pub fn paired_device(&self, app_instance_id: &str) -> Option<DeviceUiModel> {
        let snap = self.snapshot.as_ref()?;
        snap.online_devices
            .iter()
            .chain(snap.offline_devices.iter())
            .find(|d| d.app_instance_id == app_instance_id)
            .cloned()
    }

    pub fn nearby_device(&self, app_instance_id: &str) -> Option<NearbyDeviceViewModel> {
        let snap = self.snapshot.as_ref()?;
        snap.nearby_devices
            .iter()
            .find(|d| d.app_instance_id == app_instance_id)
            .cloned()
    }

    pub fn show_offline_devices(&self) -> bool {
        self.show_offline_devices
    }

    pub fn set_show_offline_devices(&mut self, show: bool) {
        self.show_offline_devices = show;
    }

    pub fn toggle_show_offline_devices(&mut self) -> bool {
        self.show_offline_devices = !self.show_offline_devices;
        self.show_offline_devices
    }

    pub fn is_manual_refreshing(&self, app_instance_id: &str) -> bool {
        self.manual_refreshing_devices.contains(app_instance_id)
    }

    /// Marks `app_instance_id` as refreshing; returns `true` if newly inserted.
    pub fn start_manual_refresh(&mut self, app_instance_id: String) -> bool {
        self.manual_refreshing_devices.insert(app_instance_id)
    }

    pub fn finish_manual_refresh(&mut self, app_instance_id: &str) -> bool {
        self.manual_refreshing_devices.remove(app_instance_id)
    }
}

impl Drop for DevicesStore {
    fn drop(&mut self) {
        self.detach();
    }
}

/// Crisp, integer-scaled RGBA8 QR code bitmap matching Kotlin `DesktopQRCodeImage.kt`
/// (pure white background, 4-module quiet zone, zero antialiasing).
#[derive(Debug, Clone)]
pub struct QrCodeRgba {
    pub width: i32,
    pub height: i32,
    pub module_count: i32,
    pub rgba: Vec<u8>,
}

/// Encodes `payload` into a pixel-aligned RGBA8 QR bitmap of `pixel_size × pixel_size`.
pub fn render_qr_code_rgba(payload: &str, pixel_size: i32, quiet_zone: i32) -> Option<QrCodeRgba> {
    if payload.is_empty() || pixel_size <= 0 || quiet_zone < 0 {
        return None;
    }
    let qr = QrCode::encode_text(payload, QrCodeEcc::Low).ok()?;
    let modules = qr.size();
    if modules <= 0 {
        return None;
    }

    let total_modules = modules + quiet_zone * 2;
    let scale = (pixel_size / total_modules).max(1);
    let draw_size = modules * scale;
    let pad = (pixel_size - draw_size) / 2;

    let size_usize = usize::try_from(pixel_size).ok()?;
    let byte_len = size_usize.checked_mul(size_usize)?.checked_mul(4)?;
    let mut rgba = vec![0xFFu8; byte_len];

    for my in 0..modules {
        for mx in 0..modules {
            if !qr.get_module(mx, my) {
                continue;
            }
            let x0 = (pad + mx * scale).max(0);
            let y0 = (pad + my * scale).max(0);
            let x1 = (pad + (mx + 1) * scale).min(pixel_size);
            let y1 = (pad + (my + 1) * scale).min(pixel_size);
            for py in y0..y1 {
                let row = (py as usize) * size_usize * 4;
                for px in x0..x1 {
                    let off = row + (px as usize) * 4;
                    rgba[off] = 0x00;
                    rgba[off + 1] = 0x00;
                    rgba[off + 2] = 0x00;
                    rgba[off + 3] = 0xFF;
                }
            }
        }
    }

    Some(QrCodeRgba {
        width: pixel_size,
        height: pixel_size,
        module_count: modules,
        rgba,
    })
}

/// Decides whether a new `show_pairing_code_seq` should wake up the Main Window.
///
/// The initial snapshot (`prev == None`) only records the baseline without spuriously opening the
/// window; any subsequent increase (including the very first `0 -> 1` remote request) wakes up.
pub fn should_wake_on_pairing_code_seq(prev: Option<u64>, next: u64) -> bool {
    prev.is_some_and(|p| next > p)
}

/// Exact metrics matching Kotlin `TokenView.kt`, `TokenInputRow.kt`, and `DesktopAppSize.kt`.
pub struct TokenViewMetrics;

impl TokenViewMetrics {
    pub const CARD_WIDTH: i32 = 320;
    pub const CARD_CORNER_RADIUS: i32 = 16;
    pub const DIGIT_BOX_WIDTH: i32 = 36;
    pub const DIGIT_BOX_HEIGHT: i32 = 48;
    pub const DIGIT_BOX_CORNER_RADIUS: i32 = 12;
    pub const DIGIT_BOX_SPACING: i32 = 14;
    pub const PROGRESS_BAR_WIDTH_RATIO: f64 = 0.9;
    pub const PROGRESS_BAR_HEIGHT: i32 = 6;
    pub const TOP_OFFSET: i32 = 36;
}

/// Exact sizing and countdown helpers matching Kotlin `PairingCodeContentView.kt` and
/// `DesktopQRCodeImage.kt`, backed by `crosspaste_ui_core::devices`.
pub struct PairingCodeMetrics;

impl PairingCodeMetrics {
    pub const QR_BITMAP_SIZE: i32 = PAIRING_QR_BITMAP_SIZE;
    pub const QR_QUIET_ZONE_MODULES: i32 = PAIRING_QR_QUIET_ZONE_MODULES;
    pub const QR_WIDTH_RATIO: f64 = PAIRING_QR_WIDTH_RATIO;
    pub const QR_MIN_DISPLAY_SIZE: i32 = PAIRING_QR_MIN_DISPLAY_SIZE as i32;
    pub const QR_MAX_DISPLAY_SIZE: i32 = PAIRING_QR_MAX_DISPLAY_SIZE as i32;
    pub const QR_LIFETIME_SECONDS: i64 = PAIRING_QR_LIFETIME_SECONDS;

    pub fn qr_display_size(available_width: i32) -> i32 {
        crosspaste_ui_core::pairing_qr_display_size(f64::from(available_width)).round() as i32
    }

    pub fn qr_seconds_remaining(expires_at_ms: i64, now_epoch_ms: i64) -> i64 {
        crosspaste_ui_core::pairing_qr_seconds_remaining(expires_at_ms, now_epoch_ms)
    }
}

/// Thin adapter over `crosspaste_ui_core::devices` pairing token card logic.
pub struct PairingTokenCardLogic;

impl PairingTokenCardLogic {
    pub const DEFAULT_PIN_LIFETIME_SECONDS: f64 = PAIRING_DEFAULT_PIN_LIFETIME_SECONDS;
    pub const ACCEPTANCE_WINDOW_RENEW_INTERVAL_SECS: u64 =
        PAIRING_ACCEPTANCE_WINDOW_RENEW_INTERVAL_SECS;

    pub fn is_self_dismissing(state: PairingSessionState) -> bool {
        crosspaste_ui_core::is_pairing_session_self_dismissing(state)
    }

    pub fn visible_token_card_sessions(
        sessions: &[PairingSessionViewModel],
    ) -> Vec<PairingSessionViewModel> {
        crosspaste_ui_core::visible_token_card_sessions(sessions)
    }

    pub fn self_dismissing_session_ids(sessions: &[PairingSessionViewModel]) -> Vec<String> {
        crosspaste_ui_core::self_dismissing_session_ids(sessions)
    }

    pub fn latest_initiator_session(
        sessions: &[PairingSessionViewModel],
        peer_app_instance_id: &str,
    ) -> Option<PairingSessionViewModel> {
        crosspaste_ui_core::latest_initiator_session(sessions, peer_app_instance_id)
    }

    pub fn latest_active_initiator_session(
        sessions: &[PairingSessionViewModel],
        peer_app_instance_id: &str,
    ) -> Option<PairingSessionViewModel> {
        crosspaste_ui_core::latest_active_initiator_session(sessions, peer_app_instance_id)
    }

    pub fn seconds_until(expires_at_ms: i64, now_epoch_ms: i64) -> i64 {
        crosspaste_ui_core::pairing_seconds_until(expires_at_ms, now_epoch_ms)
    }

    pub fn pin_progress(seconds_remaining: i64) -> f64 {
        crosspaste_ui_core::pairing_pin_progress(
            seconds_remaining,
            Self::DEFAULT_PIN_LIFETIME_SECONDS,
        )
    }
}

/// Thin adapter over `crosspaste_ui_core::devices` modal input sanitizers and validators.
pub struct DevicesInputValidation;

impl DevicesInputValidation {
    pub const PIN_LENGTH: usize = PAIRING_PIN_LENGTH;
    pub const DEFAULT_PORT: &'static str = DEFAULT_SYNC_PORT;

    pub fn format_ip_input(raw: &str) -> String {
        crosspaste_ui_core::format_ip_input(raw)
    }

    pub fn sanitize_host_input(raw: &str) -> String {
        crosspaste_ui_core::sanitize_host_input(raw)
    }

    pub fn format_port_input(raw: &str) -> String {
        crosspaste_ui_core::sanitize_port_input(raw)
    }

    pub fn sanitize_pin_input(raw: &str) -> String {
        crosspaste_ui_core::sanitize_pin_input(raw)
    }

    pub fn parse_valid_port(raw: &str) -> Option<u16> {
        crosspaste_ui_core::parse_valid_port(raw)
    }

    pub fn is_valid_add_device_input(ip: &str, port: &str) -> bool {
        crosspaste_ui_core::is_valid_add_device_input(ip, port)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crosspaste_ui_core::{
        DevicePlatformKind, LocalDeviceViewModel, PairingSessionState, PairingSessionViewModel,
    };
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    struct FakeSub(Arc<AtomicBool>);
    impl CancelableSubscription for FakeSub {
        fn cancel(&self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    struct FakeDevicesHost {
        listener: Mutex<Option<Arc<dyn DevicesListener>>>,
        cancelled: Arc<AtomicBool>,
    }

    impl FakeDevicesHost {
        fn new() -> Self {
            Self {
                listener: Mutex::new(None),
                cancelled: Arc::new(AtomicBool::new(false)),
            }
        }

        fn emit(&self, snapshot: DevicesSnapshot) {
            if let Some(l) = self.listener.lock().unwrap().as_ref() {
                l.on_devices_changed(snapshot);
            }
        }
    }

    impl DevicesHost for FakeDevicesHost {
        fn subscribe_devices(
            &self,
            listener: Arc<dyn DevicesListener>,
        ) -> Result<Box<dyn CancelableSubscription>, UiError> {
            *self.listener.lock().unwrap() = Some(listener);
            Ok(Box::new(FakeSub(self.cancelled.clone())))
        }
    }

    fn base_snapshot(seq: u64, sessions: Vec<PairingSessionViewModel>) -> DevicesSnapshot {
        DevicesSnapshot {
            revision: 1,
            local_device: LocalDeviceViewModel {
                app_instance_id: "local-1".into(),
                device_name: "Linux".into(),
                user_name: "tester".into(),
                app_version: "3.0.0".into(),
                device_id: "dev-1".into(),
                platform_kind: DevicePlatformKind::Linux,
                platform_display_name: "Linux".into(),
                platform_version: "6.8".into(),
                arch: "x86_64".into(),
                port: 13135,
                cloud_entitled: false,
                cloud_link_state: crosspaste_ui_core::CloudLinkState::Disconnected,
                cloud_allow_send: true,
                cloud_allow_receive: true,
            },
            online_devices: Vec::new(),
            offline_devices: Vec::new(),
            nearby_devices: Vec::new(),
            blocked_devices: Vec::new(),
            searching_nearby: false,
            unverified_device: None,
            pairing_sessions: sessions,
            acceptance_open_until: 0,
            acceptance_locked: false,
            show_pairing_code_seq: seq,
            qr_code_payload: None,
            qr_code_expires_at: 0,
        }
    }

    fn acceptor_session(id: &str, state: PairingSessionState) -> PairingSessionViewModel {
        PairingSessionViewModel {
            session_id: id.into(),
            role: crosspaste_ui_core::PairingRole::Acceptor,
            peer_display_name: "Peer".into(),
            peer_app_instance_id: "peer-1".into(),
            peer_key_fingerprint_display: "AA:BB:CC".into(),
            pin: Some("123456".into()),
            pin_expires_at: 99_999,
            token_generation: 1,
            state,
            created_at: 1_000,
        }
    }

    #[test]
    fn detects_pairing_wakeup_deduplicates_self_dismiss_and_cancels_on_detach() {
        let host = FakeDevicesHost::new();
        let wakeups = Arc::new(AtomicUsize::new(0));
        let w = wakeups.clone();

        let mut store = DevicesStore::new();
        store
            .attach(&host, move || {
                w.fetch_add(1, Ordering::SeqCst);
            })
            .unwrap();

        // First snapshot with no sessions and seq=0 does not wake window.
        host.emit(base_snapshot(0, Vec::new()));
        assert_eq!(wakeups.load(Ordering::SeqCst), 1);
        let out = store.drain_mailbox().unwrap();
        assert!(!out.should_wake_window);
        assert!(out.self_dismiss_ids.is_empty());

        // Incoming acceptor session wakes window.
        host.emit(base_snapshot(
            0,
            vec![acceptor_session("s1", PairingSessionState::PinAvailable)],
        ));
        let out = store.drain_mailbox().unwrap();
        assert!(out.should_wake_window);

        // Same visible acceptor session again does NOT re-wake window.
        host.emit(base_snapshot(
            0,
            vec![acceptor_session("s1", PairingSessionState::PinAvailable)],
        ));
        let out = store.drain_mailbox().unwrap();
        assert!(!out.should_wake_window);

        // Transitioning to Trusted emits self_dismiss once and deduplicates repeats.
        host.emit(base_snapshot(
            0,
            vec![acceptor_session("s1", PairingSessionState::Trusted)],
        ));
        let out = store.drain_mailbox().unwrap();
        assert_eq!(out.self_dismiss_ids, vec!["s1"]);

        host.emit(base_snapshot(
            0,
            vec![acceptor_session("s1", PairingSessionState::Trusted)],
        ));
        let out = store.drain_mailbox().unwrap();
        assert!(out.self_dismiss_ids.is_empty());

        // Remote show_pairing_code_seq increment wakes window.
        host.emit(base_snapshot(1, Vec::new()));
        let out = store.drain_mailbox().unwrap();
        assert!(out.should_wake_window);

        // Detach cancels subscription and drops buffered updates.
        host.emit(base_snapshot(2, Vec::new()));
        store.detach();
        assert!(host.cancelled.load(Ordering::SeqCst));
        assert!(store.drain_mailbox().is_none());
    }

    #[test]
    fn coalesced_initial_and_pairing_wakeup_snapshots_still_wake_window() {
        let host = FakeDevicesHost::new();
        let wakeups = Arc::new(AtomicUsize::new(0));
        let w = wakeups.clone();

        let mut store = DevicesStore::new();
        store
            .attach(&host, move || {
                w.fetch_add(1, Ordering::SeqCst);
            })
            .unwrap();

        // Both the initial subscription snapshot (seq=0) and a remote `/sync/showPairingCode`
        // update (seq=1) arrive before the GTK main loop runs its first drain.
        host.emit(base_snapshot(0, Vec::new()));
        host.emit(base_snapshot(1, Vec::new()));
        assert_eq!(wakeups.load(Ordering::SeqCst), 1);

        let out = store.drain_mailbox().expect("coalesced snapshot expected");
        assert!(
            out.should_wake_window,
            "coalescing seq 0 -> 1 before first drain must preserve remote pairing wakeup"
        );
    }

    #[test]
    fn non_zero_initial_pairing_seq_without_increment_does_not_spuriously_wake() {
        let host = FakeDevicesHost::new();
        let mut store = DevicesStore::new();
        store.attach(&host, || {}).unwrap();

        host.emit(base_snapshot(5, Vec::new()));
        let out = store.drain_mailbox().expect("initial snapshot expected");
        assert!(
            !out.should_wake_window,
            "initial snapshot alone must establish baseline without waking the window"
        );
    }

    #[test]
    fn qr_code_renderer_produces_crisp_rgba_buffer() {
        let qr =
            render_qr_code_rgba("crosspaste-test-payload-123456", 240, 4).expect("valid QR render");
        assert_eq!(qr.width, 240);
        assert_eq!(qr.height, 240);
        assert_eq!(qr.rgba.len(), 240 * 240 * 4);
        // Top-left quiet zone pixel is white.
        assert_eq!(&qr.rgba[0..4], &[0xFF, 0xFF, 0xFF, 0xFF]);
        // Must contain dark modules.
        assert!(qr.rgba.as_chunks::<4>().0.contains(&[0, 0, 0, 0xFF]));
    }

    #[test]
    fn remote_pairing_code_seq_wakes_on_first_zero_to_one_increment() {
        assert!(!should_wake_on_pairing_code_seq(None, 0));
        assert!(!should_wake_on_pairing_code_seq(None, 2));
        assert!(!should_wake_on_pairing_code_seq(Some(0), 0));
        assert!(should_wake_on_pairing_code_seq(Some(0), 1));
        assert!(!should_wake_on_pairing_code_seq(Some(1), 1));
        assert!(should_wake_on_pairing_code_seq(Some(1), 2));
    }

    #[test]
    fn pairing_code_metrics_and_token_card_logic_match_kotlin() {
        use crosspaste_ui_core::PairingRole;
        assert_eq!(PairingCodeMetrics::qr_display_size(100), 120);
        assert_eq!(PairingCodeMetrics::qr_display_size(408), 265);
        assert_eq!(PairingCodeMetrics::qr_display_size(800), 320);
        assert_eq!(PairingCodeMetrics::qr_seconds_remaining(0, 10_000), 30);
        assert_eq!(PairingCodeMetrics::qr_seconds_remaining(15_100, 10_000), 6);
        assert_eq!(PairingCodeMetrics::qr_seconds_remaining(90_000, 10_000), 30);
        assert_eq!(PairingCodeMetrics::qr_seconds_remaining(9_000, 10_000), 0);

        let make_session =
            |id: &str, role: PairingRole, state: PairingSessionState| PairingSessionViewModel {
                session_id: id.into(),
                role,
                peer_display_name: "Peer".into(),
                peer_app_instance_id: "peer-1".into(),
                peer_key_fingerprint_display: "AA:BB".into(),
                pin: Some("123456".into()),
                pin_expires_at: 30_000,
                token_generation: 1,
                state,
                created_at: 1,
            };
        let sessions = vec![
            make_session(
                "s1",
                PairingRole::Acceptor,
                PairingSessionState::PinAvailable,
            ),
            make_session("s2", PairingRole::Acceptor, PairingSessionState::Trusted),
            make_session("s3", PairingRole::Acceptor, PairingSessionState::Cancelled),
            make_session("s4", PairingRole::Acceptor, PairingSessionState::Rejected),
            make_session("s5", PairingRole::Acceptor, PairingSessionState::Failed),
            make_session(
                "s6",
                PairingRole::Initiator,
                PairingSessionState::PinAvailable,
            ),
        ];

        let visible: Vec<String> = PairingTokenCardLogic::visible_token_card_sessions(&sessions)
            .into_iter()
            .map(|s| s.session_id)
            .collect();
        assert_eq!(visible, vec!["s1", "s5"]);

        let self_dismiss = PairingTokenCardLogic::self_dismissing_session_ids(&sessions);
        assert_eq!(self_dismiss, vec!["s2", "s3"]);

        assert!((PairingTokenCardLogic::pin_progress(15) - 0.5).abs() < 1e-6);
        assert_eq!(PairingTokenCardLogic::pin_progress(45), 1.0);
        assert_eq!(PairingTokenCardLogic::pin_progress(-5), 0.0);
    }

    #[test]
    fn devices_input_validation_matches_kotlin_rules() {
        assert_eq!(
            DevicesInputValidation::format_ip_input("192.168.0.10abc999999"),
            "192.168.0.10999"
        );
        assert_eq!(
            DevicesInputValidation::format_port_input("13a1299"),
            "13129"
        );
        assert_eq!(
            DevicesInputValidation::sanitize_pin_input("12-34 5678"),
            "123456"
        );
        assert!(DevicesInputValidation::is_valid_add_device_input(
            "192.168.1.10",
            "13129"
        ));
        assert!(!DevicesInputValidation::is_valid_add_device_input(
            "999.1.1.1",
            "13129"
        ));
        assert!(!DevicesInputValidation::is_valid_add_device_input(
            "192.168.1.10",
            "0"
        ));
    }
}
