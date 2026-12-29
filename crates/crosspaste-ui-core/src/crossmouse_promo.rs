//! Non-intrusive CrossMouse discovery and owned-install utility prompt evaluation & service.
//!
//! Implements the AGPL-3.0 host-side UX contract:
//! - Contextual, dismissible discovery modal only when CrossMouse (`com.crosspaste.mouse`) is not
//!   installed, at least 2 paired desktop devices (`macos`/`windows`/`linux`) are concurrently
//!   online, install age is at least 24 hours, the user has not chosen "Don't show again", and the
//!   modal has not yet been shown for the current major CrossPaste Desktop release.
//! - Entitlement-aware messaging: signed-in accounts carrying a CrossMouse entitlement
//!   (`com.crosspaste.mouse.v1`) never see trial/purchase promotions; instead they receive a
//!   lightweight "You already own CrossMouse — Install now" utility prompt in the Devices and
//!   Plugins screens immediately (including on brand-new machines).
//! - Strictly contains zero trial countdowns, zero Ed25519 signature verification, zero checkout,
//!   and zero license gating.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, UNIX_EPOCH};

use crosspaste_app::account::{CloudSession, CloudSessionSnapshot, CloudSessionState};
use crosspaste_app::state::{AppState, StateManager};
use crosspaste_core::time::now_epoch_millis;
use tokio::runtime::Handle;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::devices::{DeviceConnectState, DevicePlatformKind, DevicesService, DevicesSnapshot};
use crate::error::UiError;
use crate::i18n::{DEFAULT_LOCALE, LocalizationService};
use crate::layout_metrics::crosspaste_web_url;
use crate::plugins::{PluginListSnapshot, PluginsService};
use crate::subscription::{dispatch_listener_blocking, wait_cancelled};

/// Official CrossMouse plugin identifier declared in its `plugin.json`.
pub const CROSSMOUSE_PLUGIN_ID: &str = "com.crosspaste.mouse";
/// CrossMouse v1 entitlement identifier returned by `GET /v1/account`.
pub const CROSSMOUSE_ENTITLEMENT_V1: &str = "com.crosspaste.mouse.v1";
const CROSSMOUSE_ENTITLEMENT_VERSION_PREFIX: &str = "com.crosspaste.mouse.v";
/// Minimum installation age before showing non-buyer CrossMouse discovery prompts (24 hours).
pub const CROSSMOUSE_PROMO_MIN_INSTALL_AGE_MS: i64 = 24 * 60 * 60 * 1_000;
/// Minimum concurrently online paired desktop devices (local desktop + connected paired desktops).
pub const CROSSMOUSE_PROMO_MIN_ONLINE_DESKTOPS: u32 = 2;

const METADATA_FILE_NAME: &str = ".metadata";

/// Variant of CrossMouse entry/banner to render in Devices or Plugins screens.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum CrossMousePromoKind {
    #[default]
    None,
    /// Lightweight utility prompt for users whose signed-in account already owns CrossMouse.
    OwnedInstall,
    /// Non-intrusive discovery entry for users without a CrossMouse entitlement.
    TrialDiscovery,
}

/// Pure inputs for [`evaluate_crossmouse_promo`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrossMousePromoInput {
    pub crossmouse_installed: bool,
    /// True when `com.crosspaste.mouse` is discovered from the read-only app-bundled directory,
    /// compatible (`toggleable`), and still disabled — eligible for zero-download activation prompts.
    pub crossmouse_bundled_disabled: bool,
    /// True in Microsoft Store (MSIX) builds where remote executable downloads are disabled.
    pub store_managed: bool,
    pub has_crossmouse_entitlement: bool,
    /// True when entitlements are confirmed (always true when signed out; when signed in, true
    /// once `GET /v1/account` has hydrated or a non-empty entitlement list was loaded from disk).
    /// While false, trial/purchase promotions are suppressed so buyers never see trial prompts.
    pub entitlements_known: bool,
    pub online_desktop_count: u32,
    pub first_seen_at_ms: Option<i64>,
    pub now_ms: i64,
    pub current_major_version: u64,
    pub permanently_dismissed: bool,
    pub last_shown_major_version: u64,
    /// True while the currently visible modal was already recorded shown in this session, keeping
    /// it mounted until dismissed or another eligibility condition stops holding.
    pub modal_actively_showing: bool,
    pub owned_prompt_dismissed: bool,
}

/// Pure evaluation output returned by [`evaluate_crossmouse_promo`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CrossMousePromoDecision {
    pub show_contextual_modal: bool,
    pub devices_banner_kind: CrossMousePromoKind,
    pub plugins_card_kind: CrossMousePromoKind,
}

/// Revisioned, watch-coalesced CrossMouse prompt snapshot consumed by desktop shells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrossMousePromoSnapshot {
    pub revision: u64,
    pub crossmouse_installed: bool,
    /// True when CrossMouse is already bundled in the app installation, compatible, and not yet
    /// enabled — prompts should display zero-download activation CTAs instead of download CTAs.
    pub crossmouse_bundled: bool,
    pub has_crossmouse_entitlement: bool,
    pub online_desktop_count: u32,
    pub show_contextual_modal: bool,
    pub devices_banner_kind: CrossMousePromoKind,
    pub plugins_card_kind: CrossMousePromoKind,
    pub install_url: String,
}

impl Default for CrossMousePromoSnapshot {
    fn default() -> Self {
        Self {
            revision: 0,
            crossmouse_installed: false,
            crossmouse_bundled: false,
            has_crossmouse_entitlement: false,
            online_desktop_count: 1,
            show_contextual_modal: false,
            devices_banner_kind: CrossMousePromoKind::None,
            plugins_card_kind: CrossMousePromoKind::None,
            install_url: crosspaste_crossmouse_url(DEFAULT_LOCALE),
        }
    }
}

/// Consumer callback notified whenever [`CrossMousePromoSnapshot`] changes.
pub trait CrossMousePromoListener: Send + Sync + 'static {
    fn on_crossmouse_promo_changed(&self, snapshot: CrossMousePromoSnapshot);
}

/// Active subscription handle returned by [`CrossMousePromoService::subscribe`].
pub struct CrossMousePromoSubscriptionHandle {
    cancelled: Arc<AtomicBool>,
    cancel_tx: Option<watch::Sender<bool>>,
    task: Mutex<Option<JoinHandle<()>>>,
}

impl CrossMousePromoSubscriptionHandle {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        if let Some(tx) = &self.cancel_tx {
            let _ = tx.send_replace(true);
        }
        if let Some(task) = self
            .task
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            task.abort();
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

impl Drop for CrossMousePromoSubscriptionHandle {
    fn drop(&mut self) {
        self.cancel();
    }
}

// MARK: - Pure Presentation Logic (L1)

/// Returns the locale-aware CrossMouse landing/download URL (`https://crosspaste.com[/<locale>]/crossmouse`).
pub fn crosspaste_crossmouse_url(locale_code: &str) -> String {
    crosspaste_web_url(locale_code, "crossmouse")
}

/// Extracts the leading major version integer from a semver-like string (e.g. `"3.1.0-beta.1"` -> `3`).
/// Returns `0` when no positive major version can be parsed.
pub fn parse_app_major_version(version: &str) -> u64 {
    let trimmed = version.trim().trim_start_matches(['v', 'V']);
    let digits: String = trimmed.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse::<u64>().unwrap_or(0)
}

/// Returns true when `entitlements` grants a CrossMouse entitlement (e.g. `"com.crosspaste.mouse.v1"`).
pub fn has_crossmouse_entitlement(entitlements: &[String]) -> bool {
    entitlements.iter().any(|raw| {
        let trimmed = raw.trim();
        if trimmed == CROSSMOUSE_PLUGIN_ID {
            return true;
        }
        trimmed
            .strip_prefix(CROSSMOUSE_ENTITLEMENT_VERSION_PREFIX)
            .is_some_and(|suffix| !suffix.is_empty() && suffix.chars().all(|c| c.is_ascii_digit()))
    })
}

/// Returns true for desktop platforms supported by CrossMouse (`macOS`, `Windows`, `Linux`).
pub fn is_desktop_platform_kind(kind: DevicePlatformKind) -> bool {
    matches!(
        kind,
        DevicePlatformKind::Macos | DevicePlatformKind::Windows | DevicePlatformKind::Linux
    )
}

/// Counts concurrently online desktop devices: local desktop (1 if desktop) plus every connected
/// paired desktop peer across both sticky device groups.
pub fn online_desktop_device_count(devices: &DevicesSnapshot) -> u32 {
    let local = u32::from(is_desktop_platform_kind(devices.local_device.platform_kind));
    let connected_peers = devices
        .online_devices
        .iter()
        .chain(devices.offline_devices.iter())
        .filter(|device| {
            device.connect_state == DeviceConnectState::Connected
                && is_desktop_platform_kind(device.platform_kind)
        })
        .count();
    local.saturating_add(u32::try_from(connected_peers).unwrap_or(u32::MAX))
}

/// Returns true when the CrossMouse plugin (`com.crosspaste.mouse`) is present in the scanned
/// plugins list (regardless of whether it is currently enabled or disabled).
pub fn is_crossmouse_installed(plugins: &PluginListSnapshot) -> bool {
    plugins
        .plugins
        .iter()
        .any(|plugin| plugin.id.as_deref() == Some(CROSSMOUSE_PLUGIN_ID))
}

/// Returns true when `com.crosspaste.mouse` is bundled inside the read-only app installation,
/// compatible (`toggleable`), and still disabled — ready for zero-download one-click activation.
pub fn is_crossmouse_bundled_disabled(plugins: &PluginListSnapshot) -> bool {
    plugins.plugins.iter().any(|plugin| {
        plugin.id.as_deref() == Some(CROSSMOUSE_PLUGIN_ID)
            && plugin.is_app_bundled
            && !plugin.enabled
            && plugin.toggleable
    })
}

/// Evaluates whether CrossMouse discovery or owned-install utility surfaces should be shown.
pub fn evaluate_crossmouse_promo(input: &CrossMousePromoInput) -> CrossMousePromoDecision {
    if input.crossmouse_installed && !input.crossmouse_bundled_disabled {
        return CrossMousePromoDecision {
            show_contextual_modal: false,
            devices_banner_kind: CrossMousePromoKind::None,
            plugins_card_kind: CrossMousePromoKind::None,
        };
    }

    // Store-managed builds forbid remote executable downloads; suppress install prompts unless
    // CrossMouse is locally bundled and ready for zero-download activation.
    if input.store_managed && !input.crossmouse_bundled_disabled {
        return CrossMousePromoDecision {
            show_contextual_modal: false,
            devices_banner_kind: CrossMousePromoKind::None,
            plugins_card_kind: CrossMousePromoKind::None,
        };
    }

    if input.has_crossmouse_entitlement {
        return CrossMousePromoDecision {
            show_contextual_modal: false,
            devices_banner_kind: if input.owned_prompt_dismissed {
                CrossMousePromoKind::None
            } else {
                CrossMousePromoKind::OwnedInstall
            },
            plugins_card_kind: CrossMousePromoKind::OwnedInstall,
        };
    }

    if !input.entitlements_known {
        return CrossMousePromoDecision {
            show_contextual_modal: false,
            devices_banner_kind: CrossMousePromoKind::None,
            plugins_card_kind: CrossMousePromoKind::None,
        };
    }

    let install_age_satisfied = input.first_seen_at_ms.is_some_and(|first_seen| {
        first_seen > 0
            && input.now_ms >= first_seen
            && input.now_ms.saturating_sub(first_seen) >= CROSSMOUSE_PROMO_MIN_INSTALL_AGE_MS
    });
    let multi_desktop_online = input.online_desktop_count >= CROSSMOUSE_PROMO_MIN_ONLINE_DESKTOPS;
    let major_release_eligible = input.current_major_version > 0
        && (input.last_shown_major_version < input.current_major_version
            || input.modal_actively_showing);

    let show_contextual_modal = multi_desktop_online
        && install_age_satisfied
        && !input.permanently_dismissed
        && major_release_eligible;

    let devices_banner_kind =
        if multi_desktop_online && install_age_satisfied && !input.permanently_dismissed {
            CrossMousePromoKind::TrialDiscovery
        } else {
            CrossMousePromoKind::None
        };

    CrossMousePromoDecision {
        show_contextual_modal,
        devices_banner_kind,
        plugins_card_kind: CrossMousePromoKind::TrialDiscovery,
    }
}

fn remaining_install_age_delay(first_seen_at_ms: Option<i64>, now_ms: i64) -> Option<Duration> {
    let first_seen = first_seen_at_ms.filter(|&ts| ts > 0)?;
    if now_ms < first_seen {
        // Clock rolled backwards: re-check after a bounded interval instead of sleeping for years.
        return Some(Duration::from_millis(
            CROSSMOUSE_PROMO_MIN_INSTALL_AGE_MS as u64,
        ));
    }
    let elapsed = now_ms.saturating_sub(first_seen);
    if elapsed >= CROSSMOUSE_PROMO_MIN_INSTALL_AGE_MS {
        return None;
    }
    let remaining_ms = (CROSSMOUSE_PROMO_MIN_INSTALL_AGE_MS - elapsed).max(1) as u64;
    Some(Duration::from_millis(remaining_ms))
}

fn probe_existing_install_timestamp_ms(user_dir: &Path, now_ms: i64) -> i64 {
    let metadata_path = user_dir.join(METADATA_FILE_NAME);
    let Ok(meta) = std::fs::metadata(&metadata_path) else {
        return now_ms;
    };
    let candidates = [meta.created().ok(), meta.modified().ok()];
    candidates
        .into_iter()
        .flatten()
        .filter_map(|t| t.duration_since(UNIX_EPOCH).ok())
        .filter_map(|d| i64::try_from(d.as_millis()).ok())
        .filter(|&ts| ts > 0 && ts <= now_ms)
        .min()
        .unwrap_or(now_ms)
}

fn ensure_first_seen_at_ms(
    state_manager: &StateManager,
    user_dir: &Path,
    first_launch: bool,
    now_ms: i64,
) -> i64 {
    if let Some(existing) = state_manager
        .current()
        .first_seen_at_ms
        .filter(|&ts| ts > 0)
    {
        return existing;
    }
    let seeded = if first_launch {
        now_ms
    } else {
        probe_existing_install_timestamp_ms(user_dir, now_ms)
    };
    if let Ok(updated) = state_manager.update(|state| {
        if state.first_seen_at_ms.is_none_or(|ts| ts <= 0) {
            state.first_seen_at_ms = Some(seeded);
        }
    }) {
        return updated.first_seen_at_ms.unwrap_or(seeded);
    }
    seeded
}

// MARK: - Reactive CrossMousePromoService

#[derive(Default, Clone, Copy)]
struct PromoRuntimeState {
    dismissed_major_version: u64,
    permanently_dismissed: bool,
    owned_prompt_dismissed: bool,
    shown_major_version: u64,
    modal_actively_showing: bool,
}

/// Presentation coordinator aggregating devices, plugins, cloud account entitlements, runtime
/// state, locale, and install-age readiness into [`CrossMousePromoSnapshot`].
pub struct CrossMousePromoService {
    devices: Arc<DevicesService>,
    plugins: Arc<PluginsService>,
    cloud_session: Arc<CloudSession>,
    state_manager: Arc<StateManager>,
    localization: Arc<LocalizationService>,
    store_managed: bool,
    app_major_version: u64,
    fallback_first_seen_at_ms: i64,
    runtime: Handle,
    revision: AtomicU64,
    runtime_state: Mutex<PromoRuntimeState>,
    snapshot_tx: watch::Sender<CrossMousePromoSnapshot>,
    host_cancel_tx: watch::Sender<bool>,
    lifecycle_gate: RwLock<bool>,
    watcher_task: Mutex<Option<JoinHandle<()>>>,
}

impl CrossMousePromoService {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        user_dir: &Path,
        first_launch: bool,
        app_version: &str,
        store_managed: bool,
        devices: Arc<DevicesService>,
        plugins: Arc<PluginsService>,
        cloud_session: Arc<CloudSession>,
        state_manager: Arc<StateManager>,
        localization: Arc<LocalizationService>,
        runtime: Handle,
    ) -> Arc<Self> {
        let now_ms = now_epoch_millis();
        let fallback_first_seen_at_ms =
            ensure_first_seen_at_ms(&state_manager, user_dir, first_launch, now_ms);
        let app_major_version = parse_app_major_version(app_version);

        let initial_devices = devices.current_snapshot();
        let initial_plugins = plugins.current_snapshot();
        let initial_session = cloud_session.current_snapshot();
        let initial_state = state_manager.current();
        let initial_locale = localization.current_locale().locale;
        let initial_snapshot = build_snapshot(
            1,
            &initial_devices,
            &initial_plugins,
            &initial_session,
            &initial_state,
            PromoRuntimeState::default(),
            fallback_first_seen_at_ms,
            app_major_version,
            store_managed,
            &initial_locale,
            now_ms,
        );

        let (snapshot_tx, _) = watch::channel(initial_snapshot);
        let (host_cancel_tx, _) = watch::channel(false);

        let service = Arc::new(Self {
            devices,
            plugins,
            cloud_session,
            state_manager,
            localization,
            store_managed,
            app_major_version,
            fallback_first_seen_at_ms,
            runtime: runtime.clone(),
            revision: AtomicU64::new(1),
            runtime_state: Mutex::new(PromoRuntimeState::default()),
            snapshot_tx,
            host_cancel_tx,
            lifecycle_gate: RwLock::new(true),
            watcher_task: Mutex::new(None),
        });

        service.start_watcher();
        service
    }

    fn start_watcher(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        let mut devices_rx = self.devices.subscribe_watch();
        let mut plugins_rx = self.plugins.subscribe_watch();
        let mut session_rx = self.cloud_session.subscribe();
        let mut state_rx = self.state_manager.subscribe();
        let mut locale_rx = self.localization.subscribe_watch();
        let mut cancel_rx = self.host_cancel_tx.subscribe();

        let task = self.runtime.spawn(async move {
            loop {
                let sleep_delay = weak
                    .upgrade()
                    .and_then(|svc| svc.next_install_age_delay(now_epoch_millis()));

                let age_sleep = async {
                    match sleep_delay {
                        Some(delay) => tokio::time::sleep(delay).await,
                        None => std::future::pending::<()>().await,
                    }
                };

                tokio::select! {
                    biased;
                    _ = wait_cancelled(&mut cancel_rx) => break,
                    res = devices_rx.changed() => {
                        if res.is_err() {
                            break;
                        }
                        let _ = devices_rx.borrow_and_update();
                    }
                    res = plugins_rx.changed() => {
                        if res.is_err() {
                            break;
                        }
                        let _ = plugins_rx.borrow_and_update();
                    }
                    res = session_rx.changed() => {
                        if res.is_err() {
                            break;
                        }
                        let _ = session_rx.borrow_and_update();
                    }
                    res = state_rx.changed() => {
                        if res.is_err() {
                            break;
                        }
                        let _ = state_rx.borrow_and_update();
                    }
                    res = locale_rx.changed() => {
                        if res.is_err() {
                            break;
                        }
                        let _ = locale_rx.borrow_and_update();
                    }
                    () = age_sleep => {}
                }

                let Some(svc) = weak.upgrade() else {
                    break;
                };
                svc.recompute_and_publish(now_epoch_millis());
            }
        });

        *self
            .watcher_task
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(task);
    }

    pub fn shutdown(&self) {
        let _ = self.host_cancel_tx.send_replace(true);
        if let Some(task) = self
            .watcher_task
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            task.abort();
        }
        let mut active = self
            .lifecycle_gate
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *active = false;
    }

    pub fn current_snapshot(&self) -> CrossMousePromoSnapshot {
        self.snapshot_tx.borrow().clone()
    }

    pub(crate) fn subscribe_watch(&self) -> watch::Receiver<CrossMousePromoSnapshot> {
        self.snapshot_tx.subscribe()
    }

    pub fn subscribe(
        &self,
        listener: Arc<dyn CrossMousePromoListener>,
    ) -> CrossMousePromoSubscriptionHandle {
        let mut rx = self.snapshot_tx.subscribe();
        let (cancel_tx, mut cancel_rx) = watch::channel(false);
        let mut host_cancel_rx = self.host_cancel_tx.subscribe();
        let cancelled = Arc::new(AtomicBool::new(*host_cancel_rx.borrow()));
        if cancelled.load(Ordering::SeqCst) {
            return CrossMousePromoSubscriptionHandle {
                cancelled,
                cancel_tx: None,
                task: Mutex::new(None),
            };
        }
        let cancelled_for_task = Arc::clone(&cancelled);
        let task = self.runtime.spawn(async move {
            let initial = rx.borrow_and_update().clone();
            if !dispatch_listener_blocking(
                &listener,
                &cancelled_for_task,
                &mut cancel_rx,
                &mut host_cancel_rx,
                move |l| l.on_crossmouse_promo_changed(initial),
            )
            .await
            {
                return;
            }
            loop {
                let snapshot = tokio::select! {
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
                    move |l| l.on_crossmouse_promo_changed(snapshot),
                )
                .await
                {
                    break;
                }
            }
        });
        CrossMousePromoSubscriptionHandle {
            cancelled,
            cancel_tx: Some(cancel_tx),
            task: Mutex::new(Some(task)),
        }
    }

    /// Records that the contextual CrossMouse discovery modal actually became visible on screen
    /// (with no higher-priority modal obscuring it) for the current major release.
    ///
    /// Persists `lastShownMajorVersion` immediately so quitting/restarting or transient peer
    /// disconnects cannot re-show the modal in the same major release, while keeping the currently
    /// open modal mounted until dismissed or another eligibility criterion stops holding.
    pub fn mark_promo_shown(&self) -> Result<CrossMousePromoSnapshot, UiError> {
        let active = self
            .lifecycle_gate
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !*active {
            return Err(UiError::HostStopped);
        }
        let major = self.app_major_version;
        if major == 0 || !self.snapshot_tx.borrow().show_contextual_modal {
            return Ok(self.current_snapshot());
        }
        let should_persist = {
            let mut rt = self
                .runtime_state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if rt.dismissed_major_version >= major || rt.permanently_dismissed {
                return Ok(self.current_snapshot());
            }
            if rt.modal_actively_showing && rt.shown_major_version >= major {
                false
            } else {
                rt.shown_major_version = rt.shown_major_version.max(major);
                rt.modal_actively_showing = true;
                true
            }
        };
        if !should_persist {
            return Ok(self.current_snapshot());
        }
        if let Err(err) = self.state_manager.update(|state| {
            let promo = state.crossmouse_promo.get_or_insert_with(Default::default);
            if major > promo.last_shown_major_version {
                promo.last_shown_major_version = major;
            }
        }) {
            tracing::warn!(
                %err,
                "Failed to persist CrossMouse promo shown version; enforcing cap in memory for this session"
            );
        }
        Ok(self.recompute_and_publish(now_epoch_millis()))
    }

    /// Dismisses the contextual CrossMouse discovery modal for the current major release (and
    /// permanently across future releases + Devices banner when `dont_show_again` is true).
    ///
    /// Always applies the dismissal in memory first so storage write failures can never trap the
    /// modal open over the Main Window, then persists to `state.json` on a best-effort basis.
    pub fn dismiss_promo(&self, dont_show_again: bool) -> Result<CrossMousePromoSnapshot, UiError> {
        let active = self
            .lifecycle_gate
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !*active {
            return Err(UiError::HostStopped);
        }
        let major = self.app_major_version;
        {
            let mut rt = self
                .runtime_state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            rt.modal_actively_showing = false;
            rt.dismissed_major_version = rt.dismissed_major_version.max(major);
            rt.shown_major_version = rt.shown_major_version.max(major);
            if dont_show_again {
                rt.permanently_dismissed = true;
            }
        }
        if let Err(err) = self.state_manager.update(|state| {
            let promo = state.crossmouse_promo.get_or_insert_with(Default::default);
            if major > promo.last_shown_major_version {
                promo.last_shown_major_version = major;
            }
            if dont_show_again {
                promo.permanently_dismissed = true;
            }
        }) {
            tracing::warn!(
                %err,
                "Failed to persist CrossMouse promo dismissal; suppressing in memory for this session"
            );
        }
        Ok(self.recompute_and_publish(now_epoch_millis()))
    }

    /// Dismisses the lightweight "You already own CrossMouse" utility banner in the Devices view
    /// while preserving the Official Plugins entry in the Plugins view.
    ///
    /// Always applies the dismissal in memory first so storage write failures never prevent
    /// closing the banner.
    pub fn dismiss_owned_prompt(&self) -> Result<CrossMousePromoSnapshot, UiError> {
        let active = self
            .lifecycle_gate
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !*active {
            return Err(UiError::HostStopped);
        }
        {
            let mut rt = self
                .runtime_state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            rt.owned_prompt_dismissed = true;
        }
        if let Err(err) = self.state_manager.update(|state| {
            let promo = state.crossmouse_promo.get_or_insert_with(Default::default);
            promo.owned_prompt_dismissed = true;
        }) {
            tracing::warn!(
                %err,
                "Failed to persist CrossMouse owned prompt dismissal; suppressing in memory for this session"
            );
        }
        Ok(self.recompute_and_publish(now_epoch_millis()))
    }

    fn next_install_age_delay(&self, now_ms: i64) -> Option<Duration> {
        let state = self.state_manager.current();
        let first_seen = state
            .first_seen_at_ms
            .filter(|&ts| ts > 0)
            .or(Some(self.fallback_first_seen_at_ms));
        remaining_install_age_delay(first_seen, now_ms)
    }

    fn recompute_and_publish(&self, now_ms: i64) -> CrossMousePromoSnapshot {
        let devices = self.devices.current_snapshot();
        let plugins = self.plugins.current_snapshot();
        let session = self.cloud_session.current_snapshot();
        let state = self.state_manager.current();
        let locale = self.localization.current_locale().locale;
        let runtime_state = *self
            .runtime_state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        let candidate = build_snapshot(
            0,
            &devices,
            &plugins,
            &session,
            &state,
            runtime_state,
            self.fallback_first_seen_at_ms,
            self.app_major_version,
            self.store_managed,
            &locale,
            now_ms,
        );

        if !candidate.show_contextual_modal && runtime_state.modal_actively_showing {
            let mut rt = self
                .runtime_state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            rt.modal_actively_showing = false;
        }

        self.snapshot_tx.send_if_modified(|current| {
            let changed = current.crossmouse_installed != candidate.crossmouse_installed
                || current.crossmouse_bundled != candidate.crossmouse_bundled
                || current.has_crossmouse_entitlement != candidate.has_crossmouse_entitlement
                || current.online_desktop_count != candidate.online_desktop_count
                || current.show_contextual_modal != candidate.show_contextual_modal
                || current.devices_banner_kind != candidate.devices_banner_kind
                || current.plugins_card_kind != candidate.plugins_card_kind
                || current.install_url != candidate.install_url;
            if !changed {
                return false;
            }
            let rev = self.revision.fetch_add(1, Ordering::AcqRel) + 1;
            *current = CrossMousePromoSnapshot {
                revision: rev,
                ..candidate
            };
            true
        });

        self.snapshot_tx.borrow().clone()
    }
}

#[allow(clippy::too_many_arguments)]
fn build_snapshot(
    revision: u64,
    devices: &DevicesSnapshot,
    plugins: &PluginListSnapshot,
    session: &CloudSessionSnapshot,
    state: &AppState,
    runtime_state: PromoRuntimeState,
    fallback_first_seen_at_ms: i64,
    current_major_version: u64,
    store_managed: bool,
    locale: &str,
    now_ms: i64,
) -> CrossMousePromoSnapshot {
    let crossmouse_installed = is_crossmouse_installed(plugins);
    let crossmouse_bundled_disabled = is_crossmouse_bundled_disabled(plugins);
    let signed_in = matches!(session.state, CloudSessionState::SignedIn { .. });
    let has_entitlement =
        signed_in && has_crossmouse_entitlement(&session.entitlement.entitlements);
    let entitlements_known =
        !signed_in || session.entitlement.entitlements_known || has_entitlement;
    let online_desktop_count = online_desktop_device_count(devices);
    let promo_state = state.crossmouse_promo.as_ref();
    let first_seen_at_ms = state
        .first_seen_at_ms
        .filter(|&ts| ts > 0)
        .or(Some(fallback_first_seen_at_ms));
    let effective_permanently_dismissed =
        promo_state.is_some_and(|p| p.permanently_dismissed) || runtime_state.permanently_dismissed;
    let effective_last_shown_major = promo_state
        .map_or(0, |p| p.last_shown_major_version)
        .max(runtime_state.shown_major_version)
        .max(runtime_state.dismissed_major_version);
    let effective_owned_dismissed = promo_state.is_some_and(|p| p.owned_prompt_dismissed)
        || runtime_state.owned_prompt_dismissed;
    let modal_actively_showing = runtime_state.modal_actively_showing
        && runtime_state.dismissed_major_version < current_major_version;

    let decision = evaluate_crossmouse_promo(&CrossMousePromoInput {
        crossmouse_installed,
        crossmouse_bundled_disabled,
        store_managed,
        has_crossmouse_entitlement: has_entitlement,
        entitlements_known,
        online_desktop_count,
        first_seen_at_ms,
        now_ms,
        current_major_version,
        permanently_dismissed: effective_permanently_dismissed,
        last_shown_major_version: effective_last_shown_major,
        modal_actively_showing,
        owned_prompt_dismissed: effective_owned_dismissed,
    });

    CrossMousePromoSnapshot {
        revision,
        crossmouse_installed,
        crossmouse_bundled: crossmouse_bundled_disabled,
        has_crossmouse_entitlement: has_entitlement,
        online_desktop_count,
        show_contextual_modal: decision.show_contextual_modal,
        devices_banner_kind: decision.devices_banner_kind,
        plugins_card_kind: decision.plugins_card_kind,
        install_url: crosspaste_crossmouse_url(locale),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::devices::{DeviceVersionRelation, LocalDeviceViewModel, PairedDeviceViewModel};
    use crate::plugins::PluginItemViewModel;

    const T0: i64 = 1_750_000_000_000;
    const T_24H: i64 = T0 + CROSSMOUSE_PROMO_MIN_INSTALL_AGE_MS;

    fn base_eligible_input() -> CrossMousePromoInput {
        CrossMousePromoInput {
            crossmouse_installed: false,
            crossmouse_bundled_disabled: false,
            store_managed: false,
            has_crossmouse_entitlement: false,
            entitlements_known: true,
            online_desktop_count: 2,
            first_seen_at_ms: Some(T0),
            now_ms: T_24H,
            current_major_version: 3,
            permanently_dismissed: false,
            last_shown_major_version: 0,
            modal_actively_showing: false,
            owned_prompt_dismissed: false,
        }
    }

    #[test]
    fn evaluates_all_four_contextual_modal_criteria_and_major_release_cap() {
        // All 4 criteria satisfied -> show contextual modal + Devices trial banner + Plugins card.
        let eligible = evaluate_crossmouse_promo(&base_eligible_input());
        assert_eq!(
            eligible,
            CrossMousePromoDecision {
                show_contextual_modal: true,
                devices_banner_kind: CrossMousePromoKind::TrialDiscovery,
                plugins_card_kind: CrossMousePromoKind::TrialDiscovery,
            }
        );

        // Criterion 1: CrossMouse already installed -> hide everything.
        let installed = evaluate_crossmouse_promo(&CrossMousePromoInput {
            crossmouse_installed: true,
            ..base_eligible_input()
        });
        assert_eq!(
            installed,
            CrossMousePromoDecision {
                show_contextual_modal: false,
                devices_banner_kind: CrossMousePromoKind::None,
                plugins_card_kind: CrossMousePromoKind::None,
            }
        );

        // Criterion 2: fewer than 2 online desktop devices -> no modal or Devices banner.
        let single_desktop = evaluate_crossmouse_promo(&CrossMousePromoInput {
            online_desktop_count: 1,
            ..base_eligible_input()
        });
        assert!(!single_desktop.show_contextual_modal);
        assert_eq!(
            single_desktop.devices_banner_kind,
            CrossMousePromoKind::None
        );
        assert_eq!(
            single_desktop.plugins_card_kind,
            CrossMousePromoKind::TrialDiscovery
        );

        // Criterion 3: install age < 24 hours (and clock rollback) -> no modal or Devices banner.
        let too_young = evaluate_crossmouse_promo(&CrossMousePromoInput {
            now_ms: T_24H - 1,
            ..base_eligible_input()
        });
        assert!(!too_young.show_contextual_modal);
        assert_eq!(too_young.devices_banner_kind, CrossMousePromoKind::None);

        let clock_rollback = evaluate_crossmouse_promo(&CrossMousePromoInput {
            now_ms: T0 - 60_000,
            ..base_eligible_input()
        });
        assert!(!clock_rollback.show_contextual_modal);
        assert_eq!(
            clock_rollback.devices_banner_kind,
            CrossMousePromoKind::None
        );

        // Criterion 4a: already shown in current major release (3.x) -> modal suppressed,
        // re-eligible on next major release (4.0) unless permanently dismissed.
        let shown_in_v3 = evaluate_crossmouse_promo(&CrossMousePromoInput {
            last_shown_major_version: 3,
            current_major_version: 3,
            ..base_eligible_input()
        });
        assert!(!shown_in_v3.show_contextual_modal);
        assert_eq!(
            shown_in_v3.devices_banner_kind,
            CrossMousePromoKind::TrialDiscovery
        );

        let next_major_v4 = evaluate_crossmouse_promo(&CrossMousePromoInput {
            last_shown_major_version: 3,
            current_major_version: 4,
            ..base_eligible_input()
        });
        assert!(next_major_v4.show_contextual_modal);

        // Criterion 4b: "Don't show again" permanently suppresses modal + Devices banner even on v4.
        let permanent = evaluate_crossmouse_promo(&CrossMousePromoInput {
            permanently_dismissed: true,
            last_shown_major_version: 3,
            current_major_version: 4,
            ..base_eligible_input()
        });
        assert!(!permanent.show_contextual_modal);
        assert_eq!(permanent.devices_banner_kind, CrossMousePromoKind::None);
        assert_eq!(
            permanent.plugins_card_kind,
            CrossMousePromoKind::TrialDiscovery
        );
    }

    #[test]
    fn owned_entitlement_suppresses_trial_modal_and_surfaces_utility_prompt_immediately() {
        // Brand-new machine (< 24h, single desktop) signed in with CrossMouse entitlement:
        // never shows trial modal, immediately shows OwnedInstall in Devices and Plugins.
        let owned_new_machine = evaluate_crossmouse_promo(&CrossMousePromoInput {
            crossmouse_installed: false,
            crossmouse_bundled_disabled: false,
            store_managed: false,
            has_crossmouse_entitlement: true,
            entitlements_known: true,
            online_desktop_count: 1,
            first_seen_at_ms: Some(T0),
            now_ms: T0 + 1_000,
            current_major_version: 3,
            permanently_dismissed: true,
            last_shown_major_version: 3,
            modal_actively_showing: false,
            owned_prompt_dismissed: false,
        });
        assert_eq!(
            owned_new_machine,
            CrossMousePromoDecision {
                show_contextual_modal: false,
                devices_banner_kind: CrossMousePromoKind::OwnedInstall,
                plugins_card_kind: CrossMousePromoKind::OwnedInstall,
            }
        );

        // Dismissing Devices owned banner hides Devices banner only; Plugins card stays available.
        let dismissed_banner = evaluate_crossmouse_promo(&CrossMousePromoInput {
            owned_prompt_dismissed: true,
            ..CrossMousePromoInput {
                has_crossmouse_entitlement: true,
                ..base_eligible_input()
            }
        });
        assert!(!dismissed_banner.show_contextual_modal);
        assert_eq!(
            dismissed_banner.devices_banner_kind,
            CrossMousePromoKind::None
        );
        assert_eq!(
            dismissed_banner.plugins_card_kind,
            CrossMousePromoKind::OwnedInstall
        );

        // Once CrossMouse is installed, owned utility prompts also disappear.
        let owned_installed = evaluate_crossmouse_promo(&CrossMousePromoInput {
            crossmouse_installed: true,
            has_crossmouse_entitlement: true,
            ..base_eligible_input()
        });
        assert_eq!(
            owned_installed,
            CrossMousePromoDecision {
                show_contextual_modal: false,
                devices_banner_kind: CrossMousePromoKind::None,
                plugins_card_kind: CrossMousePromoKind::None,
            }
        );

        // Signed-in user whose entitlements have not been hydrated yet must NEVER see trial promos.
        let pending_entitlements = evaluate_crossmouse_promo(&CrossMousePromoInput {
            entitlements_known: false,
            ..base_eligible_input()
        });
        assert_eq!(
            pending_entitlements,
            CrossMousePromoDecision {
                show_contextual_modal: false,
                devices_banner_kind: CrossMousePromoKind::None,
                plugins_card_kind: CrossMousePromoKind::None,
            }
        );

        // Once recorded shown in v3, the currently mounted modal remains open while
        // `modal_actively_showing` is true, and never reappears once cleared (e.g. peer offline
        // or app restart).
        let actively_showing = evaluate_crossmouse_promo(&CrossMousePromoInput {
            last_shown_major_version: 3,
            modal_actively_showing: true,
            ..base_eligible_input()
        });
        assert!(actively_showing.show_contextual_modal);

        let after_offline_and_reconnect = evaluate_crossmouse_promo(&CrossMousePromoInput {
            last_shown_major_version: 3,
            modal_actively_showing: false,
            ..base_eligible_input()
        });
        assert!(!after_offline_and_reconnect.show_contextual_modal);
    }

    #[test]
    fn entitlement_version_and_url_helpers_handle_edge_cases() {
        assert!(has_crossmouse_entitlement(&[
            "com.crosspaste.mouse.v1".to_owned()
        ]));
        assert!(has_crossmouse_entitlement(&[
            "com.crosspaste.mouse.v2".to_owned()
        ]));
        assert!(has_crossmouse_entitlement(&[
            "com.crosspaste.mouse".to_owned()
        ]));
        assert!(!has_crossmouse_entitlement(&[
            "com.crosspaste.mousepad.v1".to_owned(),
            "com.crosspaste.mouse.v".to_owned(),
            "com.crosspaste.mouse.v1-beta".to_owned(),
        ]));

        assert_eq!(parse_app_major_version("3.0.0"), 3);
        assert_eq!(parse_app_major_version("v4.2.1-beta.1"), 4);
        assert_eq!(parse_app_major_version("dev"), 0);

        assert_eq!(
            crosspaste_crossmouse_url("zh"),
            "https://crosspaste.com/crossmouse"
        );
        assert_eq!(
            crosspaste_crossmouse_url("en"),
            "https://crosspaste.com/en/crossmouse"
        );
        assert_eq!(
            crosspaste_crossmouse_url("ja"),
            "https://crosspaste.com/ja/crossmouse"
        );
    }

    #[test]
    fn counts_only_connected_desktop_peers_plus_local_desktop() {
        let make_peer =
            |id: &str, kind: DevicePlatformKind, state: DeviceConnectState| PairedDeviceViewModel {
                app_instance_id: id.to_owned(),
                device_id: id.to_owned(),
                device_name: id.to_owned(),
                note_name: None,
                display_name: id.to_owned(),
                user_name: "u".to_owned(),
                app_version: "3.0.0".to_owned(),
                platform_kind: kind,
                platform_display_name: "Desktop".to_owned(),
                platform_version: "1".to_owned(),
                arch: "arm64".to_owned(),
                connect_host_address: None,
                port: 13129,
                connect_state: state,
                allow_send: true,
                allow_receive: true,
                version_relation: DeviceVersionRelation::EqualTo,
                is_legacy_transport: false,
            };

        let snapshot = DevicesSnapshot {
            revision: 1,
            local_device: LocalDeviceViewModel {
                app_instance_id: "local".to_owned(),
                device_name: "Mac".to_owned(),
                user_name: "u".to_owned(),
                app_version: "3.0.0".to_owned(),
                device_id: "local".to_owned(),
                platform_kind: DevicePlatformKind::Macos,
                platform_display_name: "macOS".to_owned(),
                platform_version: "15".to_owned(),
                arch: "arm64".to_owned(),
                port: 13129,
            },
            online_devices: vec![
                make_peer(
                    "win-online",
                    DevicePlatformKind::Windows,
                    DeviceConnectState::Connected,
                ),
                make_peer(
                    "iphone-online",
                    DevicePlatformKind::Iphone,
                    DeviceConnectState::Connected,
                ),
                make_peer(
                    "linux-stale-disconnected",
                    DevicePlatformKind::Linux,
                    DeviceConnectState::Disconnected,
                ),
            ],
            offline_devices: vec![
                // Sticky group edge case: recently reconnected Linux peer still parked in offline_devices.
                make_peer(
                    "linux-reconnected",
                    DevicePlatformKind::Linux,
                    DeviceConnectState::Connected,
                ),
                make_peer(
                    "mac-offline",
                    DevicePlatformKind::Macos,
                    DeviceConnectState::Disconnected,
                ),
            ],
            nearby_devices: Vec::new(),
            blocked_devices: Vec::new(),
            searching_nearby: false,
            unverified_device: None,
            pairing_sessions: Vec::new(),
            acceptance_open_until: 0,
            acceptance_locked: false,
            show_pairing_code_seq: 0,
            qr_code_payload: None,
            qr_code_expires_at: 0,
        };

        // local Mac (1) + win-online (1) + linux-reconnected (1) = 3; ignores iPhone and disconnected peers.
        assert_eq!(online_desktop_device_count(&snapshot), 3);

        let plugins = PluginListSnapshot {
            revision: 1,
            plugins_directory: "/tmp/plugins".to_owned(),
            plugins: vec![PluginItemViewModel {
                directory_path: "/tmp/plugins/crossmouse".to_owned(),
                directory_name: "crossmouse".to_owned(),
                is_app_bundled: false,
                id: Some(CROSSMOUSE_PLUGIN_ID.to_owned()),
                version: Some("1.0.0".to_owned()),
                runtime: "service".to_owned(),
                is_service: true,
                display_name: "CrossMouse".to_owned(),
                status_text: String::new(),
                has_error_status: false,
                paste_types: Vec::new(),
                supported_kinds: Vec::new(),
                hosts: Vec::new(),
                capabilities: Vec::new(),
                capability_labels: Vec::new(),
                license_notice: None,
                actions: Vec::new(),
                enabled: false,
                toggleable: true,
                runnable: false,
                service_status: None,
                has_settings_ui: false,
                can_restart: false,
            }],
        };
        assert!(is_crossmouse_installed(&plugins));
        assert!(!is_crossmouse_bundled_disabled(&plugins));
    }

    #[test]
    fn ensure_first_seen_at_ms_respects_first_launch_and_existing_state() {
        let dir = tempfile::tempdir().unwrap();
        let state_manager = StateManager::for_user_dir(dir.path(), AppState::default());

        // Fresh install always seeds `now_ms`.
        let seeded = ensure_first_seen_at_ms(&state_manager, dir.path(), true, T_24H);
        assert_eq!(seeded, T_24H);
        assert_eq!(state_manager.current().first_seen_at_ms, Some(T_24H));

        // Subsequent calls preserve the already-persisted timestamp.
        let preserved =
            ensure_first_seen_at_ms(&state_manager, dir.path(), false, T_24H + 5_000_000);
        assert_eq!(preserved, T_24H);
    }

    #[test]
    fn build_snapshot_suppresses_unknown_signed_in_entitlements_and_honors_in_memory_runtime_state()
    {
        use crosspaste_app::account::{CloudEntitlement, CloudSessionSnapshot, SignInProvider};

        let make_peer = |id: &str, state: DeviceConnectState| PairedDeviceViewModel {
            app_instance_id: id.to_owned(),
            device_id: id.to_owned(),
            device_name: id.to_owned(),
            note_name: None,
            display_name: id.to_owned(),
            user_name: "u".to_owned(),
            app_version: "3.0.0".to_owned(),
            platform_kind: DevicePlatformKind::Windows,
            platform_display_name: "Windows".to_owned(),
            platform_version: "11".to_owned(),
            arch: "x86_64".to_owned(),
            connect_host_address: None,
            port: 13129,
            connect_state: state,
            allow_send: true,
            allow_receive: true,
            version_relation: DeviceVersionRelation::EqualTo,
            is_legacy_transport: false,
        };
        let two_desktops = DevicesSnapshot {
            revision: 1,
            local_device: LocalDeviceViewModel {
                app_instance_id: "local".to_owned(),
                device_name: "Mac".to_owned(),
                user_name: "u".to_owned(),
                app_version: "3.0.0".to_owned(),
                device_id: "local".to_owned(),
                platform_kind: DevicePlatformKind::Macos,
                platform_display_name: "macOS".to_owned(),
                platform_version: "15".to_owned(),
                arch: "arm64".to_owned(),
                port: 13129,
            },
            online_devices: vec![make_peer("win", DeviceConnectState::Connected)],
            offline_devices: Vec::new(),
            nearby_devices: Vec::new(),
            blocked_devices: Vec::new(),
            searching_nearby: false,
            unverified_device: None,
            pairing_sessions: Vec::new(),
            acceptance_open_until: 0,
            acceptance_locked: false,
            show_pairing_code_seq: 0,
            qr_code_payload: None,
            qr_code_expires_at: 0,
        };
        let no_plugins = PluginListSnapshot {
            revision: 1,
            plugins_directory: "/tmp/plugins".to_owned(),
            plugins: Vec::new(),
        };

        // Signed-in session before `/v1/account` hydrates (`entitlements_known == false`)
        // must suppress all trial discovery surfaces.
        let unhydrated_signed_in = CloudSessionSnapshot {
            state: CloudSessionState::SignedIn {
                account_id: "acct-1".to_owned(),
                device_id: "dev-1".to_owned(),
                provider: SignInProvider::Email,
                email: Some("buyer@example.com".to_owned()),
            },
            entitlement: CloudEntitlement {
                entitlements: Vec::new(),
                entitlements_known: false,
                ..Default::default()
            },
            removed_from_account: false,
        };
        let suppressed = build_snapshot(
            1,
            &two_desktops,
            &no_plugins,
            &unhydrated_signed_in,
            &AppState::default(),
            PromoRuntimeState::default(),
            T0,
            3,
            false,
            "en",
            T_24H,
        );
        assert!(!suppressed.show_contextual_modal);
        assert_eq!(suppressed.devices_banner_kind, CrossMousePromoKind::None);
        assert_eq!(suppressed.plugins_card_kind, CrossMousePromoKind::None);

        // Once hydrated as confirmed non-buyer, contextual modal becomes eligible.
        let hydrated_non_buyer = CloudSessionSnapshot {
            entitlement: CloudEntitlement {
                entitlements: Vec::new(),
                entitlements_known: true,
                ..Default::default()
            },
            ..unhydrated_signed_in.clone()
        };
        let eligible = build_snapshot(
            2,
            &two_desktops,
            &no_plugins,
            &hydrated_non_buyer,
            &AppState::default(),
            PromoRuntimeState::default(),
            T0,
            3,
            false,
            "en",
            T_24H,
        );
        assert!(eligible.show_contextual_modal);
        assert_eq!(
            eligible.devices_banner_kind,
            CrossMousePromoKind::TrialDiscovery
        );

        // In-memory runtime dismissal suppresses modal/banner even if disk `AppState` failed to save.
        let dismissed_in_memory = build_snapshot(
            3,
            &two_desktops,
            &no_plugins,
            &hydrated_non_buyer,
            &AppState::default(),
            PromoRuntimeState {
                dismissed_major_version: 3,
                permanently_dismissed: true,
                owned_prompt_dismissed: false,
                shown_major_version: 3,
                modal_actively_showing: false,
            },
            T0,
            3,
            false,
            "en",
            T_24H,
        );
        assert!(!dismissed_in_memory.show_contextual_modal);
        assert_eq!(
            dismissed_in_memory.devices_banner_kind,
            CrossMousePromoKind::None
        );

        // In-memory owned prompt dismissal also works when disk `AppState` was not persisted.
        let hydrated_buyer = CloudSessionSnapshot {
            entitlement: CloudEntitlement {
                entitlements: vec![CROSSMOUSE_ENTITLEMENT_V1.to_owned()],
                entitlements_known: true,
                ..Default::default()
            },
            ..unhydrated_signed_in
        };
        let owned_dismissed_in_memory = build_snapshot(
            4,
            &two_desktops,
            &no_plugins,
            &hydrated_buyer,
            &AppState::default(),
            PromoRuntimeState {
                owned_prompt_dismissed: true,
                ..Default::default()
            },
            T0,
            3,
            false,
            "en",
            T_24H,
        );
        assert!(!owned_dismissed_in_memory.show_contextual_modal);
        assert_eq!(
            owned_dismissed_in_memory.devices_banner_kind,
            CrossMousePromoKind::None
        );
        assert_eq!(
            owned_dismissed_in_memory.plugins_card_kind,
            CrossMousePromoKind::OwnedInstall
        );

        // App-bundled disabled CrossMouse remains eligible for zero-download activation prompts
        // (including in Store mode), and suppresses all prompts once enabled.
        let bundled_disabled = PluginListSnapshot {
            revision: 2,
            plugins_directory: "/tmp/plugins".to_owned(),
            plugins: vec![PluginItemViewModel {
                directory_path:
                    "/Applications/CrossPaste.app/Contents/Resources/plugins/com.crosspaste.mouse"
                        .to_owned(),
                directory_name: "com.crosspaste.mouse".to_owned(),
                is_app_bundled: true,
                id: Some(CROSSMOUSE_PLUGIN_ID.to_owned()),
                version: Some("0.1.0".to_owned()),
                runtime: "service".to_owned(),
                is_service: true,
                display_name: "CrossMouse".to_owned(),
                status_text: "0.1.0 · Background service".to_owned(),
                has_error_status: false,
                paste_types: Vec::new(),
                supported_kinds: Vec::new(),
                hosts: Vec::new(),
                capabilities: vec!["devices.read".to_owned()],
                capability_labels: vec!["Read paired devices".to_owned()],
                license_notice: Some("Commercial plugin".to_owned()),
                actions: Vec::new(),
                enabled: false,
                toggleable: true,
                runnable: false,
                service_status: None,
                has_settings_ui: false,
                can_restart: false,
            }],
        };
        let bundled_store_snap = build_snapshot(
            5,
            &two_desktops,
            &bundled_disabled,
            &hydrated_non_buyer,
            &AppState::default(),
            PromoRuntimeState::default(),
            T0,
            3,
            true,
            "en",
            T_24H,
        );
        assert!(bundled_store_snap.crossmouse_installed);
        assert!(bundled_store_snap.crossmouse_bundled);
        assert!(bundled_store_snap.show_contextual_modal);
        assert_eq!(
            bundled_store_snap.devices_banner_kind,
            CrossMousePromoKind::TrialDiscovery
        );

        // Store-managed without bundled CrossMouse suppresses remote download prompts.
        let missing_store_snap = build_snapshot(
            6,
            &two_desktops,
            &no_plugins,
            &hydrated_non_buyer,
            &AppState::default(),
            PromoRuntimeState::default(),
            T0,
            3,
            true,
            "en",
            T_24H,
        );
        assert!(!missing_store_snap.show_contextual_modal);
        assert_eq!(
            missing_store_snap.devices_banner_kind,
            CrossMousePromoKind::None
        );
        assert_eq!(
            missing_store_snap.plugins_card_kind,
            CrossMousePromoKind::None
        );

        // Enabling bundled CrossMouse clears bundled-disabled flag and hides all promo prompts.
        let mut bundled_enabled = bundled_disabled;
        bundled_enabled.plugins[0].enabled = true;
        let active_snap = build_snapshot(
            7,
            &two_desktops,
            &bundled_enabled,
            &hydrated_non_buyer,
            &AppState::default(),
            PromoRuntimeState::default(),
            T0,
            3,
            true,
            "en",
            T_24H,
        );
        assert!(active_snap.crossmouse_installed);
        assert!(!active_snap.crossmouse_bundled);
        assert!(!active_snap.show_contextual_modal);
        assert_eq!(active_snap.devices_banner_kind, CrossMousePromoKind::None);
        assert_eq!(active_snap.plugins_card_kind, CrossMousePromoKind::None);
    }
}
