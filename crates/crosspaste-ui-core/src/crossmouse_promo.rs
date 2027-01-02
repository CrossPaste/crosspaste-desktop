//! Restrained CrossMouse discovery and owned-install utility prompt evaluation & service.
//!
//! Implements the AGPL-3.0 host-side UX contract:
//! - Single-PC topology (`online_desktop_count < 2`): zero proactive popups and no marketing
//!   banner on the Devices screen; surfaces only a lightweight red-dot badge on Extensions /
//!   Plugins navigation items (permanently cleared upon visiting Plugins, enabling CrossMouse,
//!   ever having enabled CrossMouse, or dismissing) plus the silent Plugins page entry card.
//! - Multi-PC topology (`online_desktop_count >= 2`, counting paired macOS/Windows/Linux
//!   desktops, with zero install-age cooldown): latches a once-in-a-lifetime, manual-close
//!   lightweight notice anchored at the top of the Main Window (`duration_ms: None`), persisted as
//!   pending when the Main Window is hidden/minimized or busy with a pairing modal so it presents
//!   on next open without stealing focus.
//! - Lifetime-once & anti-fatigue convergence: closing the notice (`×`) permanently silences the
//!   top notice, Devices banner, and sidebar badge (preserving only the Plugins page card);
//!   clicking its primary CTA completes the notice permanently; enabling CrossMouse persists
//!   `ever_enabled` so manually disabling it later keeps all proactive surfaces silent.
//! - Entitlement-aware & Store-managed discipline: signed-in accounts carrying a CrossMouse
//!   entitlement (`com.crosspaste.mouse.v1`) never see marketing/trial copy and receive only
//!   dismissible utility prompts ("CrossMouse is included with your account"); signed-in accounts
//!   whose entitlements have not hydrated (`entitlements_known == false`) stay suppressed;
//!   Microsoft Store (MSIX) builds without a locally bundled CrossMouse artifact stay completely
//!   silent.
//! - Strictly contains zero trial countdowns, zero Ed25519 signature verification, zero checkout,
//!   and zero license gating.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use crosspaste_app::account::{CloudSession, CloudSessionSnapshot, CloudSessionState};
use crosspaste_app::state::{AppState, StateManager};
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
/// Minimum concurrently online paired desktop devices (local desktop + connected paired desktops).
pub const CROSSMOUSE_PROMO_MIN_ONLINE_DESKTOPS: u32 = 2;

/// Variant of CrossMouse notice, Devices banner, or Plugins entry card.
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
    /// True when CrossMouse has ever been enabled on this installation (including currently enabled).
    pub crossmouse_ever_enabled: bool,
    /// True in Microsoft Store (MSIX) builds where remote executable downloads are disabled.
    pub store_managed: bool,
    pub has_crossmouse_entitlement: bool,
    /// True when entitlements are confirmed (always true when signed out; when signed in, true
    /// once `GET /v1/account` has hydrated or a non-empty entitlement list was loaded from disk).
    /// While false, all discovery/promo surfaces and badges stay suppressed so buyers never see
    /// trial copy.
    pub entitlements_known: bool,
    pub online_desktop_count: u32,
    /// True once the user has opened the Plugins page at least once.
    pub plugins_page_viewed: bool,
    /// True when a multi-desktop connection latched the once-in-a-lifetime top notice (persisted
    /// while the Main Window was hidden/minimized or blocked by a pairing dialog) and it has not
    /// yet been completed.
    pub main_window_notice_pending: bool,
    /// True once the user closed (`×`) or clicked the primary CTA on the Main Window top notice.
    pub main_window_notice_completed: bool,
    /// True once the user dismissed the trial top notice or Devices banner ("close silences all").
    pub permanently_dismissed: bool,
    /// True once the user dismissed the owned top notice or Devices utility banner.
    pub owned_prompt_dismissed: bool,
}

/// Pure evaluation output returned by [`evaluate_crossmouse_promo`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CrossMousePromoDecision {
    pub show_extensions_badge: bool,
    pub show_main_window_notice: bool,
    pub notice_kind: CrossMousePromoKind,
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
    /// True when the Main Window sidebar "Extensions" item and the "Plugins" navigation item
    /// under Extensions should render the lightweight red-dot discovery badge.
    pub show_extensions_badge: bool,
    /// True when the Main Window should present the once-in-a-lifetime manual-close top notice
    /// card (deferred by the shell while the Main Window is hidden/minimized or blocked by a
    /// pairing/modal dialog).
    pub show_main_window_notice: bool,
    /// Semantic variant (`OwnedInstall` vs `TrialDiscovery`) of the Main Window top notice card.
    pub notice_kind: CrossMousePromoKind,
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
            show_extensions_badge: false,
            show_main_window_notice: false,
            notice_kind: CrossMousePromoKind::None,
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
            device.lan_connect_state() == Some(DeviceConnectState::Connected)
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

/// Returns true when the CrossMouse plugin (`com.crosspaste.mouse`) is currently enabled.
pub fn is_crossmouse_enabled(plugins: &PluginListSnapshot) -> bool {
    plugins
        .plugins
        .iter()
        .any(|plugin| plugin.id.as_deref() == Some(CROSSMOUSE_PLUGIN_ID) && plugin.enabled)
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

/// Evaluates CrossMouse sidebar badge, Main Window top notice, Devices banner, and Plugins card.
pub fn evaluate_crossmouse_promo(input: &CrossMousePromoInput) -> CrossMousePromoDecision {
    let silent = CrossMousePromoDecision {
        show_extensions_badge: false,
        show_main_window_notice: false,
        notice_kind: CrossMousePromoKind::None,
        devices_banner_kind: CrossMousePromoKind::None,
        plugins_card_kind: CrossMousePromoKind::None,
    };

    // Already installed (enabled or user-installed): hide all promo/discovery surfaces.
    if input.crossmouse_installed && !input.crossmouse_bundled_disabled {
        return silent;
    }

    // Store-managed builds (MSIX) forbid remote executable downloads; stay completely silent
    // unless CrossMouse is locally bundled and ready for zero-download activation.
    if input.store_managed && !input.crossmouse_bundled_disabled {
        return silent;
    }

    // Signed-in accounts whose cloud entitlements have not hydrated yet stay suppressed so buyers
    // never see trial/marketing copy.
    if !input.has_crossmouse_entitlement && !input.entitlements_known {
        return silent;
    }

    let kind = if input.has_crossmouse_entitlement {
        CrossMousePromoKind::OwnedInstall
    } else {
        CrossMousePromoKind::TrialDiscovery
    };

    // User has enabled CrossMouse before (and later manually disabled/uninstalled it): suppress
    // sidebar red dot, Devices banner, and top notice while keeping the silent Plugins entry card.
    if input.crossmouse_ever_enabled {
        return CrossMousePromoDecision {
            show_extensions_badge: false,
            show_main_window_notice: false,
            notice_kind: CrossMousePromoKind::None,
            devices_banner_kind: CrossMousePromoKind::None,
            plugins_card_kind: kind,
        };
    }

    let multi_desktop_online = input.online_desktop_count >= CROSSMOUSE_PROMO_MIN_ONLINE_DESKTOPS;
    let dismissed_for_kind = if input.has_crossmouse_entitlement {
        input.owned_prompt_dismissed
    } else {
        input.permanently_dismissed
    };

    let show_extensions_badge = !input.plugins_page_viewed
        && !input.main_window_notice_completed
        && !input.permanently_dismissed
        && !input.owned_prompt_dismissed;

    let show_main_window_notice = (multi_desktop_online || input.main_window_notice_pending)
        && !input.main_window_notice_completed
        && !dismissed_for_kind;

    let notice_kind = if show_main_window_notice {
        kind
    } else {
        CrossMousePromoKind::None
    };

    let devices_banner_kind = if dismissed_for_kind {
        CrossMousePromoKind::None
    } else if input.has_crossmouse_entitlement {
        CrossMousePromoKind::OwnedInstall
    } else if multi_desktop_online {
        CrossMousePromoKind::TrialDiscovery
    } else {
        CrossMousePromoKind::None
    };

    CrossMousePromoDecision {
        show_extensions_badge,
        show_main_window_notice,
        notice_kind,
        devices_banner_kind,
        plugins_card_kind: kind,
    }
}

// MARK: - Reactive CrossMousePromoService

#[derive(Default, Clone, Copy)]
struct PromoRuntimeState {
    permanently_dismissed: bool,
    owned_prompt_dismissed: bool,
    plugins_page_viewed: bool,
    ever_enabled: bool,
    main_window_notice_pending: bool,
    main_window_notice_completed: bool,
}

/// Presentation coordinator aggregating devices, plugins, cloud account entitlements, runtime
/// state, and locale into [`CrossMousePromoSnapshot`].
pub struct CrossMousePromoService {
    devices: Arc<DevicesService>,
    plugins: Arc<PluginsService>,
    cloud_session: Arc<CloudSession>,
    state_manager: Arc<StateManager>,
    localization: Arc<LocalizationService>,
    store_managed: bool,
    runtime: Handle,
    revision: AtomicU64,
    runtime_state: Mutex<PromoRuntimeState>,
    snapshot_tx: watch::Sender<CrossMousePromoSnapshot>,
    host_cancel_tx: watch::Sender<bool>,
    lifecycle_gate: RwLock<bool>,
    watcher_task: Mutex<Option<JoinHandle<()>>>,
}

impl CrossMousePromoService {
    pub fn new(
        store_managed: bool,
        devices: Arc<DevicesService>,
        plugins: Arc<PluginsService>,
        cloud_session: Arc<CloudSession>,
        state_manager: Arc<StateManager>,
        localization: Arc<LocalizationService>,
        runtime: Handle,
    ) -> Arc<Self> {
        let initial_devices = devices.current_snapshot();
        let initial_plugins = plugins.current_snapshot();
        let initial_session = cloud_session.current_snapshot();
        let initial_locale = localization.current_locale().locale;

        let mut initial_rt = PromoRuntimeState::default();
        let initial_state = reconcile_persisted_triggers(
            &state_manager,
            &initial_devices,
            &initial_plugins,
            &initial_session,
            store_managed,
            &mut initial_rt,
        );

        let initial_snapshot = build_snapshot(
            1,
            &initial_devices,
            &initial_plugins,
            &initial_session,
            &initial_state,
            initial_rt,
            store_managed,
            &initial_locale,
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
            runtime: runtime.clone(),
            revision: AtomicU64::new(1),
            runtime_state: Mutex::new(initial_rt),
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
                }

                let Some(svc) = weak.upgrade() else {
                    break;
                };
                svc.recompute_and_publish();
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

    /// Permanently marks the Plugins page as viewed, immediately clearing the Extensions /
    /// Plugins navigation red-dot badge.
    pub fn mark_plugins_page_viewed(&self) -> Result<CrossMousePromoSnapshot, UiError> {
        let active = self
            .lifecycle_gate
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !*active {
            return Err(UiError::HostStopped);
        }
        let already_persisted = self
            .state_manager
            .current()
            .crossmouse_promo
            .as_ref()
            .is_some_and(|p| p.plugins_page_viewed);
        let should_persist = {
            let mut rt = self
                .runtime_state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let changed = !rt.plugins_page_viewed;
            rt.plugins_page_viewed = true;
            changed || !already_persisted
        };
        if should_persist
            && let Err(err) = self.state_manager.update(|state| {
                let promo = state.crossmouse_promo.get_or_insert_with(Default::default);
                promo.plugins_page_viewed = true;
            })
        {
            tracing::warn!(
                %err,
                "Failed to persist CrossMouse plugins_page_viewed; clearing badge in memory for this session"
            );
        }
        Ok(self.recompute_and_publish())
    }

    /// Permanently dismisses the once-in-a-lifetime Main Window top notice and simultaneously
    /// hides the Devices page banner (and red dot), preserving only the silent Plugins entry card.
    ///
    /// Always applies the dismissal in memory first so storage write failures can never prevent
    /// closing the notice.
    pub fn dismiss_notice(&self) -> Result<CrossMousePromoSnapshot, UiError> {
        let active = self
            .lifecycle_gate
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !*active {
            return Err(UiError::HostStopped);
        }
        let session = self.cloud_session.current_snapshot();
        let is_owned = matches!(session.state, CloudSessionState::SignedIn { .. })
            && has_crossmouse_entitlement(&session.entitlement.entitlements);
        {
            let mut rt = self
                .runtime_state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            rt.main_window_notice_completed = true;
            rt.main_window_notice_pending = false;
            rt.permanently_dismissed = true;
            if is_owned {
                rt.owned_prompt_dismissed = true;
            }
        }
        if let Err(err) = self.state_manager.update(|state| {
            let promo = state.crossmouse_promo.get_or_insert_with(Default::default);
            promo.main_window_notice_completed = true;
            promo.main_window_notice_pending = false;
            promo.permanently_dismissed = true;
            if is_owned {
                promo.owned_prompt_dismissed = true;
            }
        }) {
            tracing::warn!(
                %err,
                "Failed to persist CrossMouse notice dismissal; suppressing in memory for this session"
            );
        }
        Ok(self.recompute_and_publish())
    }

    /// Permanently completes the once-in-a-lifetime Main Window top notice after the user clicks
    /// its primary CTA button (and marks the Plugins page viewed since the CTA jumps straight to
    /// Plugins).
    pub fn complete_notice_action(&self) -> Result<CrossMousePromoSnapshot, UiError> {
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
            rt.main_window_notice_completed = true;
            rt.main_window_notice_pending = false;
            rt.plugins_page_viewed = true;
        }
        if let Err(err) = self.state_manager.update(|state| {
            let promo = state.crossmouse_promo.get_or_insert_with(Default::default);
            promo.main_window_notice_completed = true;
            promo.main_window_notice_pending = false;
            promo.plugins_page_viewed = true;
        }) {
            tracing::warn!(
                %err,
                "Failed to persist CrossMouse notice action completion; enforcing cap in memory for this session"
            );
        }
        Ok(self.recompute_and_publish())
    }

    /// Dismisses the lightweight "You already own CrossMouse" utility prompt in Devices / top
    /// notice while preserving the Official Plugins entry in the Plugins view.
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
            rt.main_window_notice_completed = true;
            rt.main_window_notice_pending = false;
        }
        if let Err(err) = self.state_manager.update(|state| {
            let promo = state.crossmouse_promo.get_or_insert_with(Default::default);
            promo.owned_prompt_dismissed = true;
            promo.main_window_notice_completed = true;
            promo.main_window_notice_pending = false;
        }) {
            tracing::warn!(
                %err,
                "Failed to persist CrossMouse owned prompt dismissal; suppressing in memory for this session"
            );
        }
        Ok(self.recompute_and_publish())
    }

    /// Synchronously persists `ever_enabled = true` when CrossMouse is enabled so manually
    /// disabling it afterwards never re-surfaces badges, Devices banners, or the top notice.
    pub fn record_crossmouse_enabled(&self) {
        let active = self
            .lifecycle_gate
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !*active {
            return;
        }
        let already_persisted = self
            .state_manager
            .current()
            .crossmouse_promo
            .as_ref()
            .is_some_and(|p| p.ever_enabled && p.main_window_notice_completed);
        {
            let mut rt = self
                .runtime_state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            rt.ever_enabled = true;
            rt.main_window_notice_completed = true;
            rt.main_window_notice_pending = false;
        }
        if !already_persisted
            && let Err(err) = self.state_manager.update(|state| {
                let promo = state.crossmouse_promo.get_or_insert_with(Default::default);
                promo.ever_enabled = true;
                promo.main_window_notice_completed = true;
                promo.main_window_notice_pending = false;
            })
        {
            tracing::warn!(
                %err,
                "Failed to persist CrossMouse ever_enabled; suppressing prompts in memory for this session"
            );
        }
        let _ = self.recompute_and_publish();
    }

    fn recompute_and_publish(&self) -> CrossMousePromoSnapshot {
        let devices = self.devices.current_snapshot();
        let plugins = self.plugins.current_snapshot();
        let session = self.cloud_session.current_snapshot();
        let locale = self.localization.current_locale().locale;

        let mut rt_snapshot = *self
            .runtime_state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let state = reconcile_persisted_triggers(
            &self.state_manager,
            &devices,
            &plugins,
            &session,
            self.store_managed,
            &mut rt_snapshot,
        );
        {
            let mut rt = self
                .runtime_state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            rt.ever_enabled |= rt_snapshot.ever_enabled;
            rt.main_window_notice_completed |= rt_snapshot.main_window_notice_completed;
            if rt.main_window_notice_completed || rt.ever_enabled {
                rt.main_window_notice_pending = false;
            } else {
                rt.main_window_notice_pending |= rt_snapshot.main_window_notice_pending;
            }
            rt_snapshot = *rt;
        }

        let candidate = build_snapshot(
            0,
            &devices,
            &plugins,
            &session,
            &state,
            rt_snapshot,
            self.store_managed,
            &locale,
        );

        self.snapshot_tx.send_if_modified(|current| {
            let changed = current.crossmouse_installed != candidate.crossmouse_installed
                || current.crossmouse_bundled != candidate.crossmouse_bundled
                || current.has_crossmouse_entitlement != candidate.has_crossmouse_entitlement
                || current.online_desktop_count != candidate.online_desktop_count
                || current.show_extensions_badge != candidate.show_extensions_badge
                || current.show_main_window_notice != candidate.show_main_window_notice
                || current.notice_kind != candidate.notice_kind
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

/// Automatically persists two state transitions observed from live services:
/// 1. `ever_enabled = true` whenever `com.crosspaste.mouse` is currently enabled.
/// 2. `main_window_notice_pending = true` whenever `online_desktop_count >= 2` while the
///    once-in-a-lifetime top notice is still eligible, so connecting a second PC while the Main
///    Window is hidden/minimized persists the pending notice until the user next opens it.
fn reconcile_persisted_triggers(
    state_manager: &StateManager,
    devices: &DevicesSnapshot,
    plugins: &PluginListSnapshot,
    session: &CloudSessionSnapshot,
    store_managed: bool,
    runtime_state: &mut PromoRuntimeState,
) -> AppState {
    let mut state = state_manager.current();
    let promo_state = state.crossmouse_promo.as_ref();

    let crossmouse_installed = is_crossmouse_installed(plugins);
    let crossmouse_bundled_disabled = is_crossmouse_bundled_disabled(plugins);
    let crossmouse_enabled_now = is_crossmouse_enabled(plugins);

    let effective_ever_enabled = promo_state.is_some_and(|p| p.ever_enabled)
        || runtime_state.ever_enabled
        || crossmouse_enabled_now;

    if crossmouse_enabled_now {
        let disk_already_recorded = promo_state.is_some_and(|p| {
            p.ever_enabled && p.main_window_notice_completed && !p.main_window_notice_pending
        });
        runtime_state.ever_enabled = true;
        runtime_state.main_window_notice_completed = true;
        runtime_state.main_window_notice_pending = false;
        if !disk_already_recorded {
            match state_manager.update(|s| {
                let promo = s.crossmouse_promo.get_or_insert_with(Default::default);
                promo.ever_enabled = true;
                promo.main_window_notice_completed = true;
                promo.main_window_notice_pending = false;
            }) {
                Ok(updated) => state = updated,
                Err(err) => {
                    tracing::warn!(
                        %err,
                        "Failed to persist CrossMouse ever_enabled from active plugin state"
                    );
                }
            }
        }
        return state;
    }

    let signed_in = matches!(session.state, CloudSessionState::SignedIn { .. });
    let has_entitlement =
        signed_in && has_crossmouse_entitlement(&session.entitlement.entitlements);
    let entitlements_known =
        !signed_in || session.entitlement.entitlements_known || has_entitlement;
    let online_desktop_count = online_desktop_device_count(devices);

    let promo_state = state.crossmouse_promo.as_ref();
    let effective_permanently_dismissed =
        promo_state.is_some_and(|p| p.permanently_dismissed) || runtime_state.permanently_dismissed;
    let effective_owned_dismissed = promo_state.is_some_and(|p| p.owned_prompt_dismissed)
        || runtime_state.owned_prompt_dismissed;
    let effective_notice_completed = promo_state.is_some_and(|p| p.main_window_notice_completed)
        || runtime_state.main_window_notice_completed;
    let effective_notice_pending = !effective_notice_completed
        && !effective_ever_enabled
        && (promo_state.is_some_and(|p| p.main_window_notice_pending)
            || runtime_state.main_window_notice_pending);

    let should_latch_pending = online_desktop_count >= CROSSMOUSE_PROMO_MIN_ONLINE_DESKTOPS
        && !effective_notice_pending
        && !effective_notice_completed
        && !effective_ever_enabled
        && (!crossmouse_installed || crossmouse_bundled_disabled)
        && !(store_managed && !crossmouse_bundled_disabled)
        && !(effective_permanently_dismissed && effective_owned_dismissed)
        && (!entitlements_known
            || if has_entitlement {
                !effective_owned_dismissed
            } else {
                !effective_permanently_dismissed
            });

    if should_latch_pending {
        runtime_state.main_window_notice_pending = true;
        match state_manager.update(|s| {
            let promo = s.crossmouse_promo.get_or_insert_with(Default::default);
            if !promo.main_window_notice_completed && !promo.ever_enabled {
                promo.main_window_notice_pending = true;
            }
        }) {
            Ok(updated) => state = updated,
            Err(err) => {
                tracing::warn!(
                    %err,
                    "Failed to persist CrossMouse pending Main Window notice; tracking in memory for this session"
                );
            }
        }
    }

    state
}

#[allow(clippy::too_many_arguments)]
fn build_snapshot(
    revision: u64,
    devices: &DevicesSnapshot,
    plugins: &PluginListSnapshot,
    session: &CloudSessionSnapshot,
    state: &AppState,
    runtime_state: PromoRuntimeState,
    store_managed: bool,
    locale: &str,
) -> CrossMousePromoSnapshot {
    let crossmouse_installed = is_crossmouse_installed(plugins);
    let crossmouse_bundled_disabled = is_crossmouse_bundled_disabled(plugins);
    let crossmouse_enabled_now = is_crossmouse_enabled(plugins);
    let signed_in = matches!(session.state, CloudSessionState::SignedIn { .. });
    let has_entitlement =
        signed_in && has_crossmouse_entitlement(&session.entitlement.entitlements);
    let entitlements_known =
        !signed_in || session.entitlement.entitlements_known || has_entitlement;
    let online_desktop_count = online_desktop_device_count(devices);
    let promo_state = state.crossmouse_promo.as_ref();

    let effective_permanently_dismissed =
        promo_state.is_some_and(|p| p.permanently_dismissed) || runtime_state.permanently_dismissed;
    let effective_owned_dismissed = promo_state.is_some_and(|p| p.owned_prompt_dismissed)
        || runtime_state.owned_prompt_dismissed;
    let effective_plugins_page_viewed =
        promo_state.is_some_and(|p| p.plugins_page_viewed) || runtime_state.plugins_page_viewed;
    let effective_ever_enabled = promo_state.is_some_and(|p| p.ever_enabled)
        || runtime_state.ever_enabled
        || crossmouse_enabled_now;
    let effective_notice_completed = promo_state.is_some_and(|p| p.main_window_notice_completed)
        || runtime_state.main_window_notice_completed
        || effective_ever_enabled;
    let effective_notice_pending = !effective_notice_completed
        && (promo_state.is_some_and(|p| p.main_window_notice_pending)
            || runtime_state.main_window_notice_pending);

    let decision = evaluate_crossmouse_promo(&CrossMousePromoInput {
        crossmouse_installed,
        crossmouse_bundled_disabled,
        crossmouse_ever_enabled: effective_ever_enabled,
        store_managed,
        has_crossmouse_entitlement: has_entitlement,
        entitlements_known,
        online_desktop_count,
        plugins_page_viewed: effective_plugins_page_viewed,
        main_window_notice_pending: effective_notice_pending,
        main_window_notice_completed: effective_notice_completed,
        permanently_dismissed: effective_permanently_dismissed,
        owned_prompt_dismissed: effective_owned_dismissed,
    });

    CrossMousePromoSnapshot {
        revision,
        crossmouse_installed,
        crossmouse_bundled: crossmouse_bundled_disabled,
        has_crossmouse_entitlement: has_entitlement,
        online_desktop_count,
        show_extensions_badge: decision.show_extensions_badge,
        show_main_window_notice: decision.show_main_window_notice,
        notice_kind: decision.notice_kind,
        devices_banner_kind: decision.devices_banner_kind,
        plugins_card_kind: decision.plugins_card_kind,
        install_url: crosspaste_crossmouse_url(locale),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::devices::{
        DeviceLanInfo, DeviceTransportChannel, DeviceUiModel, DeviceVersionRelation,
        LocalDeviceViewModel,
    };
    use crate::plugins::PluginItemViewModel;

    fn base_single_pc_input() -> CrossMousePromoInput {
        CrossMousePromoInput {
            crossmouse_installed: false,
            crossmouse_bundled_disabled: false,
            crossmouse_ever_enabled: false,
            store_managed: false,
            has_crossmouse_entitlement: false,
            entitlements_known: true,
            online_desktop_count: 1,
            plugins_page_viewed: false,
            main_window_notice_pending: false,
            main_window_notice_completed: false,
            permanently_dismissed: false,
            owned_prompt_dismissed: false,
        }
    }

    fn base_multi_pc_input() -> CrossMousePromoInput {
        CrossMousePromoInput {
            online_desktop_count: 2,
            ..base_single_pc_input()
        }
    }

    #[test]
    fn single_pc_shows_only_sidebar_badge_and_plugins_card_then_clears_badge_forever_on_view() {
        // Fresh single PC: red dot on Extensions/Plugins + silent Plugins card; zero notice & zero Devices banner.
        let single_pc = evaluate_crossmouse_promo(&base_single_pc_input());
        assert_eq!(
            single_pc,
            CrossMousePromoDecision {
                show_extensions_badge: true,
                show_main_window_notice: false,
                notice_kind: CrossMousePromoKind::None,
                devices_banner_kind: CrossMousePromoKind::None,
                plugins_card_kind: CrossMousePromoKind::TrialDiscovery,
            }
        );

        // Visiting Plugins page permanently clears the badge while keeping the silent Plugins card.
        let viewed = evaluate_crossmouse_promo(&CrossMousePromoInput {
            plugins_page_viewed: true,
            ..base_single_pc_input()
        });
        assert_eq!(
            viewed,
            CrossMousePromoDecision {
                show_extensions_badge: false,
                show_main_window_notice: false,
                notice_kind: CrossMousePromoKind::None,
                devices_banner_kind: CrossMousePromoKind::None,
                plugins_card_kind: CrossMousePromoKind::TrialDiscovery,
            }
        );
    }

    #[test]
    fn multi_pc_triggers_top_notice_immediately_and_persists_pending_when_hidden() {
        // Connecting a 2nd desktop immediately triggers the top notice (no 24h cooldown) and Devices banner.
        let multi_pc = evaluate_crossmouse_promo(&base_multi_pc_input());
        assert_eq!(
            multi_pc,
            CrossMousePromoDecision {
                show_extensions_badge: true,
                show_main_window_notice: true,
                notice_kind: CrossMousePromoKind::TrialDiscovery,
                devices_banner_kind: CrossMousePromoKind::TrialDiscovery,
                plugins_card_kind: CrossMousePromoKind::TrialDiscovery,
            }
        );

        // Pending notice latched while Main Window was hidden still displays on next open even if
        // the 2nd desktop went offline in the meantime.
        let pending_reopen = evaluate_crossmouse_promo(&CrossMousePromoInput {
            online_desktop_count: 1,
            main_window_notice_pending: true,
            ..base_single_pc_input()
        });
        assert!(pending_reopen.show_main_window_notice);
        assert_eq!(
            pending_reopen.notice_kind,
            CrossMousePromoKind::TrialDiscovery
        );
        assert_eq!(
            pending_reopen.devices_banner_kind,
            CrossMousePromoKind::None
        );

        // Clicking primary CTA completes the notice permanently (never pops up again) and clears badge.
        let cta_completed = evaluate_crossmouse_promo(&CrossMousePromoInput {
            main_window_notice_completed: true,
            plugins_page_viewed: true,
            ..base_multi_pc_input()
        });
        assert!(!cta_completed.show_extensions_badge);
        assert!(!cta_completed.show_main_window_notice);
        assert_eq!(cta_completed.notice_kind, CrossMousePromoKind::None);
        assert_eq!(
            cta_completed.devices_banner_kind,
            CrossMousePromoKind::TrialDiscovery
        );
        assert_eq!(
            cta_completed.plugins_card_kind,
            CrossMousePromoKind::TrialDiscovery
        );

        // Clicking `×` on top notice permanently silences notice, Devices banner, and sidebar badge
        // while keeping only the silent Plugins card.
        let dismissed = evaluate_crossmouse_promo(&CrossMousePromoInput {
            permanently_dismissed: true,
            main_window_notice_completed: true,
            ..base_multi_pc_input()
        });
        assert_eq!(
            dismissed,
            CrossMousePromoDecision {
                show_extensions_badge: false,
                show_main_window_notice: false,
                notice_kind: CrossMousePromoKind::None,
                devices_banner_kind: CrossMousePromoKind::None,
                plugins_card_kind: CrossMousePromoKind::TrialDiscovery,
            }
        );
    }

    #[test]
    fn ever_enabled_and_manually_disabled_silences_all_proactive_surfaces() {
        // Bundled CrossMouse enabled once and then turned off manually -> silent except Plugins card.
        let disabled_after_use = evaluate_crossmouse_promo(&CrossMousePromoInput {
            crossmouse_installed: true,
            crossmouse_bundled_disabled: true,
            crossmouse_ever_enabled: true,
            online_desktop_count: 2,
            main_window_notice_pending: true,
            ..base_multi_pc_input()
        });
        assert_eq!(
            disabled_after_use,
            CrossMousePromoDecision {
                show_extensions_badge: false,
                show_main_window_notice: false,
                notice_kind: CrossMousePromoKind::None,
                devices_banner_kind: CrossMousePromoKind::None,
                plugins_card_kind: CrossMousePromoKind::TrialDiscovery,
            }
        );

        // Currently installed (and not bundled-disabled) hides everything.
        let active = evaluate_crossmouse_promo(&CrossMousePromoInput {
            crossmouse_installed: true,
            crossmouse_bundled_disabled: false,
            ..base_multi_pc_input()
        });
        assert_eq!(
            active,
            CrossMousePromoDecision {
                show_extensions_badge: false,
                show_main_window_notice: false,
                notice_kind: CrossMousePromoKind::None,
                devices_banner_kind: CrossMousePromoKind::None,
                plugins_card_kind: CrossMousePromoKind::None,
            }
        );
    }

    #[test]
    fn owned_entitlement_shows_utility_prompts_and_unhydrated_stays_suppressed() {
        // Signed-in buyer on single PC who previously dismissed trial promo: zero popup and
        // permanently cleared discovery badge, while dismissible OwnedInstall utility prompt on
        // Devices + Plugins card remains independent and never shows TrialDiscovery.
        let owned_single = evaluate_crossmouse_promo(&CrossMousePromoInput {
            has_crossmouse_entitlement: true,
            permanently_dismissed: true,
            ..base_single_pc_input()
        });
        assert_eq!(
            owned_single,
            CrossMousePromoDecision {
                show_extensions_badge: false,
                show_main_window_notice: false,
                notice_kind: CrossMousePromoKind::None,
                devices_banner_kind: CrossMousePromoKind::OwnedInstall,
                plugins_card_kind: CrossMousePromoKind::OwnedInstall,
            }
        );

        // Signed-in buyer on multi-PC: top notice uses OwnedInstall utility copy (never trial).
        let owned_multi = evaluate_crossmouse_promo(&CrossMousePromoInput {
            has_crossmouse_entitlement: true,
            ..base_multi_pc_input()
        });
        assert_eq!(
            owned_multi,
            CrossMousePromoDecision {
                show_extensions_badge: true,
                show_main_window_notice: true,
                notice_kind: CrossMousePromoKind::OwnedInstall,
                devices_banner_kind: CrossMousePromoKind::OwnedInstall,
                plugins_card_kind: CrossMousePromoKind::OwnedInstall,
            }
        );

        // Dismissing owned prompt hides top notice, Devices banner, and sidebar badge; Plugins card remains.
        let owned_dismissed = evaluate_crossmouse_promo(&CrossMousePromoInput {
            has_crossmouse_entitlement: true,
            owned_prompt_dismissed: true,
            main_window_notice_completed: true,
            ..base_multi_pc_input()
        });
        assert_eq!(
            owned_dismissed,
            CrossMousePromoDecision {
                show_extensions_badge: false,
                show_main_window_notice: false,
                notice_kind: CrossMousePromoKind::None,
                devices_banner_kind: CrossMousePromoKind::None,
                plugins_card_kind: CrossMousePromoKind::OwnedInstall,
            }
        );

        // Signed-in user whose entitlements have not hydrated (`entitlements_known == false`)
        // stays completely suppressed (zero badge, zero notice, zero banner, zero Plugins trial card).
        let unhydrated = evaluate_crossmouse_promo(&CrossMousePromoInput {
            entitlements_known: false,
            ..base_multi_pc_input()
        });
        assert_eq!(
            unhydrated,
            CrossMousePromoDecision {
                show_extensions_badge: false,
                show_main_window_notice: false,
                notice_kind: CrossMousePromoKind::None,
                devices_banner_kind: CrossMousePromoKind::None,
                plugins_card_kind: CrossMousePromoKind::None,
            }
        );
    }

    #[test]
    fn store_managed_without_bundled_artifact_is_completely_silent() {
        let store_no_bundle = evaluate_crossmouse_promo(&CrossMousePromoInput {
            store_managed: true,
            crossmouse_bundled_disabled: false,
            ..base_multi_pc_input()
        });
        assert_eq!(
            store_no_bundle,
            CrossMousePromoDecision {
                show_extensions_badge: false,
                show_main_window_notice: false,
                notice_kind: CrossMousePromoKind::None,
                devices_banner_kind: CrossMousePromoKind::None,
                plugins_card_kind: CrossMousePromoKind::None,
            }
        );

        // Store-managed WITH a bundled disabled artifact still enables zero-download discovery.
        let store_with_bundle = evaluate_crossmouse_promo(&CrossMousePromoInput {
            store_managed: true,
            crossmouse_installed: true,
            crossmouse_bundled_disabled: true,
            ..base_multi_pc_input()
        });
        assert!(store_with_bundle.show_extensions_badge);
        assert!(store_with_bundle.show_main_window_notice);
        assert_eq!(
            store_with_bundle.notice_kind,
            CrossMousePromoKind::TrialDiscovery
        );
        assert_eq!(
            store_with_bundle.devices_banner_kind,
            CrossMousePromoKind::TrialDiscovery
        );
        assert_eq!(
            store_with_bundle.plugins_card_kind,
            CrossMousePromoKind::TrialDiscovery
        );
    }

    #[test]
    fn entitlement_and_url_helpers_handle_edge_cases() {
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
        let make_peer = |id: &str, kind: DevicePlatformKind, state: DeviceConnectState| {
            let lan_online = state == DeviceConnectState::Connected;
            DeviceUiModel {
                app_instance_id: id.to_owned(),
                device_id: id.to_owned(),
                device_name: id.to_owned(),
                note_name: None,
                display_name: id.to_owned(),
                platform_kind: kind,
                platform_display_name: "Desktop".to_owned(),
                platform_version: "1".to_owned(),
                arch: "arm64".to_owned(),
                channel: DeviceTransportChannel::Lan,
                online: lan_online,
                lan_online,
                cloud_online: false,
                allow_send: true,
                allow_receive: true,
                lan: Some(DeviceLanInfo {
                    user_name: "u".to_owned(),
                    app_version: "3.0.0".to_owned(),
                    connect_host_address: None,
                    port: 13129,
                    connect_state: state,
                    allow_send: true,
                    allow_receive: true,
                    version_relation: DeviceVersionRelation::EqualTo,
                    is_legacy_transport: false,
                }),
                cloud: None,
            }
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
                enabled: true,
                toggleable: true,
                runnable: false,
                service_status: None,
                has_settings_ui: false,
                can_restart: false,
            }],
        };
        assert!(is_crossmouse_installed(&plugins));
        assert!(is_crossmouse_enabled(&plugins));
        assert!(!is_crossmouse_bundled_disabled(&plugins));
    }

    #[test]
    fn reconcile_persisted_triggers_latches_pending_notice_and_records_ever_enabled() {
        use crosspaste_app::account::{CloudEntitlement, CloudSessionSnapshot};

        let dir = tempfile::tempdir().unwrap();
        let state_manager = StateManager::for_user_dir(dir.path(), AppState::default());

        let make_peer = |id: &str, state: DeviceConnectState| {
            let lan_online = state == DeviceConnectState::Connected;
            DeviceUiModel {
                app_instance_id: id.to_owned(),
                device_id: id.to_owned(),
                device_name: id.to_owned(),
                note_name: None,
                display_name: id.to_owned(),
                platform_kind: DevicePlatformKind::Windows,
                platform_display_name: "Windows".to_owned(),
                platform_version: "11".to_owned(),
                arch: "x86_64".to_owned(),
                channel: DeviceTransportChannel::Lan,
                online: lan_online,
                lan_online,
                cloud_online: false,
                allow_send: true,
                allow_receive: true,
                lan: Some(DeviceLanInfo {
                    user_name: "u".to_owned(),
                    app_version: "3.0.0".to_owned(),
                    connect_host_address: None,
                    port: 13129,
                    connect_state: state,
                    allow_send: true,
                    allow_receive: true,
                    version_relation: DeviceVersionRelation::EqualTo,
                    is_legacy_transport: false,
                }),
                cloud: None,
            }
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
        let single_desktop = DevicesSnapshot {
            online_devices: Vec::new(),
            ..two_desktops.clone()
        };
        let no_plugins = PluginListSnapshot {
            revision: 1,
            plugins_directory: "/tmp/plugins".to_owned(),
            plugins: Vec::new(),
        };
        let signed_out = CloudSessionSnapshot {
            state: CloudSessionState::SignedOut,
            entitlement: CloudEntitlement::default(),
            removed_from_account: false,
        };

        // Connecting a 2nd PC persists `main_window_notice_pending = true` so hidden Main Window
        // will still surface the notice on next open even after the peer disconnects.
        let mut rt = PromoRuntimeState::default();
        let after_connect = reconcile_persisted_triggers(
            &state_manager,
            &two_desktops,
            &no_plugins,
            &signed_out,
            false,
            &mut rt,
        );
        assert!(
            after_connect
                .crossmouse_promo
                .as_ref()
                .is_some_and(|p| p.main_window_notice_pending)
        );
        let snap_after_disconnect = build_snapshot(
            2,
            &single_desktop,
            &no_plugins,
            &signed_out,
            &after_connect,
            PromoRuntimeState::default(),
            false,
            "en",
        );
        assert!(snap_after_disconnect.show_main_window_notice);
        assert_eq!(
            snap_after_disconnect.notice_kind,
            CrossMousePromoKind::TrialDiscovery
        );

        // Enabling bundled CrossMouse persists `ever_enabled = true` and clears pending notice;
        // manually disabling it afterwards keeps badge, banner, and notice permanently silent.
        let bundled_enabled = PluginListSnapshot {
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
                status_text: String::new(),
                has_error_status: false,
                paste_types: Vec::new(),
                supported_kinds: Vec::new(),
                hosts: Vec::new(),
                capabilities: Vec::new(),
                capability_labels: Vec::new(),
                license_notice: None,
                actions: Vec::new(),
                enabled: true,
                toggleable: true,
                runnable: false,
                service_status: None,
                has_settings_ui: false,
                can_restart: false,
            }],
        };
        let after_enable = reconcile_persisted_triggers(
            &state_manager,
            &two_desktops,
            &bundled_enabled,
            &signed_out,
            false,
            &mut rt,
        );
        let promo_persisted = after_enable.crossmouse_promo.as_ref().unwrap();
        assert!(promo_persisted.ever_enabled);
        assert!(promo_persisted.main_window_notice_completed);
        assert!(!promo_persisted.main_window_notice_pending);

        let mut bundled_disabled = bundled_enabled;
        bundled_disabled.plugins[0].enabled = false;
        let after_manual_disable = build_snapshot(
            3,
            &two_desktops,
            &bundled_disabled,
            &signed_out,
            &after_enable,
            PromoRuntimeState::default(),
            false,
            "en",
        );
        assert!(!after_manual_disable.show_extensions_badge);
        assert!(!after_manual_disable.show_main_window_notice);
        assert_eq!(after_manual_disable.notice_kind, CrossMousePromoKind::None);
        assert_eq!(
            after_manual_disable.devices_banner_kind,
            CrossMousePromoKind::None
        );
        assert_eq!(
            after_manual_disable.plugins_card_kind,
            CrossMousePromoKind::TrialDiscovery
        );
    }

    #[test]
    fn build_snapshot_suppresses_unknown_signed_in_entitlements_and_honors_in_memory_runtime_state()
    {
        use crosspaste_app::account::{CloudEntitlement, CloudSessionSnapshot, SignInProvider};

        let make_peer = |id: &str, state: DeviceConnectState| {
            let lan_online = state == DeviceConnectState::Connected;
            DeviceUiModel {
                app_instance_id: id.to_owned(),
                device_id: id.to_owned(),
                device_name: id.to_owned(),
                note_name: None,
                display_name: id.to_owned(),
                platform_kind: DevicePlatformKind::Windows,
                platform_display_name: "Windows".to_owned(),
                platform_version: "11".to_owned(),
                arch: "x86_64".to_owned(),
                channel: DeviceTransportChannel::Lan,
                online: lan_online,
                lan_online,
                cloud_online: false,
                allow_send: true,
                allow_receive: true,
                lan: Some(DeviceLanInfo {
                    user_name: "u".to_owned(),
                    app_version: "3.0.0".to_owned(),
                    connect_host_address: None,
                    port: 13129,
                    connect_state: state,
                    allow_send: true,
                    allow_receive: true,
                    version_relation: DeviceVersionRelation::EqualTo,
                    is_legacy_transport: false,
                }),
                cloud: None,
            }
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
        // must suppress all discovery surfaces and badges.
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
            false,
            "en",
        );
        assert!(!suppressed.show_extensions_badge);
        assert!(!suppressed.show_main_window_notice);
        assert_eq!(suppressed.notice_kind, CrossMousePromoKind::None);
        assert_eq!(suppressed.devices_banner_kind, CrossMousePromoKind::None);
        assert_eq!(suppressed.plugins_card_kind, CrossMousePromoKind::None);

        // Once hydrated as confirmed non-buyer, top notice and Devices banner become eligible immediately.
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
            false,
            "en",
        );
        assert!(eligible.show_extensions_badge);
        assert!(eligible.show_main_window_notice);
        assert_eq!(eligible.notice_kind, CrossMousePromoKind::TrialDiscovery);
        assert_eq!(
            eligible.devices_banner_kind,
            CrossMousePromoKind::TrialDiscovery
        );

        // In-memory runtime dismissal suppresses notice, Devices banner, and badge even if disk write failed.
        let dismissed_in_memory = build_snapshot(
            3,
            &two_desktops,
            &no_plugins,
            &hydrated_non_buyer,
            &AppState::default(),
            PromoRuntimeState {
                permanently_dismissed: true,
                main_window_notice_completed: true,
                ..Default::default()
            },
            false,
            "en",
        );
        assert!(!dismissed_in_memory.show_extensions_badge);
        assert!(!dismissed_in_memory.show_main_window_notice);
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
                main_window_notice_completed: true,
                ..Default::default()
            },
            false,
            "en",
        );
        assert!(!owned_dismissed_in_memory.show_extensions_badge);
        assert!(!owned_dismissed_in_memory.show_main_window_notice);
        assert_eq!(
            owned_dismissed_in_memory.devices_banner_kind,
            CrossMousePromoKind::None
        );
        assert_eq!(
            owned_dismissed_in_memory.plugins_card_kind,
            CrossMousePromoKind::OwnedInstall
        );
    }

    #[test]
    fn dismissed_or_completed_badge_never_reappears_when_switching_account_entitlements() {
        // 1. User dismissed the trial top notice without ever visiting the Plugins page,
        //    then signs into an account carrying CrossMouse entitlement.
        //    Badge must remain permanently cleared, while the owned Devices utility banner
        //    retains its independent owned_prompt_dismissed rule.
        let mut after_trial_dismiss_then_owned = base_single_pc_input();
        after_trial_dismiss_then_owned.permanently_dismissed = true;
        after_trial_dismiss_then_owned.main_window_notice_completed = true;
        after_trial_dismiss_then_owned.has_crossmouse_entitlement = true;
        after_trial_dismiss_then_owned.owned_prompt_dismissed = false;
        let decision = evaluate_crossmouse_promo(&after_trial_dismiss_then_owned);
        assert!(!decision.show_extensions_badge);
        assert!(!decision.show_main_window_notice);
        assert_eq!(
            decision.devices_banner_kind,
            CrossMousePromoKind::OwnedInstall
        );

        // 2. Owned user dismissed their Devices banner (or owned notice) without visiting the
        //    Plugins page, then signs out. Badge must still stay permanently cleared.
        let mut after_owned_dismiss_then_signed_out = base_single_pc_input();
        after_owned_dismiss_then_signed_out.has_crossmouse_entitlement = false;
        after_owned_dismiss_then_signed_out.owned_prompt_dismissed = true;
        after_owned_dismiss_then_signed_out.permanently_dismissed = false;
        let decision = evaluate_crossmouse_promo(&after_owned_dismiss_then_signed_out);
        assert!(!decision.show_extensions_badge);

        // 3. User clicked CTA on top notice (main_window_notice_completed = true) without
        //    recording plugins_page_viewed: badge stays cleared regardless of entitlement.
        let mut after_notice_cta_only = base_single_pc_input();
        after_notice_cta_only.main_window_notice_completed = true;
        assert!(!evaluate_crossmouse_promo(&after_notice_cta_only).show_extensions_badge);
        after_notice_cta_only.has_crossmouse_entitlement = true;
        assert!(!evaluate_crossmouse_promo(&after_notice_cta_only).show_extensions_badge);
    }
}
