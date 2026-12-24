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
