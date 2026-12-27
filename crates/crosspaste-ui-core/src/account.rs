//! Shared desktop account presentation logic, view models, and reactive [`AccountService`].
//!
//! Sinks all pure email/code validation, avatar initial derivation, platform/plan formatting,
//! error-key mapping, and page-scoped refresh/permission caching into `crosspaste-ui-core` so
//! macOS, Windows, and Linux shells remain strictly isomorphic.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crosspaste_app::account::{
    CloudAccount, CloudDeviceList, CloudFailure, CloudPlan, CloudResult, CloudSession,
    CloudSessionSnapshot, CloudSessionState, MAX_DEVICES, is_valid_email, is_valid_email_code,
    normalize_email, sanitize_email_code,
};
use crosspaste_core::file_utils::format_bytes;
use tokio::runtime::Handle;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::devices::DevicePlatformKind;
use crate::i18n::LocalizationService;
use crate::notifications::{
    DEFAULT_NOTIFICATION_DURATION_MS, NotificationMessageType, NotificationService,
};
use crate::subscription::{dispatch_listener_blocking, wait_cancelled};

pub const ACCOUNT_EMAIL_CODE_LENGTH: u32 = 6;
pub const ACCOUNT_MAX_DEVICES: u32 = MAX_DEVICES;

/// Effective cloud entitlement plan mirrored across FFI and native shells.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum AccountCloudPlan {
    #[default]
    None,
    CloudMonthly,
    CloudYearly,
    CloudLifetime,
}

impl From<CloudPlan> for AccountCloudPlan {
    fn from(plan: CloudPlan) -> Self {
        match plan {
            CloudPlan::None => Self::None,
            CloudPlan::CloudMonthly => Self::CloudMonthly,
            CloudPlan::CloudYearly => Self::CloudYearly,
            CloudPlan::CloudLifetime => Self::CloudLifetime,
        }
    }
}

/// One sign-in identity attached to the signed-in account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountIdentityViewModel {
    pub provider: String,
    pub email: Option<String>,
}

/// One active device signed in to the account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountDeviceViewModel {
    pub device_id: String,
    pub name: String,
    pub platform: String,
    pub platform_display_name: String,
    pub platform_kind: DevicePlatformKind,
    pub is_current: bool,
    pub is_owner: bool,
    pub can_remove: bool,
}

/// Revisioned, watch-coalesced snapshot consumed by `AccountStore` on macOS, Windows, and Linux.
#[derive(Debug, Clone, PartialEq)]
pub struct AccountSnapshot {
    pub revision: u64,
    pub signed_in: bool,
    pub account_id: Option<String>,
    pub provider: Option<String>,
    pub email: Option<String>,
    pub avatar_initial: Option<String>,
    pub plan: AccountCloudPlan,
    pub plan_i18n_key: String,
    pub entitlements: Vec<String>,
    pub entitlement_ends_at_date: Option<String>,
    pub used_bytes: i64,
    pub quota_storage_bytes: i64,
    pub storage_usage_label: Option<String>,
    pub storage_usage_ratio: f64,
    pub removed_from_account: bool,
    pub identities: Vec<AccountIdentityViewModel>,
    pub can_delete_account: bool,
    pub devices: Vec<AccountDeviceViewModel>,
    pub max_devices: u32,
    pub can_manage_devices: bool,
    pub refreshing: bool,
    pub refresh_failed: bool,
}

impl Default for AccountSnapshot {
    fn default() -> Self {
        Self {
            revision: 0,
            signed_in: false,
            account_id: None,
            provider: None,
            email: None,
            avatar_initial: None,
            plan: AccountCloudPlan::None,
            plan_i18n_key: account_plan_i18n_key(AccountCloudPlan::None).to_owned(),
            entitlements: Vec::new(),
            entitlement_ends_at_date: None,
            used_bytes: 0,
            quota_storage_bytes: 0,
            storage_usage_label: None,
            storage_usage_ratio: 0.0,
            removed_from_account: false,
            identities: Vec::new(),
            can_delete_account: false,
            devices: Vec::new(),
            max_devices: ACCOUNT_MAX_DEVICES,
            can_manage_devices: true,
            refreshing: false,
            refresh_failed: false,
        }
    }
}

/// Result of requesting a 6-digit email verification code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmailCodeStartOutcome {
    pub challenge_id: Option<String>,
    pub retry_after_seconds: u32,
    pub error_message: Option<String>,
}

/// Result of verifying an email code, removing a device, or deleting the account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountActionOutcome {
    pub ok: bool,
    pub stale: bool,
    pub error_message: Option<String>,
}

/// Listener notified whenever [`AccountSnapshot`] changes.
pub trait AccountListener: Send + Sync + 'static {
    fn on_account_changed(&self, snapshot: AccountSnapshot);
}

/// Cancellation handle returned by [`AccountService::subscribe`].
pub struct AccountSubscriptionHandle {
    cancelled: Arc<AtomicBool>,
    cancel_tx: watch::Sender<bool>,
    task: Mutex<Option<JoinHandle<()>>>,
}

impl AccountSubscriptionHandle {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        let _ = self.cancel_tx.send(true);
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

impl Drop for AccountSubscriptionHandle {
    fn drop(&mut self) {
        self.cancel();
    }
}

// MARK: - Pure Presentation Helpers (L1)

pub fn account_normalize_email(raw: &str) -> String {
    normalize_email(raw)
}

pub fn account_is_valid_email(raw: &str) -> bool {
    is_valid_email(raw)
}

pub fn account_sanitize_email_code(raw: &str) -> String {
    sanitize_email_code(raw)
}

pub fn account_is_valid_email_code(code: &str) -> bool {
    is_valid_email_code(code)
}

/// Returns the uppercased first visible character of `email` for the toolbar circular avatar.
pub fn account_avatar_initial(email: Option<&str>) -> Option<String> {
    let ch = email?.trim().chars().next()?;
    let upper: String = ch.to_uppercase().collect();
    (!upper.is_empty()).then_some(upper)
}

pub fn account_platform_display_name(platform: &str) -> String {
    match platform.trim().to_ascii_lowercase().as_str() {
        "ios" => "iOS".to_owned(),
        "android" => "Android".to_owned(),
        "macos" => "macOS".to_owned(),
        "windows" => "Windows".to_owned(),
        "linux" => "Linux".to_owned(),
        "extension" => "Extension".to_owned(),
        _ => platform.to_owned(),
    }
}

pub fn account_platform_icon_kind(platform: &str) -> DevicePlatformKind {
    match platform.trim().to_ascii_lowercase().as_str() {
        "macos" => DevicePlatformKind::Macos,
        "windows" => DevicePlatformKind::Windows,
        "linux" => DevicePlatformKind::Linux,
        "ios" => DevicePlatformKind::Iphone,
        "android" => DevicePlatformKind::Android,
        "extension" => DevicePlatformKind::ChromeExtension,
        _ => DevicePlatformKind::Unknown,
    }
}

pub fn account_plan_i18n_key(plan: AccountCloudPlan) -> &'static str {
    match plan {
        AccountCloudPlan::None => "account_plan_free",
        AccountCloudPlan::CloudMonthly => "account_plan_cloud_monthly",
        AccountCloudPlan::CloudYearly => "account_plan_cloud_yearly",
        AccountCloudPlan::CloudLifetime => "account_plan_cloud_lifetime",
    }
}

pub fn account_format_storage_usage(used_bytes: i64, quota_storage_bytes: i64) -> Option<String> {
    if quota_storage_bytes <= 0 {
        return None;
    }
    Some(format!(
        "{} / {}",
        format_bytes(used_bytes.max(0)),
        format_bytes(quota_storage_bytes)
    ))
}

/// Formats a Unix epoch timestamp (seconds) as UTC `YYYY-MM-DD` using civil-date arithmetic.
pub fn account_format_date_utc(epoch_seconds: i64) -> String {
    let days = epoch_seconds.div_euclid(86_400);
    // Howard Hinnant's civil-from-days algorithm (exact proleptic Gregorian calendar).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
    let year = y + i64::from(m <= 2);
    format!("{year:04}-{m:02}-{d:02}")
}

fn start_failure_i18n_key(failure: &CloudFailure) -> &'static str {
    if failure.is_network_error() {
        "account_network_error"
    } else if failure.is_invalid_request() {
        "account_email_invalid"
    } else if failure.is_rate_limited() {
        "account_email_rate_limited"
    } else {
        "account_email_send_failed"
    }
}

fn verify_failure_i18n_key(failure: &CloudFailure) -> &'static str {
    if failure.is_session_persist_failed() {
        "account_sign_in_save_failed"
    } else if failure.is_network_error() {
        "account_network_error"
    } else if failure.is_unauthorized() {
        "account_email_code_invalid"
    } else if failure.is_rate_limited() {
        "account_email_rate_limited"
    } else {
        "account_sign_in_failed"
    }
}

fn action_failure_i18n_key(failure: &CloudFailure, default_key: &'static str) -> &'static str {
    if failure.is_network_error() {
        "account_network_error"
    } else if failure.is_owner_action_forbidden() {
        "account_device_manage_owner_only"
    } else {
        default_key
    }
}

// MARK: - AccountService

#[derive(Default)]
struct FetchedAccountCache {
    account_id: String,
    identities: Vec<AccountIdentityViewModel>,
    can_delete_account: bool,
}

#[derive(Default)]
struct FetchedDevicesCache {
    account_id: String,
    devices: Vec<AccountDeviceViewModel>,
    max_devices: u32,
    can_manage_devices: bool,
}

#[derive(Default)]
struct PageState {
    fetched_account: Option<FetchedAccountCache>,
    fetched_devices: Option<FetchedDevicesCache>,
    refreshing: bool,
    refresh_failed_account_id: Option<String>,
}

/// Long-lived presentation service coordinating [`CloudSession`] with page-scoped account &
/// device queries, revisioned snapshot publishing, and localized action outcomes.
pub struct AccountService {
    cloud_session: Arc<CloudSession>,
    localization: Arc<LocalizationService>,
    notifications: Arc<NotificationService>,
    runtime: Handle,
    host_cancel_tx: watch::Sender<bool>,
    revision: AtomicU64,
    refresh_generation: AtomicU64,
    devices_mutation_epoch: AtomicU64,
    page_state: Mutex<PageState>,
    snapshot_tx: watch::Sender<AccountSnapshot>,
    watcher_task: Mutex<Option<JoinHandle<()>>>,
}

impl AccountService {
    pub fn new(
        cloud_session: Arc<CloudSession>,
        localization: Arc<LocalizationService>,
        notifications: Arc<NotificationService>,
        runtime: Handle,
    ) -> Arc<Self> {
        let initial_session = cloud_session.current_snapshot();
        let initial_snapshot = build_snapshot(1, &initial_session, &PageState::default());
        let (snapshot_tx, _) = watch::channel(initial_snapshot);
        let (host_cancel_tx, _) = watch::channel(false);

        let service = Arc::new(Self {
            cloud_session: cloud_session.clone(),
            localization,
            notifications,
            runtime: runtime.clone(),
            host_cancel_tx,
            revision: AtomicU64::new(1),
            refresh_generation: AtomicU64::new(0),
            devices_mutation_epoch: AtomicU64::new(0),
            page_state: Mutex::new(PageState::default()),
            snapshot_tx,
            watcher_task: Mutex::new(None),
        });

        let weak_service = Arc::downgrade(&service);
        let mut session_rx = cloud_session.subscribe();
        let mut cancel_rx = service.host_cancel_tx.subscribe();
        let handle = runtime.spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    _ = wait_cancelled(&mut cancel_rx) => break,
                    changed = session_rx.changed() => {
                        if changed.is_err() {
                            break;
                        }
                        let Some(svc) = weak_service.upgrade() else {
                            break;
                        };
                        let session_snap = session_rx.borrow_and_update().clone();
                        svc.on_session_snapshot_changed(&session_snap);
                    }
                }
            }
        });
        *service
            .watcher_task
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(handle);

        service
    }

    pub fn current_snapshot(&self) -> AccountSnapshot {
        self.snapshot_tx.borrow().clone()
    }

    pub fn subscribe(&self, listener: Arc<dyn AccountListener>) -> AccountSubscriptionHandle {
        let cancelled = Arc::new(AtomicBool::new(false));
        let (cancel_tx, mut cancel_rx) = watch::channel(false);
        let mut host_cancel_rx = self.host_cancel_tx.subscribe();
        let mut rx = self.snapshot_tx.subscribe();
        let cancelled_for_task = Arc::clone(&cancelled);

        let task = self.runtime.spawn(async move {
            let initial = rx.borrow_and_update().clone();
            if !dispatch_listener_blocking(
                &listener,
                &cancelled_for_task,
                &mut cancel_rx,
                &mut host_cancel_rx,
                move |l| l.on_account_changed(initial),
            )
            .await
            {
                return;
            }

            loop {
                tokio::select! {
                    biased;
                    _ = wait_cancelled(&mut cancel_rx) => break,
                    _ = wait_cancelled(&mut host_cancel_rx) => {
                        cancelled_for_task.store(true, Ordering::SeqCst);
                        break;
                    }
                    changed = rx.changed() => {
                        if changed.is_err() {
                            break;
                        }
                        let next = rx.borrow_and_update().clone();
                        if !dispatch_listener_blocking(
                            &listener,
                            &cancelled_for_task,
                            &mut cancel_rx,
                            &mut host_cancel_rx,
                            move |l| l.on_account_changed(next),
                        )
                        .await
                        {
                            break;
                        }
                    }
                }
            }
        });

        AccountSubscriptionHandle {
            cancelled,
            cancel_tx,
            task: Mutex::new(Some(task)),
        }
    }

    pub fn start_email_code(&self, email: &str) -> EmailCodeStartOutcome {
        let normalized = normalize_email(email);
        if !is_valid_email(&normalized) {
            return EmailCodeStartOutcome {
                challenge_id: None,
                retry_after_seconds: 0,
                error_message: Some(self.localization.translate("account_email_invalid", &[])),
            };
        }
        let session = Arc::clone(&self.cloud_session);
        let result = self
            .runtime
            .block_on(async move { session.start_email_code(&normalized).await });
        match result {
            CloudResult::Ok(resp) => EmailCodeStartOutcome {
                challenge_id: Some(resp.challenge_id),
                retry_after_seconds: resp.retry_after_seconds.max(1),
                error_message: None,
            },
            CloudResult::Failed(failure) => EmailCodeStartOutcome {
                challenge_id: None,
                retry_after_seconds: failure.retry_after_seconds.map(|s| s.max(1)).unwrap_or(0),
                error_message: Some(
                    self.localization
                        .translate(start_failure_i18n_key(&failure), &[]),
                ),
            },
            CloudResult::SignedOut { .. } | CloudResult::ClockSkew { .. } => {
                EmailCodeStartOutcome {
                    challenge_id: None,
                    retry_after_seconds: 0,
                    error_message: Some(
                        self.localization
                            .translate("account_email_send_failed", &[]),
                    ),
                }
            }
        }
    }

    pub fn begin_sign_in_attempt(&self) -> u64 {
        self.cloud_session.begin_sign_in_attempt()
    }

    pub fn verify_email_code(
        &self,
        email: &str,
        challenge_id: &str,
        code: &str,
        attempt: u64,
    ) -> AccountActionOutcome {
        let session = Arc::clone(&self.cloud_session);
        let email = email.to_owned();
        let challenge_id = challenge_id.to_owned();
        let code = code.to_owned();
        let result = self.runtime.block_on(async move {
            session
                .verify_email_code_with_attempt(attempt, &email, &challenge_id, &code)
                .await
        });
        match result {
            CloudResult::Ok(()) => AccountActionOutcome {
                ok: true,
                stale: false,
                error_message: None,
            },
            CloudResult::Failed(ref failure) if failure.is_stale_sign_in() => {
                AccountActionOutcome {
                    ok: false,
                    stale: true,
                    error_message: None,
                }
            }
            CloudResult::Failed(ref failure) => AccountActionOutcome {
                ok: false,
                stale: false,
                error_message: Some(
                    self.localization
                        .translate(verify_failure_i18n_key(failure), &[]),
                ),
            },
            CloudResult::SignedOut { .. } | CloudResult::ClockSkew { .. } => AccountActionOutcome {
                ok: false,
                stale: false,
                error_message: Some(self.localization.translate("account_sign_in_failed", &[])),
            },
        }
    }

    pub fn cancel_pending_sign_in(&self) {
        self.cloud_session.cancel_pending_sign_in();
    }

    /// Clears page-scoped identities, devices, and permission caches (called when opening or
    /// leaving the Account page so stale permissions are never shown).
    pub fn reset_account_page_state(&self) {
        self.refresh_generation.fetch_add(1, Ordering::AcqRel);
        {
            let mut page = self
                .page_state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            page.fetched_account = None;
            page.fetched_devices = None;
            page.refresh_failed_account_id = None;
            page.refreshing = false;
        }
        self.publish_current();
    }

    /// Re-fetches `/v1/account` and `/v1/devices` in parallel for the signed-in account, stripping
    /// cached destructive permissions while the refresh is in flight.
    pub fn refresh_account_page(self: &Arc<Self>) {
        let session_snap = self.cloud_session.current_snapshot();
        let CloudSessionState::SignedIn { account_id, .. } = session_snap.state else {
            return;
        };
        let generation = self.refresh_generation.fetch_add(1, Ordering::AcqRel) + 1;
        let start_devices_epoch = self.devices_mutation_epoch.load(Ordering::Acquire);

        {
            let mut page = self
                .page_state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(ref mut acc) = page.fetched_account {
                if acc.account_id == account_id {
                    acc.can_delete_account = false;
                } else {
                    page.fetched_account = None;
                }
            }
            if let Some(ref mut devs) = page.fetched_devices {
                if devs.account_id == account_id {
                    devs.can_manage_devices = true;
                    for d in &mut devs.devices {
                        d.can_remove = false;
                    }
                } else {
                    page.fetched_devices = None;
                }
            }
            page.refresh_failed_account_id = None;
            page.refreshing = true;
        }
        self.publish_current();

        let this = Arc::clone(self);
        self.runtime.spawn(async move {
            let account_fut = {
                let this = Arc::clone(&this);
                let account_id = account_id.clone();
                async move {
                    let res = this.cloud_session.refresh_account().await;
                    if !this.is_refresh_current(generation, &account_id) {
                        return false;
                    }
                    match res {
                        CloudResult::Ok(account) => {
                            this.apply_fetched_account_cache(account);
                            true
                        }
                        _ => false,
                    }
                }
            };
            let devices_fut = {
                let this = Arc::clone(&this);
                let account_id = account_id.clone();
                async move {
                    let mut observed_epoch = start_devices_epoch;
                    for _ in 0..2 {
                        let res = this.cloud_session.refresh_devices().await;
                        if !this.is_refresh_current(generation, &account_id) {
                            return false;
                        }
                        let CloudResult::Ok(list) = res else {
                            return false;
                        };
                        let current_epoch = this.devices_mutation_epoch.load(Ordering::Acquire);
                        if current_epoch == observed_epoch {
                            this.apply_fetched_devices_cache(&account_id, list);
                            return true;
                        }
                        observed_epoch = current_epoch;
                    }
                    false
                }
            };

            let (account_ok, devices_ok) = tokio::join!(account_fut, devices_fut);
            if this.refresh_generation.load(Ordering::Acquire) == generation {
                let mut page = this
                    .page_state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                page.refreshing = false;
                if this.is_refresh_current(generation, &account_id) {
                    page.refresh_failed_account_id = if !account_ok || !devices_ok {
                        Some(account_id)
                    } else {
                        None
                    };
                }
            }
            this.publish_current();
        });
    }

    pub fn remove_device(self: &Arc<Self>, device_id: &str) -> AccountActionOutcome {
        let session_snap = self.cloud_session.current_snapshot();
        if !matches!(session_snap.state, CloudSessionState::SignedIn { .. }) {
            return AccountActionOutcome {
                ok: false,
                stale: false,
                error_message: Some(
                    self.localization
                        .translate("account_device_remove_failed", &[]),
                ),
            };
        }
        let session = Arc::clone(&self.cloud_session);
        let id = device_id.to_owned();
        let result = self
            .runtime
            .block_on(async move { session.remove_device(&id).await });
        match result {
            CloudResult::Ok(()) => {
                self.devices_mutation_epoch.fetch_add(1, Ordering::AcqRel);
                {
                    let mut page = self
                        .page_state
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    if let Some(ref mut devs) = page.fetched_devices {
                        devs.devices.retain(|d| d.device_id != device_id);
                    }
                }
                self.publish_current();
                AccountActionOutcome {
                    ok: true,
                    stale: false,
                    error_message: None,
                }
            }
            CloudResult::Failed(ref failure) => {
                if failure.is_owner_action_forbidden() {
                    self.refresh_account_page();
                }
                AccountActionOutcome {
                    ok: false,
                    stale: false,
                    error_message: Some(self.localization.translate(
                        action_failure_i18n_key(failure, "account_device_remove_failed"),
                        &[],
                    )),
                }
            }
            CloudResult::SignedOut { .. } | CloudResult::ClockSkew { .. } => AccountActionOutcome {
                ok: false,
                stale: false,
                error_message: Some(
                    self.localization
                        .translate("account_device_remove_failed", &[]),
                ),
            },
        }
    }

    pub fn sign_out(&self) {
        self.reset_account_page_state();
        let session = Arc::clone(&self.cloud_session);
        let localization = Arc::clone(&self.localization);
        let notifications = Arc::clone(&self.notifications);
        self.runtime.spawn(async move {
            if session.sign_out().await.is_err() {
                let title = localization.translate("account_sign_out", &[]);
                let message = localization.translate("account_sign_out_persist_failed", &[]);
                notifications.send(
                    title,
                    Some(message),
                    NotificationMessageType::Warning,
                    Some(DEFAULT_NOTIFICATION_DURATION_MS),
                );
            }
        });
    }

    pub fn delete_account(self: &Arc<Self>) -> AccountActionOutcome {
        let session_snap = self.cloud_session.current_snapshot();
        if !matches!(session_snap.state, CloudSessionState::SignedIn { .. }) {
            return AccountActionOutcome {
                ok: false,
                stale: false,
                error_message: Some(self.localization.translate("account_delete_failed", &[])),
            };
        }
        let session = Arc::clone(&self.cloud_session);
        let result = self
            .runtime
            .block_on(async move { session.delete_account().await });
        match result {
            CloudResult::Ok(()) => {
                self.reset_account_page_state();
                let title = self.localization.translate("account_deleted", &[]);
                self.notifications.send(
                    title,
                    None,
                    NotificationMessageType::Success,
                    Some(DEFAULT_NOTIFICATION_DURATION_MS),
                );
                AccountActionOutcome {
                    ok: true,
                    stale: false,
                    error_message: None,
                }
            }
            CloudResult::Failed(ref failure) => {
                if failure.is_owner_action_forbidden() {
                    self.refresh_account_page();
                }
                AccountActionOutcome {
                    ok: false,
                    stale: false,
                    error_message: Some(self.localization.translate(
                        action_failure_i18n_key(failure, "account_delete_failed"),
                        &[],
                    )),
                }
            }
            CloudResult::SignedOut { .. } | CloudResult::ClockSkew { .. } => AccountActionOutcome {
                ok: false,
                stale: false,
                error_message: Some(self.localization.translate("account_delete_failed", &[])),
            },
        }
    }

    pub fn dismiss_removed_from_account(&self) {
        let session = Arc::clone(&self.cloud_session);
        self.runtime.spawn(async move {
            session.dismiss_removed_from_account().await;
        });
    }

    pub fn check_session_if_due(&self) {
        let session = Arc::clone(&self.cloud_session);
        self.runtime.spawn(async move {
            session.check_if_due().await;
        });
    }

    pub fn shutdown(&self) {
        self.cloud_session.try_flush_pending_clear_now();
        let _ = self.host_cancel_tx.send_replace(true);
        if let Some(task) = self
            .watcher_task
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            task.abort();
        }
    }

    fn is_refresh_current(&self, generation: u64, account_id: &str) -> bool {
        self.refresh_generation.load(Ordering::Acquire) == generation
            && matches!(
                self.cloud_session.current_snapshot().state,
                CloudSessionState::SignedIn {
                    account_id: ref current,
                    ..
                } if current == account_id
            )
    }

    fn apply_fetched_account_cache(&self, account: CloudAccount) {
        let identities = account
            .identities
            .into_iter()
            .map(|id| {
                let email = id.subject.contains('@').then_some(id.subject);
                AccountIdentityViewModel {
                    provider: id.provider,
                    email,
                }
            })
            .collect();
        {
            let mut page = self
                .page_state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            page.fetched_account = Some(FetchedAccountCache {
                account_id: account.account_id,
                identities,
                can_delete_account: account.can_delete_account,
            });
        }
        self.publish_current();
    }

    fn apply_fetched_devices_cache(&self, account_id: &str, list: CloudDeviceList) {
        let devices = list
            .devices
            .into_iter()
            .map(|dev| AccountDeviceViewModel {
                device_id: dev.device_id,
                name: dev.name,
                platform_display_name: account_platform_display_name(&dev.platform),
                platform_kind: account_platform_icon_kind(&dev.platform),
                platform: dev.platform,
                is_current: dev.is_current,
                is_owner: dev.is_owner,
                can_remove: dev.can_remove,
            })
            .collect();
        {
            let mut page = self
                .page_state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            page.fetched_devices = Some(FetchedDevicesCache {
                account_id: account_id.to_owned(),
                devices,
                max_devices: list.max_devices.max(1),
                can_manage_devices: list.can_manage_devices,
            });
        }
        self.publish_current();
    }

    fn on_session_snapshot_changed(&self, session_snap: &CloudSessionSnapshot) {
        let mut page = self
            .page_state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let active_account_id = match &session_snap.state {
            CloudSessionState::SignedIn { account_id, .. } => Some(account_id.as_str()),
            CloudSessionState::SignedOut => None,
        };
        if page
            .fetched_account
            .as_ref()
            .is_some_and(|a| Some(a.account_id.as_str()) != active_account_id)
        {
            page.fetched_account = None;
        }
        if page
            .fetched_devices
            .as_ref()
            .is_some_and(|d| Some(d.account_id.as_str()) != active_account_id)
        {
            page.fetched_devices = None;
        }
        if page.refresh_failed_account_id.as_deref() != active_account_id {
            page.refresh_failed_account_id = None;
        }
        if active_account_id.is_none() {
            page.refreshing = false;
        }
        let rev = self.revision.fetch_add(1, Ordering::AcqRel) + 1;
        let next = build_snapshot(rev, session_snap, &page);
        self.snapshot_tx.send_replace(next);
    }

    fn publish_current(&self) {
        let session_snap = self.cloud_session.current_snapshot();
        let page = self
            .page_state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let rev = self.revision.fetch_add(1, Ordering::AcqRel) + 1;
        let next = build_snapshot(rev, &session_snap, &page);
        self.snapshot_tx.send_replace(next);
    }
}

fn build_snapshot(
    revision: u64,
    session_snap: &CloudSessionSnapshot,
    page: &PageState,
) -> AccountSnapshot {
    match &session_snap.state {
        CloudSessionState::SignedOut => AccountSnapshot {
            revision,
            removed_from_account: session_snap.removed_from_account,
            ..AccountSnapshot::default()
        },
        CloudSessionState::SignedIn {
            account_id,
            provider,
            email,
            ..
        } => {
            let plan = AccountCloudPlan::from(session_snap.entitlement.plan);
            let used_bytes = session_snap.entitlement.used_bytes.max(0);
            let quota_storage_bytes = session_snap.entitlement.quota.storage_bytes.max(0);
            let storage_usage_label = account_format_storage_usage(used_bytes, quota_storage_bytes);
            let storage_usage_ratio = if quota_storage_bytes > 0 {
                (used_bytes as f64 / quota_storage_bytes as f64).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let entitlement_ends_at_date = session_snap
                .entitlement
                .entitlement_ends_at
                .filter(|&ts| {
                    ts > 0
                        && plan != AccountCloudPlan::None
                        && plan != AccountCloudPlan::CloudLifetime
                })
                .map(account_format_date_utc);

            let fetched_account = page
                .fetched_account
                .as_ref()
                .filter(|a| &a.account_id == account_id);
            let fetched_devices = page
                .fetched_devices
                .as_ref()
                .filter(|d| &d.account_id == account_id);

            let identities = fetched_account
                .map(|a| a.identities.clone())
                .filter(|list| !list.is_empty())
                .unwrap_or_else(|| {
                    vec![AccountIdentityViewModel {
                        provider: provider.wire_name().to_owned(),
                        email: email.clone(),
                    }]
                });

            AccountSnapshot {
                revision,
                signed_in: true,
                account_id: Some(account_id.clone()),
                provider: Some(provider.wire_name().to_owned()),
                email: email.clone(),
                avatar_initial: account_avatar_initial(email.as_deref()),
                plan,
                plan_i18n_key: account_plan_i18n_key(plan).to_owned(),
                entitlements: session_snap.entitlement.entitlements.clone(),
                entitlement_ends_at_date,
                used_bytes,
                quota_storage_bytes,
                storage_usage_label,
                storage_usage_ratio,
                removed_from_account: session_snap.removed_from_account,
                identities,
                can_delete_account: fetched_account.is_some_and(|a| a.can_delete_account),
                devices: fetched_devices
                    .map(|d| d.devices.clone())
                    .unwrap_or_default(),
                max_devices: fetched_devices
                    .map(|d| d.max_devices)
                    .unwrap_or(ACCOUNT_MAX_DEVICES),
                can_manage_devices: fetched_devices
                    .map(|d| d.can_manage_devices)
                    .unwrap_or(true),
                refreshing: page.refreshing,
                refresh_failed: page.refresh_failed_account_id.as_deref()
                    == Some(account_id.as_str()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pure_account_helpers_cover_avatar_date_platform_and_storage() {
        assert_eq!(
            account_avatar_initial(Some("alice@example.com")).as_deref(),
            Some("A")
        );
        assert_eq!(account_avatar_initial(Some("  ")), None);
        assert_eq!(account_avatar_initial(None), None);

        assert_eq!(account_platform_display_name("macos"), "macOS");
        assert_eq!(account_platform_display_name("ios"), "iOS");
        assert_eq!(account_platform_display_name("windows"), "Windows");
        assert_eq!(account_platform_display_name("linux"), "Linux");
        assert_eq!(account_platform_display_name("android"), "Android");
        assert_eq!(
            account_platform_icon_kind("macos"),
            DevicePlatformKind::Macos
        );
        assert_eq!(
            account_platform_icon_kind("ios"),
            DevicePlatformKind::Iphone
        );

        assert_eq!(account_format_date_utc(0), "1970-01-01");
        assert_eq!(account_format_date_utc(1_767_225_600), "2026-01-01");
        assert_eq!(account_format_date_utc(1_798_243_200), "2026-12-26");

        assert_eq!(account_format_storage_usage(0, 0), None);
        assert!(account_format_storage_usage(1024, 5_368_709_120).is_some());

        let persist_err = CloudFailure::session_persist_failed("disk full");
        assert!(!persist_err.is_network_error());
        assert_eq!(
            verify_failure_i18n_key(&persist_err),
            "account_sign_in_save_failed"
        );
        assert_eq!(
            verify_failure_i18n_key(&CloudFailure::network("timeout")),
            "account_network_error"
        );
    }
}
