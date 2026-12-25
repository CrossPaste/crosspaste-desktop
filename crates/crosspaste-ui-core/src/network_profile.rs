//! Windows network profile and firewall discovery diagnosis service.
//!
//! 1:1 port of Kotlin `NetworkProfileService.kt`, `DesktopNetworkProfileService.kt`, and
//! `UserAttentionService.kt` (`AttentionSurface.MAIN_WINDOW` + `launchWhileAttentive`).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crosspaste_app::state::StateManager;
pub use crosspaste_platform::network_profile::NetworkProfile;
use crosspaste_platform::network_profile::query_windows_network_snapshot;
use tokio::runtime::Handle;
use tokio::sync::watch;

use crate::i18n::LocalizationService;
use crate::notifications::{
    DEFAULT_NOTIFICATION_DURATION_MS, NotificationMessageType, NotificationService,
};
use crate::subscription::{dispatch_listener_blocking, wait_cancelled};

/// Matches Kotlin `DesktopNetworkProfileService.STARTUP_DELAY`.
const STARTUP_DELAY: Duration = Duration::from_secs(3);
/// Matches Kotlin `DesktopNetworkProfileService.REFRESH_INTERVAL`.
const REFRESH_INTERVAL: Duration = Duration::from_secs(60);
/// Short debounce when re-probing in response to an OS network-change or wake event.
const NETWORK_CHANGE_RECHECK_DEBOUNCE: Duration = Duration::from_millis(500);

/// Matches Kotlin `DesktopNetworkProfileService.OPEN_NETWORK_SETTINGS_COMMAND`.
pub const OPEN_NETWORK_SETTINGS_COMMAND: &str =
    "control.exe /name Microsoft.NetworkAndSharingCenter /page Advanced";

/// Network diagnosis combining Windows network profile category and firewall Network Discovery
/// rule evaluation, matching Kotlin `NetworkDiagnosis`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NetworkDiagnosis {
    pub profile: NetworkProfile,
    /// `None` means firewall rules could not be determined. Only an explicit `Some(false)` is
    /// treated as blocking so accounts that cannot read firewall rules never get false positives.
    pub m_dns_allowed: Option<bool>,
}

impl NetworkDiagnosis {
    pub const NOT_APPLICABLE: Self = Self {
        profile: NetworkProfile::NotApplicable,
        m_dns_allowed: None,
    };

    pub const UNKNOWN: Self = Self {
        profile: NetworkProfile::Unknown,
        m_dns_allowed: None,
    };

    /// Returns `true` when the active network profile is concrete (`PUBLIC`, `PRIVATE`, or
    /// `DOMAIN_AUTHENTICATED`) and firewall rules were enumerated with no allowing rule found.
    #[must_use]
    pub const fn is_likely_blocking(&self) -> bool {
        matches!(
            self.profile,
            NetworkProfile::Public | NetworkProfile::Private | NetworkProfile::DomainAuthenticated
        ) && matches!(self.m_dns_allowed, Some(false))
    }

    /// Returns `true` when both the network profile and firewall discovery state were conclusively
    /// determined. Only conclusive detections may clear a persisted dismissal fingerprint.
    #[must_use]
    pub const fn is_conclusive(&self) -> bool {
        !matches!(
            self.profile,
            NetworkProfile::Unknown | NetworkProfile::NotApplicable
        ) && self.m_dns_allowed.is_some()
    }

    /// Wire-compatible fingerprint matching Kotlin `"${profile.name}|$mDnsAllowed"`.
    #[must_use]
    pub fn fingerprint(&self) -> String {
        let allowed = match self.m_dns_allowed {
            Some(true) => "true",
            Some(false) => "false",
            None => "null",
        };
        format!("{}|{allowed}", self.profile.as_kotlin_name())
    }
}

/// Revisioned presentation snapshot of Windows network/firewall diagnostics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkProfileSnapshot {
    pub revision: u64,
    pub profile: NetworkProfile,
    pub m_dns_allowed: Option<bool>,
    pub is_likely_blocking: bool,
    pub is_warning_dismissed: bool,
    pub is_warning_dialog_visible: bool,
}

impl NetworkProfileSnapshot {
    #[must_use]
    pub fn not_applicable() -> Self {
        Self {
            revision: 0,
            profile: NetworkProfile::NotApplicable,
            m_dns_allowed: None,
            is_likely_blocking: false,
            is_warning_dismissed: false,
            is_warning_dialog_visible: false,
        }
    }
}

/// Callback receiving distinct [`NetworkProfileSnapshot`] updates.
pub trait NetworkProfileListener: Send + Sync + 'static {
    fn on_snapshot(&self, snapshot: NetworkProfileSnapshot);
}

/// Active network-profile subscription. Dropping or calling [`Self::cancel`] stops delivery.
pub struct NetworkProfileSubscriptionHandle {
    cancelled: Arc<AtomicBool>,
    cancel_tx: Option<watch::Sender<bool>>,
}

impl NetworkProfileSubscriptionHandle {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        if let Some(tx) = &self.cancel_tx {
            let _ = tx.send(true);
        }
    }
}

impl Drop for NetworkProfileSubscriptionHandle {
    fn drop(&mut self) {
        self.cancel();
    }
}

type DetectFn = Arc<dyn Fn() -> Result<NetworkDiagnosis, String> + Send + Sync>;
type OpenSettingsFn = Arc<dyn Fn() -> Result<(), String> + Send + Sync>;

struct InnerState {
    revision: u64,
    diagnosis: NetworkDiagnosis,
    is_warning_dismissed: bool,
    is_warning_dialog_visible: bool,
}

impl InnerState {
    fn snapshot(&self) -> NetworkProfileSnapshot {
        let is_likely_blocking = self.diagnosis.is_likely_blocking();
        NetworkProfileSnapshot {
            revision: self.revision,
            profile: self.diagnosis.profile,
            m_dns_allowed: self.diagnosis.m_dns_allowed,
            is_likely_blocking,
            is_warning_dismissed: self.is_warning_dismissed,
            is_warning_dialog_visible: self.is_warning_dialog_visible && is_likely_blocking,
        }
    }
}

/// Manages Windows network profile & firewall discovery diagnosis, persisted dismissal state,
/// attention-gated background polling, and the Control Panel Advanced Sharing Settings launcher.
pub struct NetworkProfileService {
    is_windows: bool,
    state_manager: Arc<StateManager>,
    notifications: Arc<NotificationService>,
    localization: Arc<LocalizationService>,
    runtime: Handle,
    detect: DetectFn,
    open_settings: OpenSettingsFn,
    /// Serializes dismissal persistence against diagnosis fingerprint reconciliation + state
    /// publication without ever holding `state` across state disk I/O (lock order:
    /// `state_write_lock` -> `state`).
    state_write_lock: Arc<Mutex<()>>,
    state: Arc<Mutex<InnerState>>,
    snapshot_tx: watch::Sender<NetworkProfileSnapshot>,
    attention_tx: watch::Sender<bool>,
    nudge_tx: watch::Sender<u64>,
    shutdown_tx: watch::Sender<bool>,
    poller_task: Mutex<Option<tokio::task::AbortHandle>>,
}

impl NetworkProfileService {
    /// Constructs the production service using the real Windows COM probe on Windows and a no-op
    /// `NOT_APPLICABLE` state on macOS/Linux.
    pub fn new(
        state_manager: Arc<StateManager>,
        notifications: Arc<NotificationService>,
        localization: Arc<LocalizationService>,
        runtime: Handle,
    ) -> Arc<Self> {
        let is_windows = cfg!(windows);
        Self::new_with_hooks(
            is_windows,
            state_manager,
            notifications,
            localization,
            runtime,
            Arc::new(default_windows_detect),
            Arc::new(default_open_windows_network_settings),
            STARTUP_DELAY,
            REFRESH_INTERVAL,
            NETWORK_CHANGE_RECHECK_DEBOUNCE,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn new_with_hooks(
        is_windows: bool,
        state_manager: Arc<StateManager>,
        notifications: Arc<NotificationService>,
        localization: Arc<LocalizationService>,
        runtime: Handle,
        detect: DetectFn,
        open_settings: OpenSettingsFn,
        startup_delay: Duration,
        refresh_interval: Duration,
        network_change_debounce: Duration,
    ) -> Arc<Self> {
        let initial_state = InnerState {
            revision: 0,
            diagnosis: NetworkDiagnosis::NOT_APPLICABLE,
            is_warning_dismissed: false,
            is_warning_dialog_visible: false,
        };
        let initial_snapshot = initial_state.snapshot();
        let (snapshot_tx, _) = watch::channel(initial_snapshot);
        let (attention_tx, attention_rx) = watch::channel(false);
        let (nudge_tx, nudge_rx) = watch::channel(0u64);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        let service = Arc::new(Self {
            is_windows,
            state_manager,
            notifications,
            localization,
            runtime: runtime.clone(),
            detect,
            open_settings,
            state_write_lock: Arc::new(Mutex::new(())),
            state: Arc::new(Mutex::new(initial_state)),
            snapshot_tx,
            attention_tx,
            nudge_tx,
            shutdown_tx,
            poller_task: Mutex::new(None),
        });

        if is_windows {
            let weak = Arc::downgrade(&service);
            let handle = runtime
                .spawn(run_attention_poller(
                    weak,
                    attention_rx,
                    nudge_rx,
                    shutdown_rx,
                    startup_delay,
                    refresh_interval,
                    network_change_debounce,
                ))
                .abort_handle();
            *service
                .poller_task
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(handle);
        }

        service
    }

    /// Returns the latest revisioned snapshot.
    #[must_use]
    pub fn current_snapshot(&self) -> NetworkProfileSnapshot {
        self.snapshot_tx.borrow().clone()
    }

    /// Returns the latest diagnosis.
    #[must_use]
    pub fn current_diagnosis(&self) -> NetworkDiagnosis {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .diagnosis
    }

    /// Returns `true` when the latest diagnosis indicates Windows is likely blocking discovery.
    #[must_use]
    pub fn is_likely_blocking(&self) -> bool {
        self.current_diagnosis().is_likely_blocking()
    }

    /// Subscribes `listener` to immediate + distinct subsequent [`NetworkProfileSnapshot`] updates.
    pub fn subscribe(
        &self,
        listener: Arc<dyn NetworkProfileListener>,
    ) -> NetworkProfileSubscriptionHandle {
        let mut rx = self.snapshot_tx.subscribe();
        let (cancel_tx, mut cancel_rx) = watch::channel(false);
        let mut host_cancel_rx = self.shutdown_tx.subscribe();
        let cancelled = Arc::new(AtomicBool::new(*host_cancel_rx.borrow()));
        if cancelled.load(Ordering::SeqCst) {
            return NetworkProfileSubscriptionHandle {
                cancelled,
                cancel_tx: None,
            };
        }
        let cancelled_for_task = cancelled.clone();

        self.runtime.spawn(async move {
            if cancelled_for_task.load(Ordering::SeqCst) || *host_cancel_rx.borrow() {
                return;
            }
            let initial = rx.borrow_and_update().clone();
            if !dispatch_listener_blocking(
                &listener,
                &cancelled_for_task,
                &mut cancel_rx,
                &mut host_cancel_rx,
                move |l| l.on_snapshot(initial),
            )
            .await
            {
                return;
            }

            loop {
                let next = tokio::select! {
                    biased;
                    _ = wait_cancelled(&mut cancel_rx) => break,
                    _ = wait_cancelled(&mut host_cancel_rx) => {
                        cancelled_for_task.store(true, Ordering::SeqCst);
                        break;
                    }
                    changed = rx.changed() => {
                        if changed.is_err() || cancelled_for_task.load(Ordering::SeqCst) {
                            break;
                        }
                        rx.borrow_and_update().clone()
                    }
                };
                if !dispatch_listener_blocking(
                    &listener,
                    &cancelled_for_task,
                    &mut cancel_rx,
                    &mut host_cancel_rx,
                    move |l| l.on_snapshot(next),
                )
                .await
                {
                    break;
                }
            }
        });

        NetworkProfileSubscriptionHandle {
            cancelled,
            cancel_tx: Some(cancel_tx),
        }
    }

    /// Updates Main Window visibility (`AttentionSurface.MAIN_WINDOW`). Background COM polling runs
    /// only while `visible == true`.
    pub fn set_main_window_visible(&self, visible: bool) {
        self.attention_tx.send_if_modified(|current| {
            if *current == visible {
                false
            } else {
                *current = visible;
                true
            }
        });
    }

    /// Nudges the attention-gated poller after an OS network-change or wake event.
    /// Does nothing when the Main Window is hidden or on non-Windows platforms.
    pub fn notify_network_environment_changed(&self) {
        if !self.is_windows || !*self.attention_tx.borrow() {
            return;
        }
        self.nudge_tx.send_modify(|seq| {
            *seq = seq.wrapping_add(1);
        });
    }

    /// Triggers an asynchronous refresh on a blocking worker thread.
    pub fn trigger_refresh(self: &Arc<Self>) {
        if !self.is_windows {
            self.set_not_applicable();
            return;
        }
        let service = Arc::clone(self);
        self.runtime.spawn(async move {
            service.refresh_async().await;
        });
    }

    /// Runs a detection pass asynchronously (off the Tokio executor via `spawn_blocking`),
    /// serializing `appConfig.json` dismissal-fingerprint reconciliation and state publication
    /// against `dismiss_warning()` via `config_write_lock` without holding `self.state` during
    /// probe or disk I/O.
    pub async fn refresh_async(&self) {
        if !self.is_windows {
            self.set_not_applicable();
            return;
        }
        let detect = Arc::clone(&self.detect);
        let state_manager = Arc::clone(&self.state_manager);
        let state_write_lock = Arc::clone(&self.state_write_lock);
        let state = Arc::clone(&self.state);
        let snapshot_tx = self.snapshot_tx.clone();
        match self
            .runtime
            .spawn_blocking(move || {
                let diagnosis = detect()?;
                tracing::info!(?diagnosis, "Network diagnosis");
                let _write_guard = state_write_lock
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let (stored, effective_stored) =
                    reconcile_dismissed_fingerprint(&state_manager, diagnosis);
                apply_detected_state_in(
                    &state,
                    &snapshot_tx,
                    diagnosis,
                    &stored,
                    &effective_stored,
                );
                Ok::<(), String>(())
            })
            .await
        {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                tracing::warn!(error = %err, "Failed to run Windows network diagnosis");
                self.publish_probe_failure();
            }
            Err(join_err) => {
                tracing::warn!(error = %join_err, "Windows network diagnosis task failed");
                self.publish_probe_failure();
            }
        }
    }

    /// Synchronously runs a detection pass (primarily for deterministic unit tests).
    #[cfg(test)]
    pub(crate) fn refresh_sync(&self) {
        if !self.is_windows {
            self.set_not_applicable();
            return;
        }
        match (self.detect)() {
            Ok(diagnosis) => {
                tracing::info!(?diagnosis, "Network diagnosis");
                self.publish_detected(diagnosis);
            }
            Err(err) => {
                tracing::warn!(error = %err, "Failed to run Windows network diagnosis");
                self.publish_probe_failure();
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn set_diagnosis_for_test(&self, diagnosis: NetworkDiagnosis) {
        self.publish_detected(diagnosis);
    }

    /// Opens the warning dialog (invoked when clicking the sidebar `network_warning` item).
    pub fn show_warning(&self) {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !guard.diagnosis.is_likely_blocking() {
            return;
        }
        if !guard.is_warning_dialog_visible {
            guard.is_warning_dialog_visible = true;
            self.commit_snapshot(&mut guard);
        }
    }

    /// Hides the warning dialog and persists the current blocking diagnosis fingerprint so the
    /// same blocking state stays quiet across polls and restarts.
    pub fn dismiss_warning(&self) {
        let _write_guard = self
            .state_write_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let fingerprint_to_persist = {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let was_visible = guard.is_warning_dialog_visible;
            guard.is_warning_dialog_visible = false;
            if was_visible {
                self.commit_snapshot(&mut guard);
            }
            let current = guard.diagnosis;
            if current.is_likely_blocking() {
                Some(current.fingerprint())
            } else {
                None
            }
        };

        let Some(fingerprint) = fingerprint_to_persist else {
            return;
        };

        // Persist outside `self.state` so file I/O never stalls readers, while `state_write_lock`
        // keeps dismissal writes strictly ordered with concurrent diagnosis reconciliation.
        let fp = fingerprint.clone();
        match self
            .state_manager
            .update(|st| st.platform.windows.network_blocking_dismissed_fingerprint = fp)
        {
            Ok(_) => {
                let mut guard = self
                    .state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if guard.diagnosis.fingerprint() == fingerprint && !guard.is_warning_dismissed {
                    guard.is_warning_dismissed = true;
                    self.commit_snapshot(&mut guard);
                }
            }
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    "Failed to persist dismissed network warning fingerprint"
                );
            }
        }
    }

    /// Launches Windows Control Panel -> Network and Sharing Center -> Advanced sharing settings.
    /// Sends a localized error notification with the fallback command on failure.
    pub fn open_network_settings(&self) {
        if !self.is_windows {
            return;
        }
        if let Err(err) = (self.open_settings)() {
            tracing::warn!(error = %err, "Failed to open Windows network settings");
            let title = self.localization.translate("failed_to_open_browser", &[]);
            self.notifications.send(
                title,
                Some(OPEN_NETWORK_SETTINGS_COMMAND.to_owned()),
                NotificationMessageType::Error,
                Some(DEFAULT_NOTIFICATION_DURATION_MS),
            );
        }
    }

    /// Stops background polling. Safe to call more than once.
    pub fn shutdown(&self) {
        let _ = self.shutdown_tx.send_replace(true);
        if let Some(handle) = self
            .poller_task
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            handle.abort();
        }
    }

    fn set_not_applicable(&self) {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let changed = guard.diagnosis != NetworkDiagnosis::NOT_APPLICABLE
            || guard.is_warning_dismissed
            || guard.is_warning_dialog_visible;
        guard.diagnosis = NetworkDiagnosis::NOT_APPLICABLE;
        guard.is_warning_dismissed = false;
        guard.is_warning_dialog_visible = false;
        if changed {
            self.commit_snapshot(&mut guard);
        }
    }

    fn publish_probe_failure(&self) {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // Failed detection must NOT clear the stored dismissal fingerprint.
        let stored = self
            .state_manager
            .current()
            .platform
            .windows
            .network_blocking_dismissed_fingerprint;
        let next = NetworkDiagnosis::UNKNOWN;
        let dismissed = !stored.is_empty() && stored == next.fingerprint();
        let changed = guard.diagnosis != next
            || guard.is_warning_dismissed != dismissed
            || guard.is_warning_dialog_visible;
        guard.diagnosis = next;
        guard.is_warning_dismissed = dismissed;
        guard.is_warning_dialog_visible = false;
        if changed {
            self.commit_snapshot(&mut guard);
        }
    }

    /// Publishes a detection result and reconciles it with the persisted dismissal fingerprint.
    ///
    /// Exact 1:1 port of Kotlin `DesktopNetworkProfileService.publishDetected`:
    /// - Only a conclusive detection may invalidate `networkBlockingDismissedFingerprint`.
    /// - The dialog is auto-surfaced synchronously here when a new blocking state differs from
    ///   the stored dismissal fingerprint.
    #[cfg(test)]
    fn publish_detected(&self, diagnosis: NetworkDiagnosis) {
        let _write_guard = self
            .state_write_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let (stored, effective_stored) =
            reconcile_dismissed_fingerprint(&self.state_manager, diagnosis);
        apply_detected_state_in(
            &self.state,
            &self.snapshot_tx,
            diagnosis,
            &stored,
            &effective_stored,
        );
    }

    /// Increments the revision and publishes the resulting snapshot into `snapshot_tx` while still
    /// holding the state mutex, guaranteeing that revision order and `watch` channel publication
    /// order can never invert across concurrent poll/dismiss callers.
    fn commit_snapshot(&self, guard: &mut InnerState) {
        commit_snapshot_in(&self.snapshot_tx, guard);
    }
}

/// Commits a detection result into in-memory state (never performing config disk I/O under
/// `state`).
fn apply_detected_state_in(
    state: &Mutex<InnerState>,
    snapshot_tx: &watch::Sender<NetworkProfileSnapshot>,
    diagnosis: NetworkDiagnosis,
    stored: &str,
    effective_stored: &str,
) {
    let mut guard = state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    let fingerprint = diagnosis.fingerprint();
    let previous = guard.diagnosis;
    let previous_visible = guard.is_warning_dialog_visible;
    let previous_dismissed = guard.is_warning_dismissed;

    let is_new_state = previous.fingerprint() != fingerprint;
    let mut next_visible = if diagnosis.is_likely_blocking() {
        previous_visible
    } else {
        false
    };
    if diagnosis.is_likely_blocking() && is_new_state && stored != fingerprint {
        next_visible = true;
    }
    let next_dismissed = !effective_stored.is_empty() && effective_stored == fingerprint;

    guard.diagnosis = diagnosis;
    guard.is_warning_dismissed = next_dismissed;
    guard.is_warning_dialog_visible = next_visible;

    if previous != diagnosis
        || previous_visible != next_visible
        || previous_dismissed != next_dismissed
    {
        commit_snapshot_in(snapshot_tx, &mut guard);
    }
}

fn commit_snapshot_in(snapshot_tx: &watch::Sender<NetworkProfileSnapshot>, guard: &mut InnerState) {
    guard.revision = guard.revision.wrapping_add(1);
    let _ = snapshot_tx.send_replace(guard.snapshot());
}

impl Drop for NetworkProfileService {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Reads and, when a conclusive new diagnosis supersedes a previous dismissed blocking state,
/// clears `networkBlockingDismissedFingerprint` outside `NetworkProfileService::state`.
fn reconcile_dismissed_fingerprint(
    state_manager: &StateManager,
    diagnosis: NetworkDiagnosis,
) -> (String, String) {
    let fingerprint = diagnosis.fingerprint();
    let stored = state_manager
        .current()
        .platform
        .windows
        .network_blocking_dismissed_fingerprint;
    let effective_stored =
        if diagnosis.is_conclusive() && !stored.is_empty() && stored != fingerprint {
            match state_manager.update(|st| {
                st.platform
                    .windows
                    .network_blocking_dismissed_fingerprint
                    .clear();
            }) {
                Ok(_) => String::new(),
                Err(err) => {
                    tracing::warn!(
                        error = %err,
                        "Failed to clear dismissed network warning fingerprint"
                    );
                    stored.clone()
                }
            }
        } else {
            stored.clone()
        };
    (stored, effective_stored)
}

async fn run_attention_poller(
    weak: std::sync::Weak<NetworkProfileService>,
    mut attention_rx: watch::Receiver<bool>,
    mut nudge_rx: watch::Receiver<u64>,
    mut shutdown_rx: watch::Receiver<bool>,
    startup_delay: Duration,
    refresh_interval: Duration,
    network_change_debounce: Duration,
) {
    // Preserve Kotlin's 3s startup delay so we don't race the rest of init even if the Main
    // Window comes up immediately.
    tokio::select! {
        _ = shutdown_rx.changed() => return,
        _ = tokio::time::sleep(startup_delay) => {}
    }

    loop {
        if *shutdown_rx.borrow() {
            return;
        }

        // Wait until the Main Window is attentive.
        while !*attention_rx.borrow_and_update() {
            tokio::select! {
                _ = shutdown_rx.changed() => return,
                changed = attention_rx.changed() => {
                    if changed.is_err() {
                        return;
                    }
                }
            }
        }

        // Consume any stale nudge before running the immediate on-resume detection.
        nudge_rx.borrow_and_update();

        let Some(service) = weak.upgrade() else {
            return;
        };
        service.refresh_async().await;
        drop(service);

        let mut debounce_deadline: Option<tokio::time::Instant> = None;
        let mut next_periodic = tokio::time::Instant::now() + refresh_interval;

        // Poll on `refresh_interval` cadence (and debounced network-change nudges) while attentive.
        loop {
            if *shutdown_rx.borrow() {
                return;
            }
            if !*attention_rx.borrow() {
                break;
            }

            tokio::select! {
                _ = shutdown_rx.changed() => return,
                changed = attention_rx.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    if !*attention_rx.borrow_and_update() {
                        break;
                    }
                }
                changed = nudge_rx.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    nudge_rx.borrow_and_update();
                    debounce_deadline = Some(tokio::time::Instant::now() + network_change_debounce);
                }
                _ = async {
                    if let Some(deadline) = debounce_deadline {
                        tokio::time::sleep_until(deadline).await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                } => {
                    debounce_deadline = None;
                    if !*attention_rx.borrow() {
                        break;
                    }
                    let Some(service) = weak.upgrade() else {
                        return;
                    };
                    service.refresh_async().await;
                    drop(service);
                    next_periodic = tokio::time::Instant::now() + refresh_interval;
                }
                _ = tokio::time::sleep_until(next_periodic) => {
                    debounce_deadline = None;
                    if !*attention_rx.borrow() {
                        break;
                    }
                    let Some(service) = weak.upgrade() else {
                        return;
                    };
                    service.refresh_async().await;
                    drop(service);
                    next_periodic = tokio::time::Instant::now() + refresh_interval;
                }
            }
        }
    }
}

fn default_windows_detect() -> Result<NetworkDiagnosis, String> {
    let snapshot = query_windows_network_snapshot();
    Ok(NetworkDiagnosis {
        profile: snapshot.profile,
        m_dns_allowed: snapshot.m_dns_allowed,
    })
}

fn default_open_windows_network_settings() -> Result<(), String> {
    #[cfg(windows)]
    {
        std::process::Command::new("control.exe")
            .args([
                "/name",
                "Microsoft.NetworkAndSharingCenter",
                "/page",
                "Advanced",
            ])
            .spawn()
            .map(|_| ())
            .map_err(|err| err.to_string())
    }
    #[cfg(not(windows))]
    {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crosspaste_app::state::{AppState, JsonStateStore, STATE_FILE_NAME, StateManager};

    use super::*;
    use crate::notifications::{NotificationListener, UiNotification};

    const PUBLIC_BLOCKING: NetworkDiagnosis = NetworkDiagnosis {
        profile: NetworkProfile::Public,
        m_dns_allowed: Some(false),
    };
    const PRIVATE_BLOCKING: NetworkDiagnosis = NetworkDiagnosis {
        profile: NetworkProfile::Private,
        m_dns_allowed: Some(false),
    };
    const PRIVATE_ALLOWED: NetworkDiagnosis = NetworkDiagnosis {
        profile: NetworkProfile::Private,
        m_dns_allowed: Some(true),
    };

    fn new_test_env(
        stored_fingerprint: &str,
    ) -> (
        tempfile::TempDir,
        tokio::runtime::Runtime,
        Arc<StateManager>,
        Arc<NotificationService>,
        Arc<LocalizationService>,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("runtime");
        let store = Arc::new(JsonStateStore::new(dir.path().join(STATE_FILE_NAME)));
        let state_manager = Arc::new(StateManager::new(store, AppState::default()));
        if !stored_fingerprint.is_empty() {
            let fp = stored_fingerprint.to_owned();
            state_manager
                .update(|st| st.platform.windows.network_blocking_dismissed_fingerprint = fp)
                .expect("seed fingerprint");
        }
        let notifications = Arc::new(NotificationService::new(rt.handle().clone()));
        let localization = Arc::new(LocalizationService::new(Some("en"), rt.handle().clone()));
        (dir, rt, state_manager, notifications, localization)
    }

    fn new_service(
        state_manager: Arc<StateManager>,
        notifications: Arc<NotificationService>,
        localization: Arc<LocalizationService>,
        handle: Handle,
        detect: impl Fn() -> Result<NetworkDiagnosis, String> + Send + Sync + 'static,
    ) -> Arc<NetworkProfileService> {
        NetworkProfileService::new_with_hooks(
            true,
            state_manager,
            notifications,
            localization,
            handle,
            Arc::new(detect),
            Arc::new(|| Ok(())),
            Duration::from_secs(3600), // disable background tick for direct refresh tests
            Duration::from_secs(3600),
            Duration::from_millis(20),
        )
    }

    fn stored_fingerprint(state_manager: &StateManager) -> String {
        state_manager
            .current()
            .platform
            .windows
            .network_blocking_dismissed_fingerprint
    }

    #[test]
    fn diagnosis_predicates_and_fingerprints_match_kotlin() {
        assert!(PUBLIC_BLOCKING.is_likely_blocking());
        assert!(PUBLIC_BLOCKING.is_conclusive());
        assert_eq!(PUBLIC_BLOCKING.fingerprint(), "PUBLIC|false");

        assert!(PRIVATE_BLOCKING.is_likely_blocking());
        assert!(PRIVATE_BLOCKING.is_conclusive());
        assert_eq!(PRIVATE_BLOCKING.fingerprint(), "PRIVATE|false");

        let domain_blocking = NetworkDiagnosis {
            profile: NetworkProfile::DomainAuthenticated,
            m_dns_allowed: Some(false),
        };
        assert!(domain_blocking.is_likely_blocking());
        assert!(domain_blocking.is_conclusive());
        assert_eq!(domain_blocking.fingerprint(), "DOMAIN_AUTHENTICATED|false");

        assert!(!PRIVATE_ALLOWED.is_likely_blocking());
        assert!(PRIVATE_ALLOWED.is_conclusive());
        assert_eq!(PRIVATE_ALLOWED.fingerprint(), "PRIVATE|true");

        let inconclusive_public = NetworkDiagnosis {
            profile: NetworkProfile::Public,
            m_dns_allowed: None,
        };
        assert!(!inconclusive_public.is_likely_blocking());
        assert!(!inconclusive_public.is_conclusive());
        assert_eq!(inconclusive_public.fingerprint(), "PUBLIC|null");

        assert!(!NetworkDiagnosis::UNKNOWN.is_likely_blocking());
        assert!(!NetworkDiagnosis::UNKNOWN.is_conclusive());
        assert_eq!(NetworkDiagnosis::UNKNOWN.fingerprint(), "UNKNOWN|null");

        assert!(!NetworkDiagnosis::NOT_APPLICABLE.is_likely_blocking());
        assert!(!NetworkDiagnosis::NOT_APPLICABLE.is_conclusive());
        assert_eq!(
            NetworkDiagnosis::NOT_APPLICABLE.fingerprint(),
            "NOT_APPLICABLE|null"
        );
    }

    // Port of DesktopNetworkProfileServiceDismissalTest.kt (all 6 cases).

    #[test]
    fn same_blocking_state_after_restart_keeps_dismissal_and_stays_quiet() {
        let (_dir, rt, cfg, notif, i18n) = new_test_env(&PUBLIC_BLOCKING.fingerprint());
        let service = new_service(cfg.clone(), notif, i18n, rt.handle().clone(), || {
            Ok(PUBLIC_BLOCKING)
        });

        // Construction alone (NOT_APPLICABLE) must not touch the dismissal.
        assert_eq!(stored_fingerprint(&cfg), PUBLIC_BLOCKING.fingerprint());

        service.refresh_sync();

        let snap = service.current_snapshot();
        assert_eq!(service.current_diagnosis(), PUBLIC_BLOCKING);
        assert_eq!(stored_fingerprint(&cfg), PUBLIC_BLOCKING.fingerprint());
        assert!(snap.is_likely_blocking);
        assert!(snap.is_warning_dismissed);
        assert!(!snap.is_warning_dialog_visible);
        service.shutdown();
    }

    #[test]
    fn different_blocking_state_clears_dismissal_and_surfaces_dialog() {
        let (_dir, rt, cfg, notif, i18n) = new_test_env(&PUBLIC_BLOCKING.fingerprint());
        let service = new_service(cfg.clone(), notif, i18n, rt.handle().clone(), || {
            Ok(PRIVATE_BLOCKING)
        });

        service.refresh_sync();

        let snap = service.current_snapshot();
        assert_eq!(stored_fingerprint(&cfg), "");
        assert!(snap.is_likely_blocking);
        assert!(!snap.is_warning_dismissed);
        assert!(snap.is_warning_dialog_visible);
        service.shutdown();
    }

    #[test]
    fn failed_detection_does_not_clear_dismissal() {
        let (_dir, rt, cfg, notif, i18n) = new_test_env(&PUBLIC_BLOCKING.fingerprint());
        let service = new_service(cfg.clone(), notif, i18n, rt.handle().clone(), || {
            Err("COM enumeration failed".to_owned())
        });

        service.refresh_sync();

        let snap = service.current_snapshot();
        assert_eq!(snap.profile, NetworkProfile::Unknown);
        assert_eq!(snap.m_dns_allowed, None);
        assert_eq!(stored_fingerprint(&cfg), PUBLIC_BLOCKING.fingerprint());
        assert!(!snap.is_warning_dialog_visible);
        service.shutdown();
    }

    #[test]
    fn absorbed_probe_failure_returning_unknown_does_not_clear_dismissal() {
        let (_dir, rt, cfg, notif, i18n) = new_test_env(&PUBLIC_BLOCKING.fingerprint());
        let service = new_service(cfg.clone(), notif, i18n, rt.handle().clone(), || {
            Ok(NetworkDiagnosis::UNKNOWN)
        });

        service.refresh_sync();

        let snap = service.current_snapshot();
        assert_eq!(service.current_diagnosis(), NetworkDiagnosis::UNKNOWN);
        assert_eq!(stored_fingerprint(&cfg), PUBLIC_BLOCKING.fingerprint());
        assert!(!snap.is_warning_dialog_visible);
        service.shutdown();
    }

    #[test]
    fn transient_firewall_read_failure_keeps_dismissal_until_same_state_returns() {
        let (_dir, rt, cfg, notif, i18n) = new_test_env(&PUBLIC_BLOCKING.fingerprint());
        let next = Arc::new(Mutex::new(NetworkDiagnosis {
            profile: NetworkProfile::Public,
            m_dns_allowed: None,
        }));
        let next_for_detect = next.clone();
        let service = new_service(cfg.clone(), notif, i18n, rt.handle().clone(), move || {
            Ok(*next_for_detect.lock().unwrap())
        });

        // Profile resolved but firewall rules could not be enumerated.
        service.refresh_sync();
        assert_eq!(stored_fingerprint(&cfg), PUBLIC_BLOCKING.fingerprint());
        assert!(!service.current_snapshot().is_warning_dialog_visible);

        // Firewall query recovers and reports the state the user already dismissed.
        *next.lock().unwrap() = PUBLIC_BLOCKING;
        service.refresh_sync();
        let snap = service.current_snapshot();
        assert_eq!(stored_fingerprint(&cfg), PUBLIC_BLOCKING.fingerprint());
        assert!(snap.is_warning_dismissed);
        assert!(!snap.is_warning_dialog_visible);
        service.shutdown();
    }

    #[test]
    fn dismissing_persists_fingerprint_and_repeated_detections_stay_quiet() {
        let (_dir, rt, cfg, notif, i18n) = new_test_env("");
        let service = new_service(cfg.clone(), notif, i18n, rt.handle().clone(), || {
            Ok(PUBLIC_BLOCKING)
        });

        service.refresh_sync();
        assert!(service.current_snapshot().is_warning_dialog_visible);

        service.dismiss_warning();
        assert_eq!(stored_fingerprint(&cfg), PUBLIC_BLOCKING.fingerprint());
        assert!(!service.current_snapshot().is_warning_dialog_visible);
        assert!(service.current_snapshot().is_warning_dismissed);

        // Re-detecting the same state must not reopen the dialog.
        service.refresh_sync();
        assert!(!service.current_snapshot().is_warning_dialog_visible);
        assert!(service.current_snapshot().is_warning_dismissed);

        // Explicit user click on sidebar entry reopens the dialog.
        service.show_warning();
        assert!(service.current_snapshot().is_warning_dialog_visible);

        // Fixing the network clears the persisted dismissal and hides the dialog.
        service.publish_detected(PRIVATE_ALLOWED);
        assert_eq!(stored_fingerprint(&cfg), "");
        assert!(!service.current_snapshot().is_likely_blocking);
        assert!(!service.current_snapshot().is_warning_dialog_visible);

        // Returning to PUBLIC|false later surfaces the warning again.
        service.publish_detected(PUBLIC_BLOCKING);
        assert!(service.current_snapshot().is_warning_dialog_visible);
        service.shutdown();
    }

    #[test]
    fn open_network_settings_failure_sends_error_notification() {
        struct CaptureListener {
            items: Arc<Mutex<Vec<UiNotification>>>,
        }
        impl NotificationListener for CaptureListener {
            fn on_notification(&self, notification: UiNotification) {
                self.items.lock().unwrap().push(notification);
            }
        }

        let (_dir, rt, cfg, notif, i18n) = new_test_env("");
        let captured = Arc::new(Mutex::new(Vec::new()));
        let _sub = notif.subscribe(Arc::new(CaptureListener {
            items: captured.clone(),
        }));

        let service = NetworkProfileService::new_with_hooks(
            true,
            cfg,
            notif,
            i18n,
            rt.handle().clone(),
            Arc::new(|| Ok(PUBLIC_BLOCKING)),
            Arc::new(|| Err("spawn failed".to_owned())),
            Duration::from_secs(3600),
            Duration::from_secs(3600),
            Duration::from_millis(20),
        );

        service.open_network_settings();

        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while captured.lock().unwrap().is_empty() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }

        let items = captured.lock().unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].message_type, NotificationMessageType::Error);
        assert_eq!(
            items[0].message.as_deref(),
            Some(OPEN_NETWORK_SETTINGS_COMMAND)
        );
        service.shutdown();
    }

    #[test]
    fn attention_poller_polls_only_while_main_window_is_visible() {
        let (_dir, rt, cfg, notif, i18n) = new_test_env("");
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_for_detect = calls.clone();

        let service = NetworkProfileService::new_with_hooks(
            true,
            cfg,
            notif,
            i18n,
            rt.handle().clone(),
            Arc::new(move || {
                calls_for_detect.fetch_add(1, Ordering::SeqCst);
                Ok(PUBLIC_BLOCKING)
            }),
            Arc::new(|| Ok(())),
            Duration::from_millis(20),
            Duration::from_secs(60),
            Duration::from_millis(20),
        );

        // Hidden window: must never run COM detection even after startup delay.
        std::thread::sleep(Duration::from_millis(80));
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        // Showing Main Window triggers an immediate detection.
        service.set_main_window_visible(true);
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while calls.load(Ordering::SeqCst) < 1 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // OS network change while visible triggers a debounced re-check.
        service.notify_network_environment_changed();
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while calls.load(Ordering::SeqCst) < 2 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        // Hiding Main Window suppresses network-change nudges.
        service.set_main_window_visible(false);
        std::thread::sleep(Duration::from_millis(30));
        service.notify_network_environment_changed();
        std::thread::sleep(Duration::from_millis(60));
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        service.shutdown();
    }

    #[test]
    fn concurrent_detection_and_dismiss_never_publish_stale_revision() {
        let (_dir, rt, cfg, notif, i18n) = new_test_env("");
        let service = new_service(cfg, notif, i18n, rt.handle().clone(), || {
            Ok(PUBLIC_BLOCKING)
        });

        for _ in 0..50 {
            service.publish_detected(PRIVATE_ALLOWED);
            let s1 = service.clone();
            let s2 = service.clone();
            let t1 = std::thread::spawn(move || s1.publish_detected(PUBLIC_BLOCKING));
            let t2 = std::thread::spawn(move || s2.dismiss_warning());
            t1.join().unwrap();
            t2.join().unwrap();

            // Final `current_snapshot()` must always match the mutex-protected inner state.
            let snap = service.current_snapshot();
            let inner = service.state.lock().unwrap();
            assert_eq!(snap, inner.snapshot());
            assert_eq!(snap.revision, inner.revision);
        }

        service.shutdown();
    }

    #[test]
    fn slow_dismiss_warning_write_cannot_clobber_concurrent_network_recovery() {
        use crosspaste_app::state::StateStore;
        use std::sync::Condvar;

        struct PausableStateStore {
            inner: JsonStateStore,
            pause_value: String,
            gate: Arc<(Mutex<(bool, bool)>, Condvar)>, // (entered, released)
        }

        impl StateStore for PausableStateStore {
            fn load(&self) -> std::io::Result<AppState> {
                self.inner.load()
            }

            fn update(
                &self,
                mutator: &mut (dyn FnMut(&mut AppState) -> std::io::Result<()> + Send),
            ) -> std::io::Result<AppState> {
                let mut probe = self.inner.load()?;
                mutator(&mut probe)?;
                let should_pause = probe
                    .platform
                    .windows
                    .network_blocking_dismissed_fingerprint
                    == self.pause_value;
                if should_pause {
                    let (lock, cv) = &*self.gate;
                    let mut state = lock.lock().unwrap();
                    state.0 = true;
                    cv.notify_all();
                    while !state.1 {
                        state = cv.wait(state).unwrap();
                    }
                }
                let next_fp = probe
                    .platform
                    .windows
                    .network_blocking_dismissed_fingerprint;
                self.inner.update(&mut |st| {
                    st.platform.windows.network_blocking_dismissed_fingerprint = next_fp.clone();
                    Ok(())
                })
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let gate = Arc::new((Mutex::new((false, false)), Condvar::new()));
        let store = Arc::new(PausableStateStore {
            inner: JsonStateStore::new(dir.path().join(STATE_FILE_NAME)),
            pause_value: PUBLIC_BLOCKING.fingerprint(),
            gate: gate.clone(),
        });
        let cfg = Arc::new(StateManager::new(store, AppState::default()));
        let notif = Arc::new(NotificationService::new(rt.handle().clone()));
        let i18n = Arc::new(LocalizationService::new(Some("en"), rt.handle().clone()));
        let next_diagnosis = Arc::new(Mutex::new(PUBLIC_BLOCKING));
        let detect_state = next_diagnosis.clone();
        let service = new_service(cfg.clone(), notif, i18n, rt.handle().clone(), move || {
            Ok(*detect_state.lock().unwrap())
        });

        // 1. Detect PUBLIC_BLOCKING so warning dialog is visible.
        service.refresh_sync();
        assert!(service.current_snapshot().is_warning_dialog_visible);

        // 2. Start dismiss_warning on a background thread and pause it mid-disk-write.
        let dismiss_service = service.clone();
        let dismiss_thread = std::thread::spawn(move || dismiss_service.dismiss_warning());
        {
            let (lock, cv) = &*gate;
            let mut state = lock.lock().unwrap();
            while !state.0 {
                state = cv.wait(state).unwrap();
            }
        }

        // Snapshot readers must remain non-blocking while disk I/O is paused.
        assert!(!service.current_snapshot().is_warning_dialog_visible);
        assert_eq!(service.current_diagnosis(), PUBLIC_BLOCKING);

        // 3. Concurrently detect network recovery (PRIVATE_ALLOWED) via refresh_async.
        *next_diagnosis.lock().unwrap() = PRIVATE_ALLOWED;
        let recovery_service = service.clone();
        let recovery_handle = rt.spawn(async move {
            recovery_service.refresh_async().await;
        });

        // Give the recovery task a moment to complete `detect()` and block on `config_write_lock`.
        std::thread::sleep(Duration::from_millis(40));

        // 4. Release the paused dismiss write and wait for both operations to finish.
        {
            let (lock, cv) = &*gate;
            let mut state = lock.lock().unwrap();
            state.1 = true;
            cv.notify_all();
        }
        dismiss_thread.join().unwrap();
        rt.block_on(recovery_handle).unwrap();

        // Recovery must win after serialized dismiss, leaving persisted fingerprint cleared.
        assert_eq!(stored_fingerprint(&cfg), "");
        assert_eq!(service.current_diagnosis(), PRIVATE_ALLOWED);
        assert!(!service.current_snapshot().is_warning_dismissed);

        // 5. Returning to PUBLIC_BLOCKING later must resurface the warning dialog.
        *next_diagnosis.lock().unwrap() = PUBLIC_BLOCKING;
        rt.block_on(service.refresh_async());
        let snap = service.current_snapshot();
        assert!(!snap.is_warning_dismissed);
        assert!(snap.is_warning_dialog_visible);
        service.shutdown();
    }
}
