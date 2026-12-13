//! GTK-free devices & Pairing v3 store backed by [`LatestValueMailbox`].
//!
//! Canonical L2 store matching macOS `DevicesStore.swift` and Windows `DevicesStore.cs`.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use crosspaste_ui_core::{
    AppHost, DevicesListener, DevicesSnapshot, NearbyDeviceViewModel, PairedDeviceViewModel,
    UiError,
};

use crate::mailbox::LatestValueMailbox;
use crate::main_window_model::{PairingTokenCardLogic, should_wake_on_pairing_code_seq};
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
    subscription: Option<Box<dyn CancelableSubscription>>,
    mailbox: Option<Arc<LatestValueMailbox<DevicesSnapshot>>>,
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
            subscription: None,
            mailbox: None,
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
        let sub = host.subscribe_devices(listener)?;
        self.mailbox = Some(mailbox);
        self.first_delivered_seq = Some(first_delivered_seq);
        self.subscription = Some(sub);
        Ok(())
    }

    pub fn detach(&mut self) {
        if let Some(mailbox) = self.mailbox.take() {
            mailbox.close();
        }
        self.first_delivered_seq = None;
        if let Some(sub) = self.subscription.take() {
            sub.cancel();
        }
    }

    /// Drains the latest coalesced [`DevicesSnapshot`] from the mailbox and computes wake/dismiss
    /// actions for the UI shell.
    pub fn drain_mailbox(&mut self) -> Option<DevicesDrainOutcome> {
        let snapshot = self.mailbox.as_ref()?.take_latest()?;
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

    pub fn paired_device(&self, app_instance_id: &str) -> Option<PairedDeviceViewModel> {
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
}
