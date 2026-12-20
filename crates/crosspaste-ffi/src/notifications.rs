use std::sync::Arc;

use crosspaste_ui_core as ui;

// MARK: - Notifications FFI

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum NotificationMessageType {
    Info,
    Success,
    Warning,
    Error,
}

impl From<ui::NotificationMessageType> for NotificationMessageType {
    fn from(kind: ui::NotificationMessageType) -> Self {
        match kind {
            ui::NotificationMessageType::Info => Self::Info,
            ui::NotificationMessageType::Success => Self::Success,
            ui::NotificationMessageType::Warning => Self::Warning,
            ui::NotificationMessageType::Error => Self::Error,
        }
    }
}

impl From<NotificationMessageType> for ui::NotificationMessageType {
    fn from(kind: NotificationMessageType) -> Self {
        match kind {
            NotificationMessageType::Info => Self::Info,
            NotificationMessageType::Success => Self::Success,
            NotificationMessageType::Warning => Self::Warning,
            NotificationMessageType::Error => Self::Error,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct UiNotification {
    pub id: u64,
    pub title: String,
    pub message: Option<String>,
    pub message_type: NotificationMessageType,
    pub duration_ms: Option<u64>,
}

impl From<ui::UiNotification> for UiNotification {
    fn from(n: ui::UiNotification) -> Self {
        Self {
            id: n.id,
            title: n.title,
            message: n.message,
            message_type: n.message_type.into(),
            duration_ms: n.duration_ms,
        }
    }
}

#[uniffi::export(with_foreign)]
pub trait NotificationListener: Send + Sync {
    fn on_notification(&self, notification: UiNotification);
}

pub(crate) struct NotificationListenerBridge {
    pub(crate) foreign: Arc<dyn NotificationListener>,
}

impl ui::NotificationListener for NotificationListenerBridge {
    fn on_notification(&self, notification: ui::UiNotification) {
        self.foreign.on_notification(notification.into());
    }
}

#[derive(uniffi::Object)]
pub struct NotificationSubscriptionHandle {
    pub(crate) inner: ui::NotificationSubscriptionHandle,
}

#[uniffi::export]
impl NotificationSubscriptionHandle {
    pub fn cancel(&self) {
        self.inner.cancel();
    }
}

// MARK: - Notification Center, Changelog, Updates & CLI Tool FFI

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SavedNotificationViewModel {
    pub id: String,
    pub title_key: String,
    pub title: String,
    pub message: Option<String>,
    pub message_type: NotificationMessageType,
    pub created_at_ms: i64,
    pub relative_time: String,
}

impl From<ui::SavedNotificationViewModel> for SavedNotificationViewModel {
    fn from(n: ui::SavedNotificationViewModel) -> Self {
        Self {
            id: n.id,
            title_key: n.title_key,
            title: n.title,
            message: n.message,
            message_type: n.message_type.into(),
            created_at_ms: n.created_at_ms,
            relative_time: n.relative_time,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct NotificationCenterSnapshot {
    pub revision: u64,
    pub loaded: bool,
    pub entries: Vec<SavedNotificationViewModel>,
    pub has_saved_notifications: bool,
}

impl From<ui::NotificationCenterSnapshot> for NotificationCenterSnapshot {
    fn from(s: ui::NotificationCenterSnapshot) -> Self {
        Self {
            revision: s.revision,
            loaded: s.loaded,
            entries: s.entries.into_iter().map(Into::into).collect(),
            has_saved_notifications: s.has_saved_notifications,
        }
    }
}

#[uniffi::export(with_foreign)]
pub trait NotificationCenterListener: Send + Sync {
    fn on_snapshot(&self, snapshot: NotificationCenterSnapshot);
}

pub(crate) struct NotificationCenterListenerBridge {
    pub(crate) foreign: Arc<dyn NotificationCenterListener>,
}

impl ui::NotificationCenterListener for NotificationCenterListenerBridge {
    fn on_snapshot(&self, snapshot: ui::NotificationCenterSnapshot) {
        self.foreign.on_snapshot(snapshot.into());
    }
}

#[derive(uniffi::Object)]
pub struct NotificationCenterSubscriptionHandle {
    pub(crate) inner: ui::NotificationCenterSubscriptionHandle,
}

#[uniffi::export]
impl NotificationCenterSubscriptionHandle {
    pub fn cancel(&self) {
        self.inner.cancel();
    }
}
