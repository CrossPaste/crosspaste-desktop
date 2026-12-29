use std::sync::Arc;

use crosspaste_ui_core as ui;

use crate::history::PasteKind;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ServicePluginStatus {
    Stopped,
    Starting,
    Running,
    Degraded,
    PermissionRequired,
    Restarting,
    Crashed,
}

impl From<ui::ServicePluginStatus> for ServicePluginStatus {
    fn from(status: ui::ServicePluginStatus) -> Self {
        match status {
            ui::ServicePluginStatus::Stopped => Self::Stopped,
            ui::ServicePluginStatus::Starting => Self::Starting,
            ui::ServicePluginStatus::Running => Self::Running,
            ui::ServicePluginStatus::Degraded => Self::Degraded,
            ui::ServicePluginStatus::PermissionRequired => Self::PermissionRequired,
            ui::ServicePluginStatus::Restarting => Self::Restarting,
            ui::ServicePluginStatus::Crashed => Self::Crashed,
        }
    }
}

impl From<ServicePluginStatus> for ui::ServicePluginStatus {
    fn from(status: ServicePluginStatus) -> Self {
        match status {
            ServicePluginStatus::Stopped => Self::Stopped,
            ServicePluginStatus::Starting => Self::Starting,
            ServicePluginStatus::Running => Self::Running,
            ServicePluginStatus::Degraded => Self::Degraded,
            ServicePluginStatus::PermissionRequired => Self::PermissionRequired,
            ServicePluginStatus::Restarting => Self::Restarting,
            ServicePluginStatus::Crashed => Self::Crashed,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PluginEnableApproval {
    pub id: String,
    pub version: String,
    pub runtime: String,
    pub paste_types: Vec<String>,
    pub hosts: Vec<String>,
    pub capabilities: Vec<String>,
}

impl From<PluginEnableApproval> for ui::PluginEnableApproval {
    fn from(a: PluginEnableApproval) -> Self {
        Self {
            id: a.id,
            version: a.version,
            runtime: a.runtime,
            paste_types: a.paste_types,
            hosts: a.hosts,
            capabilities: a.capabilities,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PluginActionViewModel {
    pub id: String,
    pub label: String,
}

impl From<ui::PluginActionViewModel> for PluginActionViewModel {
    fn from(a: ui::PluginActionViewModel) -> Self {
        Self {
            id: a.id,
            label: a.label,
        }
    }
}

impl From<PluginActionViewModel> for ui::PluginActionViewModel {
    fn from(a: PluginActionViewModel) -> Self {
        Self {
            id: a.id,
            label: a.label,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PluginItemViewModel {
    pub directory_path: String,
    pub directory_name: String,
    pub is_app_bundled: bool,
    pub id: Option<String>,
    pub version: Option<String>,
    pub runtime: String,
    pub is_service: bool,
    pub display_name: String,
    pub status_text: String,
    pub has_error_status: bool,
    pub paste_types: Vec<String>,
    pub supported_kinds: Vec<PasteKind>,
    pub hosts: Vec<String>,
    pub capabilities: Vec<String>,
    pub capability_labels: Vec<String>,
    pub license_notice: Option<String>,
    pub actions: Vec<PluginActionViewModel>,
    pub enabled: bool,
    pub toggleable: bool,
    pub runnable: bool,
    pub service_status: Option<ServicePluginStatus>,
    pub has_settings_ui: bool,
    pub can_restart: bool,
}

impl From<ui::PluginItemViewModel> for PluginItemViewModel {
    fn from(p: ui::PluginItemViewModel) -> Self {
        Self {
            directory_path: p.directory_path,
            directory_name: p.directory_name,
            is_app_bundled: p.is_app_bundled,
            id: p.id,
            version: p.version,
            runtime: p.runtime,
            is_service: p.is_service,
            display_name: p.display_name,
            status_text: p.status_text,
            has_error_status: p.has_error_status,
            paste_types: p.paste_types,
            supported_kinds: p.supported_kinds.into_iter().map(Into::into).collect(),
            hosts: p.hosts,
            capabilities: p.capabilities,
            capability_labels: p.capability_labels,
            license_notice: p.license_notice,
            actions: p.actions.into_iter().map(Into::into).collect(),
            enabled: p.enabled,
            toggleable: p.toggleable,
            runnable: p.runnable,
            service_status: p.service_status.map(Into::into),
            has_settings_ui: p.has_settings_ui,
            can_restart: p.can_restart,
        }
    }
}

impl From<PluginItemViewModel> for ui::PluginItemViewModel {
    fn from(p: PluginItemViewModel) -> Self {
        Self {
            directory_path: p.directory_path,
            directory_name: p.directory_name,
            is_app_bundled: p.is_app_bundled,
            id: p.id,
            version: p.version,
            runtime: p.runtime,
            is_service: p.is_service,
            display_name: p.display_name,
            status_text: p.status_text,
            has_error_status: p.has_error_status,
            paste_types: p.paste_types,
            supported_kinds: p.supported_kinds.into_iter().map(Into::into).collect(),
            hosts: p.hosts,
            capabilities: p.capabilities,
            capability_labels: p.capability_labels,
            license_notice: p.license_notice,
            actions: p.actions.into_iter().map(Into::into).collect(),
            enabled: p.enabled,
            toggleable: p.toggleable,
            runnable: p.runnable,
            service_status: p.service_status.map(Into::into),
            has_settings_ui: p.has_settings_ui,
            can_restart: p.can_restart,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PluginListSnapshot {
    pub revision: u64,
    pub plugins_directory: String,
    pub plugins: Vec<PluginItemViewModel>,
}

impl From<ui::PluginListSnapshot> for PluginListSnapshot {
    fn from(s: ui::PluginListSnapshot) -> Self {
        Self {
            revision: s.revision,
            plugins_directory: s.plugins_directory,
            plugins: s.plugins.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PluginRunResult {
    pub opened_url: Option<String>,
}

impl From<ui::PluginRunResult> for PluginRunResult {
    fn from(r: ui::PluginRunResult) -> Self {
        Self {
            opened_url: r.opened_url,
        }
    }
}

#[uniffi::export(with_foreign)]
pub trait PluginsListener: Send + Sync {
    fn on_plugins_changed(&self, snapshot: PluginListSnapshot);
}

pub(crate) struct PluginsListenerBridge {
    pub(crate) foreign: Arc<dyn PluginsListener>,
}

impl ui::PluginsListener for PluginsListenerBridge {
    fn on_plugins_changed(&self, snapshot: ui::PluginListSnapshot) {
        self.foreign.on_plugins_changed(snapshot.into());
    }
}

#[derive(uniffi::Object)]
pub struct PluginsSubscriptionHandle {
    pub(crate) inner: ui::PluginsSubscriptionHandle,
}

#[uniffi::export]
impl PluginsSubscriptionHandle {
    pub fn cancel(&self) {
        self.inner.cancel();
    }
}

#[uniffi::export]
pub fn format_plugin_metadata_line(plugin: PluginItemViewModel) -> String {
    let core: ui::PluginItemViewModel = plugin.into();
    ui::format_plugin_metadata_line(&core)
}

#[uniffi::export]
pub fn plugin_matches_approval(pending: PluginItemViewModel, latest: PluginItemViewModel) -> bool {
    let core_pending: ui::PluginItemViewModel = pending.into();
    let core_latest: ui::PluginItemViewModel = latest.into();
    ui::plugin_matches_approval(&core_pending, &core_latest)
}

#[uniffi::export]
pub fn plugin_consent_still_valid(
    pending: PluginItemViewModel,
    updated_plugins: Vec<PluginItemViewModel>,
) -> bool {
    let core_pending: ui::PluginItemViewModel = pending.into();
    let core_updated: Vec<ui::PluginItemViewModel> =
        updated_plugins.into_iter().map(Into::into).collect();
    ui::plugin_consent_still_valid(&core_pending, &core_updated)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CrossMousePromoKind {
    None,
    OwnedInstall,
    TrialDiscovery,
}

impl From<ui::CrossMousePromoKind> for CrossMousePromoKind {
    fn from(kind: ui::CrossMousePromoKind) -> Self {
        match kind {
            ui::CrossMousePromoKind::None => Self::None,
            ui::CrossMousePromoKind::OwnedInstall => Self::OwnedInstall,
            ui::CrossMousePromoKind::TrialDiscovery => Self::TrialDiscovery,
        }
    }
}

impl From<CrossMousePromoKind> for ui::CrossMousePromoKind {
    fn from(kind: CrossMousePromoKind) -> Self {
        match kind {
            CrossMousePromoKind::None => Self::None,
            CrossMousePromoKind::OwnedInstall => Self::OwnedInstall,
            CrossMousePromoKind::TrialDiscovery => Self::TrialDiscovery,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CrossMousePromoInput {
    pub crossmouse_installed: bool,
    pub crossmouse_bundled_disabled: bool,
    pub crossmouse_ever_enabled: bool,
    pub store_managed: bool,
    pub has_crossmouse_entitlement: bool,
    pub entitlements_known: bool,
    pub online_desktop_count: u32,
    pub plugins_page_viewed: bool,
    pub main_window_notice_pending: bool,
    pub main_window_notice_completed: bool,
    pub permanently_dismissed: bool,
    pub owned_prompt_dismissed: bool,
}

impl From<CrossMousePromoInput> for ui::CrossMousePromoInput {
    fn from(input: CrossMousePromoInput) -> Self {
        Self {
            crossmouse_installed: input.crossmouse_installed,
            crossmouse_bundled_disabled: input.crossmouse_bundled_disabled,
            crossmouse_ever_enabled: input.crossmouse_ever_enabled,
            store_managed: input.store_managed,
            has_crossmouse_entitlement: input.has_crossmouse_entitlement,
            entitlements_known: input.entitlements_known,
            online_desktop_count: input.online_desktop_count,
            plugins_page_viewed: input.plugins_page_viewed,
            main_window_notice_pending: input.main_window_notice_pending,
            main_window_notice_completed: input.main_window_notice_completed,
            permanently_dismissed: input.permanently_dismissed,
            owned_prompt_dismissed: input.owned_prompt_dismissed,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct CrossMousePromoDecision {
    pub show_extensions_badge: bool,
    pub show_main_window_notice: bool,
    pub notice_kind: CrossMousePromoKind,
    pub devices_banner_kind: CrossMousePromoKind,
    pub plugins_card_kind: CrossMousePromoKind,
}

impl From<ui::CrossMousePromoDecision> for CrossMousePromoDecision {
    fn from(decision: ui::CrossMousePromoDecision) -> Self {
        Self {
            show_extensions_badge: decision.show_extensions_badge,
            show_main_window_notice: decision.show_main_window_notice,
            notice_kind: decision.notice_kind.into(),
            devices_banner_kind: decision.devices_banner_kind.into(),
            plugins_card_kind: decision.plugins_card_kind.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CrossMousePromoSnapshot {
    pub revision: u64,
    pub crossmouse_installed: bool,
    pub crossmouse_bundled: bool,
    pub has_crossmouse_entitlement: bool,
    pub online_desktop_count: u32,
    pub show_extensions_badge: bool,
    pub show_main_window_notice: bool,
    pub notice_kind: CrossMousePromoKind,
    pub devices_banner_kind: CrossMousePromoKind,
    pub plugins_card_kind: CrossMousePromoKind,
    pub install_url: String,
}

impl From<ui::CrossMousePromoSnapshot> for CrossMousePromoSnapshot {
    fn from(snapshot: ui::CrossMousePromoSnapshot) -> Self {
        Self {
            revision: snapshot.revision,
            crossmouse_installed: snapshot.crossmouse_installed,
            crossmouse_bundled: snapshot.crossmouse_bundled,
            has_crossmouse_entitlement: snapshot.has_crossmouse_entitlement,
            online_desktop_count: snapshot.online_desktop_count,
            show_extensions_badge: snapshot.show_extensions_badge,
            show_main_window_notice: snapshot.show_main_window_notice,
            notice_kind: snapshot.notice_kind.into(),
            devices_banner_kind: snapshot.devices_banner_kind.into(),
            plugins_card_kind: snapshot.plugins_card_kind.into(),
            install_url: snapshot.install_url,
        }
    }
}

#[uniffi::export(with_foreign)]
pub trait CrossMousePromoListener: Send + Sync {
    fn on_crossmouse_promo_changed(&self, snapshot: CrossMousePromoSnapshot);
}

pub(crate) struct CrossMousePromoListenerBridge {
    pub(crate) foreign: Arc<dyn CrossMousePromoListener>,
}

impl ui::CrossMousePromoListener for CrossMousePromoListenerBridge {
    fn on_crossmouse_promo_changed(&self, snapshot: ui::CrossMousePromoSnapshot) {
        self.foreign.on_crossmouse_promo_changed(snapshot.into());
    }
}

#[derive(uniffi::Object)]
pub struct CrossMousePromoSubscriptionHandle {
    pub(crate) inner: ui::CrossMousePromoSubscriptionHandle,
}

#[uniffi::export]
impl CrossMousePromoSubscriptionHandle {
    pub fn cancel(&self) {
        self.inner.cancel();
    }

    pub fn is_cancelled(&self) -> bool {
        self.inner.is_cancelled()
    }
}

#[uniffi::export]
pub fn evaluate_crossmouse_promo(input: CrossMousePromoInput) -> CrossMousePromoDecision {
    let core: ui::CrossMousePromoInput = input.into();
    ui::evaluate_crossmouse_promo(&core).into()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum OfficialPluginInstallPhase {
    Idle,
    Checking,
    Downloading,
    Verifying,
    Installing,
    Failed,
}

impl From<ui::OfficialPluginInstallPhase> for OfficialPluginInstallPhase {
    fn from(phase: ui::OfficialPluginInstallPhase) -> Self {
        match phase {
            ui::OfficialPluginInstallPhase::Idle => Self::Idle,
            ui::OfficialPluginInstallPhase::Checking => Self::Checking,
            ui::OfficialPluginInstallPhase::Downloading => Self::Downloading,
            ui::OfficialPluginInstallPhase::Verifying => Self::Verifying,
            ui::OfficialPluginInstallPhase::Installing => Self::Installing,
            ui::OfficialPluginInstallPhase::Failed => Self::Failed,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum OfficialPluginAction {
    Install,
    Update,
    Enable,
    OpenSettings,
    Installed,
    Starting,
    Restart,
    Busy,
    Retry,
    Incompatible,
}

impl From<ui::OfficialPluginAction> for OfficialPluginAction {
    fn from(action: ui::OfficialPluginAction) -> Self {
        match action {
            ui::OfficialPluginAction::Install => Self::Install,
            ui::OfficialPluginAction::Update => Self::Update,
            ui::OfficialPluginAction::Enable => Self::Enable,
            ui::OfficialPluginAction::OpenSettings => Self::OpenSettings,
            ui::OfficialPluginAction::Installed => Self::Installed,
            ui::OfficialPluginAction::Starting => Self::Starting,
            ui::OfficialPluginAction::Restart => Self::Restart,
            ui::OfficialPluginAction::Busy => Self::Busy,
            ui::OfficialPluginAction::Retry => Self::Retry,
            ui::OfficialPluginAction::Incompatible => Self::Incompatible,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct OfficialPluginViewModel {
    pub plugin_id: String,
    pub display_name: String,
    pub description: String,
    pub installed: bool,
    pub is_app_bundled: bool,
    pub store_managed: bool,
    pub installed_directory: Option<String>,
    pub installed_version: Option<String>,
    pub latest_version: Option<String>,
    pub has_update: bool,
    pub action: OfficialPluginAction,
    pub primary_action_label: String,
    pub secondary_status_text: Option<String>,
    pub install_phase: OfficialPluginInstallPhase,
    pub progress_percent: Option<u8>,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub progress_text: Option<String>,
    pub error_message: Option<String>,
    pub can_cancel: bool,
    pub can_uninstall: bool,
    pub learn_more_url: String,
}

impl From<ui::OfficialPluginViewModel> for OfficialPluginViewModel {
    fn from(v: ui::OfficialPluginViewModel) -> Self {
        Self {
            plugin_id: v.plugin_id,
            display_name: v.display_name,
            description: v.description,
            installed: v.installed,
            is_app_bundled: v.is_app_bundled,
            store_managed: v.store_managed,
            installed_directory: v.installed_directory,
            installed_version: v.installed_version,
            latest_version: v.latest_version,
            has_update: v.has_update,
            action: v.action.into(),
            primary_action_label: v.primary_action_label,
            secondary_status_text: v.secondary_status_text,
            install_phase: v.install_phase.into(),
            progress_percent: v.progress_percent,
            downloaded_bytes: v.downloaded_bytes,
            total_bytes: v.total_bytes,
            progress_text: v.progress_text,
            error_message: v.error_message,
            can_cancel: v.can_cancel,
            can_uninstall: v.can_uninstall,
            learn_more_url: v.learn_more_url,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct OfficialPluginsSnapshot {
    pub revision: u64,
    pub checking_updates: bool,
    pub plugins: Vec<OfficialPluginViewModel>,
}

impl From<ui::OfficialPluginsSnapshot> for OfficialPluginsSnapshot {
    fn from(s: ui::OfficialPluginsSnapshot) -> Self {
        Self {
            revision: s.revision,
            checking_updates: s.checking_updates,
            plugins: s.plugins.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct OfficialPluginInstallOutcome {
    pub plugin_id: String,
    pub version: String,
    pub directory_path: String,
    pub was_upgrade: bool,
    pub auto_enabled: bool,
    pub requires_enable_consent: bool,
    pub plugin_for_consent: Option<PluginItemViewModel>,
}

impl From<ui::OfficialPluginInstallOutcome> for OfficialPluginInstallOutcome {
    fn from(o: ui::OfficialPluginInstallOutcome) -> Self {
        Self {
            plugin_id: o.plugin_id,
            version: o.version,
            directory_path: o.directory_path,
            was_upgrade: o.was_upgrade,
            auto_enabled: o.auto_enabled,
            requires_enable_consent: o.requires_enable_consent,
            plugin_for_consent: o.plugin_for_consent.map(Into::into),
        }
    }
}

#[uniffi::export(with_foreign)]
pub trait OfficialPluginsListener: Send + Sync {
    fn on_official_plugins_changed(&self, snapshot: OfficialPluginsSnapshot);
}

pub(crate) struct OfficialPluginsListenerBridge {
    pub(crate) foreign: Arc<dyn OfficialPluginsListener>,
}

impl ui::OfficialPluginsListener for OfficialPluginsListenerBridge {
    fn on_official_plugins_changed(&self, snapshot: ui::OfficialPluginsSnapshot) {
        self.foreign.on_official_plugins_changed(snapshot.into());
    }
}

#[derive(uniffi::Object)]
pub struct OfficialPluginsSubscriptionHandle {
    pub(crate) inner: ui::OfficialPluginsSubscriptionHandle,
}

#[uniffi::export]
impl OfficialPluginsSubscriptionHandle {
    pub fn cancel(&self) {
        self.inner.cancel();
    }

    pub fn is_cancelled(&self) -> bool {
        self.inner.is_cancelled()
    }
}
