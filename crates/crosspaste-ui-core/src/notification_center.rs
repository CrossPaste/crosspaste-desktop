//! Persistent local notification history ("Notification Center").
//!
//! Port of Kotlin `com.crosspaste.notification.NotificationCenter`:
//! - Persists to `<user_dir>/notifications.json` via [`OneFilePersist`], matching Kotlin's JSON
//!   schema (`notifications`, `deliveredOnceKeys`) byte-for-byte.
//! - Quarantines corrupt JSON to `notifications.json.corrupt` before accepting new notices.
//! - Caps stored history at [`MAX_ENTRIES`] (100) newest-first while retaining `deliveredOnceKeys`
//!   across evictions, clears, and restarts.
//! - Publishes localized, revisioned snapshots to native UI shells.

use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crosspaste_app::persist::{OneFilePersist, ReadError};
use crosspaste_core::time::now_epoch_millis;
use serde::{Deserialize, Serialize};
use tokio::runtime::Handle;
use tokio::sync::watch;
use uuid::Uuid;

use crate::error::UiError;
use crate::i18n::{I18nCatalog, LocalizationService, TextArg};
use crate::notifications::{
    DEFAULT_NOTIFICATION_DURATION_MS, NotificationMessageType, NotificationService,
};
use crate::subscription::{dispatch_listener_blocking, wait_cancelled};

pub const NOTIFICATION_CENTER_FILE_NAME: &str = "notifications.json";
const MAX_ENTRIES: usize = 100;

/// Kotlin `UniversalClipboardHint` localization & deduplication keys.
pub const UNIVERSAL_CLIPBOARD_HINT_TITLE_KEY: &str = "universal_clipboard_hint_title";
pub const UNIVERSAL_CLIPBOARD_HINT_MESSAGE_KEY: &str = "universal_clipboard_hint_message";
pub const UNIVERSAL_CLIPBOARD_HINT_ONCE_KEY: &str = "universal_clipboard_hint";

/// Windows migrated Kotlin `useNetworkInterfaces` re-selection notice keys.
pub const LEGACY_NETWORK_INTERFACE_RESELECT_TITLE_KEY: &str =
    "legacy_network_interface_reselect_title";
pub const LEGACY_NETWORK_INTERFACE_RESELECT_MESSAGE_KEY: &str =
    "legacy_network_interface_reselect_message";
pub const LEGACY_NETWORK_INTERFACE_RESELECT_ONCE_PREFIX: &str =
    "legacy_network_interface_reselect:";

/// Persists a one-time notice in the Notification Center and emits a localized Warning toast
/// when migrated Kotlin JDK network interface names (`eth0`, `wlan1`, …) on Windows could not be
/// mapped unambiguously to Win32 adapters.
pub fn handle_legacy_network_interface_reselect(
    notification_center: &NotificationCenterService,
    notifications: &NotificationService,
    localization: &LocalizationService,
    unresolved_interfaces: &[String],
) -> bool {
    if unresolved_interfaces.is_empty() {
        return false;
    }
    let joined = unresolved_interfaces.join(", ");
    let mut sorted = unresolved_interfaces.to_vec();
    sorted.sort();
    sorted.dedup();
    let once_key = format!(
        "{LEGACY_NETWORK_INTERFACE_RESELECT_ONCE_PREFIX}{}",
        sorted.join(",")
    );
    let args = vec![joined.clone()];
    let saved = match notification_center.save(
        LEGACY_NETWORK_INTERFACE_RESELECT_TITLE_KEY,
        Some(LEGACY_NETWORK_INTERFACE_RESELECT_MESSAGE_KEY.to_owned()),
        NotificationMessageType::Warning,
        Some(once_key),
        args,
    ) {
        Ok(saved) => saved,
        Err(err) => {
            tracing::warn!(%err, "Failed to persist legacy network interface re-selection notice");
            return false;
        }
    };
    if !saved {
        return false;
    }

    let title = localization.translate(LEGACY_NETWORK_INTERFACE_RESELECT_TITLE_KEY, &[]);
    let message = localization.translate(
        LEGACY_NETWORK_INTERFACE_RESELECT_MESSAGE_KEY,
        &[TextArg {
            name: "interfaces".to_owned(),
            value: joined,
        }],
    );
    notifications.send(
        title,
        Some(message),
        NotificationMessageType::Warning,
        Some(DEFAULT_NOTIFICATION_DURATION_MS),
    );
    true
}

/// Handles a macOS Universal Clipboard event matching Kotlin `UniversalClipboardHint`:
/// when at least one paired Apple device exists, persists the one-time notice in the
/// Notification Center and emits a localized toast if this is the first delivery.
pub fn handle_universal_clipboard_hint(
    notification_center: &NotificationCenterService,
    notifications: &NotificationService,
    localization: &LocalizationService,
    has_apple_peer: bool,
) -> bool {
    if !has_apple_peer {
        return false;
    }
    let saved = match notification_center.save(
        UNIVERSAL_CLIPBOARD_HINT_TITLE_KEY,
        Some(UNIVERSAL_CLIPBOARD_HINT_MESSAGE_KEY.to_owned()),
        NotificationMessageType::Info,
        Some(UNIVERSAL_CLIPBOARD_HINT_ONCE_KEY.to_owned()),
        Vec::new(),
    ) {
        Ok(saved) => saved,
        Err(err) => {
            tracing::warn!(%err, "Failed to persist Universal Clipboard hint");
            return false;
        }
    };
    if !saved {
        return false;
    }

    let title = localization.translate(UNIVERSAL_CLIPBOARD_HINT_TITLE_KEY, &[]);
    let message = localization.translate(UNIVERSAL_CLIPBOARD_HINT_MESSAGE_KEY, &[]);
    notifications.send(
        title,
        Some(message),
        NotificationMessageType::Info,
        Some(DEFAULT_NOTIFICATION_DURATION_MS),
    );
    true
}

/// Kotlin-compatible `MessageType` serialization (`Error`, `Info`, `Success`, `Warning`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SavedNotificationType {
    Error,
    Info,
    Success,
    Warning,
}

impl From<NotificationMessageType> for SavedNotificationType {
    fn from(value: NotificationMessageType) -> Self {
        match value {
            NotificationMessageType::Error => Self::Error,
            NotificationMessageType::Info => Self::Info,
            NotificationMessageType::Success => Self::Success,
            NotificationMessageType::Warning => Self::Warning,
        }
    }
}

impl From<SavedNotificationType> for NotificationMessageType {
    fn from(value: SavedNotificationType) -> Self {
        match value {
            SavedNotificationType::Error => Self::Error,
            SavedNotificationType::Info => Self::Info,
            SavedNotificationType::Success => Self::Success,
            SavedNotificationType::Warning => Self::Warning,
        }
    }
}

/// Persisted record matching Kotlin `SavedNotification` JSON wire shape.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedNotificationRecord {
    pub id: String,
    pub title_key: String,
    pub message_key: Option<String>,
    pub message_type: SavedNotificationType,
    pub created_at: i64,
    #[serde(default)]
    pub message_args: Vec<String>,
}

/// Persisted JSON envelope matching Kotlin `NotificationHistory`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct NotificationHistory {
    #[serde(default)]
    notifications: Vec<SavedNotificationRecord>,
    #[serde(default)]
    delivered_once_keys: Vec<String>,
}

/// Localized saved notification item rendered by native Notification Center views.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedNotificationViewModel {
    pub id: String,
    pub title_key: String,
    pub title: String,
    pub message: Option<String>,
    pub message_type: NotificationMessageType,
    pub created_at_ms: i64,
    pub relative_time: String,
}

/// Observable snapshot of the Notification Center state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationCenterSnapshot {
    pub revision: u64,
    pub loaded: bool,
    pub entries: Vec<SavedNotificationViewModel>,
    pub has_saved_notifications: bool,
}

/// Callback receiving coalesced Notification Center snapshots.
pub trait NotificationCenterListener: Send + Sync + 'static {
    fn on_snapshot(&self, snapshot: NotificationCenterSnapshot);
}

/// Active Notification Center subscription. Dropping or calling [`Self::cancel`] stops delivery.
pub struct NotificationCenterSubscriptionHandle {
    cancelled: Arc<AtomicBool>,
    cancel_tx: Option<watch::Sender<bool>>,
}

impl NotificationCenterSubscriptionHandle {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        if let Some(tx) = &self.cancel_tx {
            let _ = tx.send(true);
        }
    }
}

impl Drop for NotificationCenterSubscriptionHandle {
    fn drop(&mut self) {
        self.cancel();
    }
}

struct CenterState {
    history: Option<NotificationHistory>,
}

/// Persistent Notification Center service owned by [`crate::AppHost`].
pub struct NotificationCenterService {
    storage: OneFilePersist,
    localization: Arc<LocalizationService>,
    state: Mutex<CenterState>,
    revision: AtomicU64,
    tx: watch::Sender<(u64, Option<Vec<SavedNotificationRecord>>)>,
    host_cancel_tx: watch::Sender<bool>,
    runtime: Handle,
}

impl NotificationCenterService {
    pub fn for_user_dir(
        user_dir: &Path,
        localization: Arc<LocalizationService>,
        runtime: Handle,
    ) -> Self {
        Self::new(
            OneFilePersist::new(user_dir.join(NOTIFICATION_CENTER_FILE_NAME)),
            localization,
            runtime,
        )
    }

    pub fn new(
        storage: OneFilePersist,
        localization: Arc<LocalizationService>,
        runtime: Handle,
    ) -> Self {
        let (tx, _) = watch::channel((0u64, None));
        let (host_cancel_tx, _) = watch::channel(false);
        Self {
            storage,
            localization,
            state: Mutex::new(CenterState { history: None }),
            revision: AtomicU64::new(0),
            tx,
            host_cancel_tx,
            runtime,
        }
    }

    /// Cancels all active subscriptions spawned by this service (called from `AppHost::shutdown`).
    pub fn shutdown(&self) {
        let _ = self.host_cancel_tx.send_replace(true);
    }

    /// Loads `notifications.json` from disk if not yet loaded, quarantining corrupt JSON.
    pub fn load(&self) -> Result<NotificationCenterSnapshot, UiError> {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let records = self.ensure_loaded_locked(&mut guard)?.notifications.clone();
        let rev = self.revision.load(Ordering::SeqCst);
        Ok(self.build_snapshot(rev, Some(&records)))
    }

    /// Saves a notification entry. Returns `Ok(false)` if `once_key` was already delivered before.
    pub fn save(
        &self,
        title_key: impl Into<String>,
        message_key: Option<String>,
        message_type: NotificationMessageType,
        once_key: Option<String>,
        message_args: Vec<String>,
    ) -> Result<bool, UiError> {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let current = self.ensure_loaded_locked(&mut guard)?.clone();

        if let Some(ref key) = once_key
            && current.delivered_once_keys.iter().any(|k| k == key)
        {
            return Ok(false);
        }

        let notice = SavedNotificationRecord {
            id: Uuid::new_v4().to_string(),
            title_key: title_key.into(),
            message_key,
            message_type: message_type.into(),
            created_at: now_epoch_millis(),
            message_args,
        };

        let mut updated_notifications =
            Vec::with_capacity((current.notifications.len() + 1).min(MAX_ENTRIES));
        updated_notifications.push(notice);
        updated_notifications.extend(
            current
                .notifications
                .into_iter()
                .take(MAX_ENTRIES.saturating_sub(1)),
        );

        let mut delivered_keys = current.delivered_once_keys;
        if let Some(key) = once_key {
            let set: HashSet<&str> = delivered_keys.iter().map(String::as_str).collect();
            if !set.contains(key.as_str()) {
                delivered_keys.push(key);
            }
        }

        let updated = NotificationHistory {
            notifications: updated_notifications,
            delivered_once_keys: delivered_keys,
        };
        self.commit_locked(&mut guard, updated)?;
        Ok(true)
    }

    /// Clears all saved notifications while keeping `deliveredOnceKeys` intact.
    pub fn clear_all(&self) -> Result<NotificationCenterSnapshot, UiError> {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let current = self.ensure_loaded_locked(&mut guard)?.clone();
        if !current.notifications.is_empty() {
            let updated = NotificationHistory {
                notifications: Vec::new(),
                delivered_once_keys: current.delivered_once_keys,
            };
            self.commit_locked(&mut guard, updated)?;
        }
        let rev = self.revision.load(Ordering::SeqCst);
        let records = guard.history.as_ref().map(|h| h.notifications.as_slice());
        Ok(self.build_snapshot(rev, records))
    }

    /// Returns the current snapshot localized in the active UI locale with fresh relative times.
    pub fn current_snapshot(&self) -> NotificationCenterSnapshot {
        let guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let rev = self.revision.load(Ordering::SeqCst);
        let records = guard.history.as_ref().map(|h| h.notifications.as_slice());
        self.build_snapshot(rev, records)
    }

    /// Subscribes `listener` to Notification Center changes.
    pub fn subscribe(
        &self,
        listener: Arc<dyn NotificationCenterListener>,
    ) -> NotificationCenterSubscriptionHandle {
        let mut rx = self.tx.subscribe();
        let initial_snapshot = self.current_snapshot();
        let localization = self.localization.clone();
        let (cancel_tx, mut cancel_rx) = watch::channel(false);
        let mut host_cancel_rx = self.host_cancel_tx.subscribe();
        let cancelled = Arc::new(AtomicBool::new(*host_cancel_rx.borrow()));
        if cancelled.load(Ordering::SeqCst) {
            return NotificationCenterSubscriptionHandle {
                cancelled,
                cancel_tx: None,
            };
        }
        let cancelled_clone = cancelled.clone();

        self.runtime.spawn(async move {
            if !dispatch_listener_blocking(
                &listener,
                &cancelled_clone,
                &mut cancel_rx,
                &mut host_cancel_rx,
                move |l| l.on_snapshot(initial_snapshot),
            )
            .await
            {
                return;
            }
            loop {
                let snap = tokio::select! {
                    biased;
                    _ = wait_cancelled(&mut cancel_rx) => break,
                    _ = wait_cancelled(&mut host_cancel_rx) => {
                        cancelled_clone.store(true, Ordering::SeqCst);
                        break;
                    }
                    changed = rx.changed() => {
                        if changed.is_err() || cancelled_clone.load(Ordering::SeqCst) {
                            break;
                        }
                        let (rev, records) = rx.borrow_and_update().clone();
                        build_snapshot_with_locale(
                            &localization.current_locale().locale,
                            rev,
                            records.as_deref(),
                            now_epoch_millis(),
                        )
                    }
                };
                if !dispatch_listener_blocking(
                    &listener,
                    &cancelled_clone,
                    &mut cancel_rx,
                    &mut host_cancel_rx,
                    move |l| l.on_snapshot(snap),
                )
                .await
                {
                    break;
                }
            }
        });

        NotificationCenterSubscriptionHandle {
            cancelled,
            cancel_tx: Some(cancel_tx),
        }
    }

    fn ensure_loaded_locked<'a>(
        &self,
        guard: &'a mut CenterState,
    ) -> Result<&'a NotificationHistory, UiError> {
        if guard.history.is_none() {
            let loaded = self.load_history_from_disk()?;
            self.publish_locked(guard, loaded);
        }
        Ok(guard.history.as_ref().expect("history populated above"))
    }

    fn load_history_from_disk(&self) -> Result<NotificationHistory, UiError> {
        match self.storage.read::<NotificationHistory>() {
            Ok(Some(history)) => Ok(history),
            Ok(None) => Ok(NotificationHistory::default()),
            Err(ReadError::Io(err)) => Err(UiError::InvalidInput(format!(
                "failed to read notification history: {err}"
            ))),
            Err(ReadError::Corrupt(err)) => {
                // Propagate quarantine failure so a later retry can recover without overwriting.
                let backup = self.storage.quarantine().map_err(|io_err| {
                    UiError::InvalidInput(format!(
                        "failed to quarantine corrupt notification history: {io_err}"
                    ))
                })?;
                tracing::warn!(
                    %err,
                    backup = ?backup,
                    "Notification history is corrupt; moved it aside"
                );
                Ok(NotificationHistory::default())
            }
        }
    }

    fn commit_locked(
        &self,
        guard: &mut CenterState,
        updated: NotificationHistory,
    ) -> Result<(), UiError> {
        self.storage.save(&updated).map_err(|err| {
            UiError::InvalidInput(format!("failed to save notification history: {err}"))
        })?;
        self.publish_locked(guard, updated);
        Ok(())
    }

    fn publish_locked(&self, guard: &mut CenterState, updated: NotificationHistory) {
        let records = updated.notifications.clone();
        guard.history = Some(updated);
        let rev = self.revision.fetch_add(1, Ordering::SeqCst) + 1;
        let _ = self.tx.send((rev, Some(records)));
    }

    fn build_snapshot(
        &self,
        revision: u64,
        records: Option<&[SavedNotificationRecord]>,
    ) -> NotificationCenterSnapshot {
        build_snapshot_with_locale(
            &self.localization.current_locale().locale,
            revision,
            records,
            now_epoch_millis(),
        )
    }
}

fn build_snapshot_with_locale(
    locale: &str,
    revision: u64,
    records: Option<&[SavedNotificationRecord]>,
    now_ms: i64,
) -> NotificationCenterSnapshot {
    let Some(records) = records else {
        return NotificationCenterSnapshot {
            revision,
            loaded: false,
            entries: Vec::new(),
            has_saved_notifications: false,
        };
    };

    let catalog = I18nCatalog::global();
    let entries: Vec<SavedNotificationViewModel> = records
        .iter()
        .map(|record| {
            let title = catalog.translate(locale, &record.title_key, &[]);
            let message = record
                .message_key
                .as_deref()
                .map(|key| catalog.translate_positional(locale, key, &record.message_args));
            let relative_time = catalog
                .format_relative_time(locale, record.created_at, now_ms)
                .label;
            SavedNotificationViewModel {
                id: record.id.clone(),
                title_key: record.title_key.clone(),
                title,
                message,
                message_type: record.message_type.into(),
                created_at_ms: record.created_at,
                relative_time,
            }
        })
        .collect();
    let has_saved_notifications = !entries.is_empty();
    NotificationCenterSnapshot {
        revision,
        loaded: true,
        entries,
        has_saved_notifications,
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use super::*;

    fn make_center(dir: &Path, rt: &Handle, locale: &str) -> NotificationCenterService {
        let localization = Arc::new(LocalizationService::new(Some(locale), rt.clone()));
        NotificationCenterService::for_user_dir(dir, localization, rt.clone())
    }

    #[test]
    fn saved_notifications_reload_newest_first_with_details() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let center = make_center(dir.path(), rt.handle(), "en");

        assert!(
            center
                .save("first", None, NotificationMessageType::Info, None, vec![])
                .unwrap()
        );
        assert!(
            center
                .save(
                    "second",
                    Some("details".into()),
                    NotificationMessageType::Warning,
                    None,
                    vec![],
                )
                .unwrap()
        );

        let reopened = make_center(dir.path(), rt.handle(), "en");
        let snap = reopened.load().unwrap();
        assert!(snap.loaded);
        assert!(snap.has_saved_notifications);
        let keys: Vec<&str> = snap.entries.iter().map(|e| e.title_key.as_str()).collect();
        assert_eq!(keys, vec!["second", "first"]);
        assert_eq!(
            snap.entries[0].message_type,
            NotificationMessageType::Warning
        );
    }

    #[test]
    fn clearing_persists_and_preserves_delivered_once_keys() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let center = make_center(dir.path(), rt.handle(), "en");

        assert!(
            center
                .save(
                    "first",
                    None,
                    NotificationMessageType::Info,
                    Some("once".into()),
                    vec![],
                )
                .unwrap()
        );
        let cleared = center.clear_all().unwrap();
        assert!(!cleared.has_saved_notifications);
        assert!(cleared.entries.is_empty());

        let reopened = make_center(dir.path(), rt.handle(), "en");
        assert!(reopened.load().unwrap().entries.is_empty());
        assert!(
            !reopened
                .save(
                    "first",
                    None,
                    NotificationMessageType::Info,
                    Some("once".into()),
                    vec![],
                )
                .unwrap()
        );
        assert!(
            reopened
                .save(
                    "other",
                    None,
                    NotificationMessageType::Info,
                    Some("another".into()),
                    vec![],
                )
                .unwrap()
        );
        let snap = reopened.current_snapshot();
        assert_eq!(snap.entries.len(), 1);
        assert_eq!(snap.entries[0].title_key, "other");
    }

    #[test]
    fn unreadable_schema_is_quarantined_before_accepting_new_notices() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let history_file = dir.path().join(NOTIFICATION_CENTER_FILE_NAME);
        let backup_file = dir.path().join("notifications.json.corrupt");
        let corrupt = r#"{"notifications":[{"id":"legacy"}]}"#;
        fs::write(&history_file, corrupt).unwrap();

        let center = make_center(dir.path(), rt.handle(), "en");
        let snap = center.load().unwrap();
        assert!(snap.entries.is_empty());
        assert_eq!(fs::read_to_string(&backup_file).unwrap(), corrupt);
        assert!(!history_file.exists());

        assert!(
            center
                .save(
                    "recovered",
                    None,
                    NotificationMessageType::Info,
                    Some("new-notice".into()),
                    vec![],
                )
                .unwrap()
        );
        let reopened = make_center(dir.path(), rt.handle(), "en");
        let snap2 = reopened.load().unwrap();
        assert_eq!(snap2.entries.len(), 1);
        assert_eq!(snap2.entries[0].title_key, "recovered");
    }

    #[test]
    fn evicting_old_notices_keeps_delivery_keys_and_caps_at_100() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let center = make_center(dir.path(), rt.handle(), "en");

        assert!(
            center
                .save(
                    "old",
                    None,
                    NotificationMessageType::Info,
                    Some("once".into()),
                    vec![],
                )
                .unwrap()
        );
        for i in 0..100 {
            center
                .save(
                    format!("entry-{i}"),
                    None,
                    NotificationMessageType::Info,
                    None,
                    vec![],
                )
                .unwrap();
        }

        let reopened = make_center(dir.path(), rt.handle(), "en");
        let snap = reopened.load().unwrap();
        assert_eq!(snap.entries.len(), 100);
        assert_eq!(snap.entries[0].title_key, "entry-99");
        assert_eq!(snap.entries[99].title_key, "entry-0");
        assert!(
            !reopened
                .save(
                    "old",
                    None,
                    NotificationMessageType::Info,
                    Some("once".into()),
                    vec![],
                )
                .unwrap()
        );
    }

    #[test]
    fn loads_legacy_kotlin_json_without_message_args_and_formats_positional_args() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let history_file: PathBuf = dir.path().join(NOTIFICATION_CENTER_FILE_NAME);
        fs::write(
            &history_file,
            r#"{
              "notifications": [
                {
                  "id": "legacy",
                  "titleKey": "ocr_no_language_loaded",
                  "messageKey": null,
                  "messageType": "Warning",
                  "createdAt": 1000
                }
              ],
              "deliveredOnceKeys": ["ocr.no_language_loaded"]
            }"#,
        )
        .unwrap();

        let center = make_center(dir.path(), rt.handle(), "en");
        let snap = center.load().unwrap();
        assert_eq!(snap.entries.len(), 1);
        assert_eq!(snap.entries[0].id, "legacy");
        assert_eq!(snap.entries[0].title, "No language pack loaded");
        assert!(
            !center
                .save(
                    "ocr_no_language_loaded",
                    None,
                    NotificationMessageType::Warning,
                    Some("ocr.no_language_loaded".into()),
                    vec![],
                )
                .unwrap()
        );

        assert!(
            center
                .save(
                    "notification_center",
                    Some("relative_minutes_ago".into()),
                    NotificationMessageType::Info,
                    None,
                    vec!["5".into()],
                )
                .unwrap()
        );
        let zh_center = make_center(dir.path(), rt.handle(), "zh");
        let zh_snap = zh_center.load().unwrap();
        assert_eq!(zh_snap.entries[0].message.as_deref(), Some("5 分钟前"));
    }

    #[test]
    fn legacy_network_interface_reselect_persists_once_per_signature_and_localizes() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let localization = Arc::new(LocalizationService::new(Some("en"), rt.handle().clone()));
        let center = NotificationCenterService::for_user_dir(
            dir.path(),
            localization.clone(),
            rt.handle().clone(),
        );
        let toasts = NotificationService::new(rt.handle().clone());

        assert!(!handle_legacy_network_interface_reselect(
            &center,
            &toasts,
            &localization,
            &[],
        ));

        let unresolved = vec!["eth1".to_owned()];
        assert!(handle_legacy_network_interface_reselect(
            &center,
            &toasts,
            &localization,
            &unresolved,
        ));
        // Second call with the same unresolved signature is deduplicated.
        assert!(!handle_legacy_network_interface_reselect(
            &center,
            &toasts,
            &localization,
            &unresolved,
        ));

        let snap = center.load().unwrap();
        assert_eq!(snap.entries.len(), 1);
        assert_eq!(
            snap.entries[0].title_key,
            LEGACY_NETWORK_INTERFACE_RESELECT_TITLE_KEY
        );
        assert!(
            snap.entries[0]
                .message
                .as_deref()
                .unwrap_or_default()
                .contains("eth1")
        );
    }
}
