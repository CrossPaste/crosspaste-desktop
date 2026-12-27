use std::sync::Arc;

use crosspaste_ui_core as ui;

use crate::DevicePlatformKind;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum AccountCloudPlan {
    None,
    CloudMonthly,
    CloudYearly,
    CloudLifetime,
}

impl From<ui::AccountCloudPlan> for AccountCloudPlan {
    fn from(plan: ui::AccountCloudPlan) -> Self {
        match plan {
            ui::AccountCloudPlan::None => Self::None,
            ui::AccountCloudPlan::CloudMonthly => Self::CloudMonthly,
            ui::AccountCloudPlan::CloudYearly => Self::CloudYearly,
            ui::AccountCloudPlan::CloudLifetime => Self::CloudLifetime,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct AccountIdentityViewModel {
    pub provider: String,
    pub email: Option<String>,
}

impl From<ui::AccountIdentityViewModel> for AccountIdentityViewModel {
    fn from(value: ui::AccountIdentityViewModel) -> Self {
        Self {
            provider: value.provider,
            email: value.email,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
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

impl From<ui::AccountDeviceViewModel> for AccountDeviceViewModel {
    fn from(value: ui::AccountDeviceViewModel) -> Self {
        Self {
            device_id: value.device_id,
            name: value.name,
            platform: value.platform,
            platform_display_name: value.platform_display_name,
            platform_kind: value.platform_kind.into(),
            is_current: value.is_current,
            is_owner: value.is_owner,
            can_remove: value.can_remove,
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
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

impl From<ui::AccountSnapshot> for AccountSnapshot {
    fn from(value: ui::AccountSnapshot) -> Self {
        Self {
            revision: value.revision,
            signed_in: value.signed_in,
            account_id: value.account_id,
            provider: value.provider,
            email: value.email,
            avatar_initial: value.avatar_initial,
            plan: value.plan.into(),
            plan_i18n_key: value.plan_i18n_key,
            entitlements: value.entitlements,
            entitlement_ends_at_date: value.entitlement_ends_at_date,
            used_bytes: value.used_bytes,
            quota_storage_bytes: value.quota_storage_bytes,
            storage_usage_label: value.storage_usage_label,
            storage_usage_ratio: value.storage_usage_ratio,
            removed_from_account: value.removed_from_account,
            identities: value.identities.into_iter().map(Into::into).collect(),
            can_delete_account: value.can_delete_account,
            devices: value.devices.into_iter().map(Into::into).collect(),
            max_devices: value.max_devices,
            can_manage_devices: value.can_manage_devices,
            refreshing: value.refreshing,
            refresh_failed: value.refresh_failed,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EmailCodeStartOutcome {
    pub challenge_id: Option<String>,
    pub retry_after_seconds: u32,
    pub error_message: Option<String>,
}

impl From<ui::EmailCodeStartOutcome> for EmailCodeStartOutcome {
    fn from(value: ui::EmailCodeStartOutcome) -> Self {
        Self {
            challenge_id: value.challenge_id,
            retry_after_seconds: value.retry_after_seconds,
            error_message: value.error_message,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct AccountActionOutcome {
    pub ok: bool,
    pub stale: bool,
    pub error_message: Option<String>,
}

impl From<ui::AccountActionOutcome> for AccountActionOutcome {
    fn from(value: ui::AccountActionOutcome) -> Self {
        Self {
            ok: value.ok,
            stale: value.stale,
            error_message: value.error_message,
        }
    }
}

#[uniffi::export(with_foreign)]
pub trait AccountListener: Send + Sync {
    fn on_account_changed(&self, snapshot: AccountSnapshot);
}

pub(crate) struct AccountListenerBridge {
    pub(crate) foreign: Arc<dyn AccountListener>,
}

impl ui::AccountListener for AccountListenerBridge {
    fn on_account_changed(&self, snapshot: ui::AccountSnapshot) {
        self.foreign.on_account_changed(snapshot.into());
    }
}

#[derive(uniffi::Object)]
pub struct AccountSubscriptionHandle {
    pub(crate) inner: ui::AccountSubscriptionHandle,
}

#[uniffi::export]
impl AccountSubscriptionHandle {
    pub fn cancel(&self) {
        self.inner.cancel();
    }

    pub fn is_cancelled(&self) -> bool {
        self.inner.is_cancelled()
    }
}

#[uniffi::export]
pub fn account_normalize_email(raw: String) -> String {
    ui::account_normalize_email(&raw)
}

#[uniffi::export]
pub fn account_is_valid_email(raw: String) -> bool {
    ui::account_is_valid_email(&raw)
}

#[uniffi::export]
pub fn account_sanitize_email_code(raw: String) -> String {
    ui::account_sanitize_email_code(&raw)
}

#[uniffi::export]
pub fn account_is_valid_email_code(code: String) -> bool {
    ui::account_is_valid_email_code(&code)
}
