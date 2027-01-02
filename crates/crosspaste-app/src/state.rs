//! Internal runtime state (`AppState`, persisted in `state.json` v1) separated from user
//! preferences (`config.json`).
//!
//! Holds high-frequency cursors (`lastPasteboardChangeCount`), one-time prompt/badge flags
//! (`lastSeenChangelogVersion`, macOS onboarding prompts, iOS share tip), Windows network
//! diagnosis dismissal fingerprints, and Linux Wayland RemoteDesktop restore tokens.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use indexmap::IndexMap;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use tokio::sync::watch;

use crate::account::StoredCloudSession;
use crate::persist::{AtomicJsonFile, LoadOrResetOutcome};

pub const STATE_FILE_NAME: &str = "state.json";
pub const STATE_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AppState {
    #[serde(default = "default_state_schema_version")]
    pub schema_version: u32,
    /// Last observed pasteboard change count (macOS/mobile cursor; `-1` when unset).
    #[serde(default = "default_last_pasteboard_change_count")]
    pub last_pasteboard_change_count: i64,
    /// Highest app version whose changelog the user has already dismissed/viewed.
    #[serde(default)]
    pub last_seen_changelog_version: String,
    /// Persisted CrossPaste Cloud session metadata (no tokens or private keys).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_lenient_cloud_session"
    )]
    pub cloud_session: Option<StoredCloudSession>,
    /// Unix epoch milliseconds when this CrossPaste installation was first observed.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_lenient_optional_i64"
    )]
    pub first_seen_at_ms: Option<i64>,
    /// Dismissal, badge, and one-time notice state for CrossMouse discovery prompts.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_lenient_crossmouse_promo"
    )]
    pub crossmouse_promo: Option<CrossMousePromoState>,
    #[serde(default)]
    pub platform: PlatformState,
    #[serde(flatten)]
    pub extra: IndexMap<String, Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CrossMousePromoState {
    /// User dismissed CrossMouse promotion (closed top notice or Devices banner), permanently
    /// silencing proactive notices, the Devices banner, and the Extensions/Plugins red dot while
    /// keeping the silent Plugins page entry card.
    #[serde(default)]
    pub permanently_dismissed: bool,
    /// User dismissed the "You already own CrossMouse" utility prompt (closed owned top notice or
    /// Devices banner).
    #[serde(default)]
    pub owned_prompt_dismissed: bool,
    /// User has visited the Plugins page at least once, permanently clearing the Extensions /
    /// Plugins sidebar red-dot badge.
    #[serde(default)]
    pub plugins_page_viewed: bool,
    /// User has enabled CrossMouse (`com.crosspaste.mouse`) at least once; manually disabling it
    /// afterwards keeps the sidebar badge, Devices banner, and top notice silent.
    #[serde(default)]
    pub ever_enabled: bool,
    /// Multi-desktop connection triggered the Main Window top notice; persisted so if the Main
    /// Window was hidden/minimized or busy in pairing, it presents on the next open without
    /// stealing focus.
    #[serde(default)]
    pub main_window_notice_pending: bool,
    /// Once-in-a-lifetime Main Window top notice has been completed (closed via `×` or primary
    /// CTA clicked) and must never appear again.
    #[serde(default)]
    pub main_window_notice_completed: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PlatformState {
    pub macos: MacosState,
    pub windows: WindowsState,
    pub linux: LinuxState,
    pub android: AndroidState,
    pub ios: IosState,
    #[serde(flatten)]
    pub extra: IndexMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MacosState {
    #[serde(default = "default_true")]
    pub show_grant_accessibility: bool,
    #[serde(default = "default_true")]
    pub show_install_cli_prompt: bool,
    /// Set when a brand-new first launch failed to register `SMAppService.mainApp` (for example,
    /// when launched from a mounted DMG or App Translocation) so the next launch retries initial
    /// registration instead of treating `NotRegistered` as a manual System Settings disable.
    #[serde(default, skip_serializing_if = "is_false")]
    pub pending_login_item_registration: bool,
    #[serde(flatten)]
    pub extra: IndexMap<String, Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WindowsState {
    #[serde(default)]
    pub network_blocking_dismissed_fingerprint: String,
    #[serde(flatten)]
    pub extra: IndexMap<String, Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LinuxState {
    #[serde(default)]
    pub remote_desktop_restore_token: String,
    #[serde(flatten)]
    pub extra: IndexMap<String, Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AndroidState {
    #[serde(flatten)]
    pub extra: IndexMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct IosState {
    #[serde(default = "default_true")]
    pub show_share_sync_tip: bool,
    #[serde(flatten)]
    pub extra: IndexMap<String, Value>,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            schema_version: STATE_SCHEMA_VERSION,
            last_pasteboard_change_count: default_last_pasteboard_change_count(),
            last_seen_changelog_version: String::new(),
            cloud_session: None,
            first_seen_at_ms: None,
            crossmouse_promo: None,
            platform: PlatformState::default(),
            extra: IndexMap::new(),
        }
    }
}

impl Default for MacosState {
    fn default() -> Self {
        Self {
            show_grant_accessibility: true,
            show_install_cli_prompt: true,
            pending_login_item_registration: false,
            extra: IndexMap::new(),
        }
    }
}

impl Default for IosState {
    fn default() -> Self {
        Self {
            show_share_sync_tip: true,
            extra: IndexMap::new(),
        }
    }
}

fn default_state_schema_version() -> u32 {
    STATE_SCHEMA_VERSION
}

fn default_last_pasteboard_change_count() -> i64 {
    -1
}

fn default_true() -> bool {
    true
}

/// Decodes `cloudSession` leniently so a corrupted or incompatible entry falls back to signed-out
/// rather than quarantining the entire `state.json`.
fn deserialize_lenient_cloud_session<'de, D>(
    deserializer: D,
) -> Result<Option<StoredCloudSession>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = Option::<Value>::deserialize(deserializer)?;
    let Some(value) = raw else {
        return Ok(None);
    };
    match serde_json::from_value::<StoredCloudSession>(value) {
        Ok(session) => Ok(Some(session)),
        Err(error) => {
            tracing::error!(%error, "Unreadable cloudSession in state.json; treating as signed out");
            Ok(None)
        }
    }
}

/// Decodes an optional positive epoch timestamp leniently so corrupted values do not quarantine
/// the entire `state.json`.
fn deserialize_lenient_optional_i64<'de, D>(deserializer: D) -> Result<Option<i64>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = Option::<Value>::deserialize(deserializer)?;
    let Some(value) = raw else {
        return Ok(None);
    };
    match value.as_i64() {
        Some(ts) if ts > 0 => Ok(Some(ts)),
        _ => {
            tracing::warn!("Unreadable firstSeenAtMs in state.json; ignoring");
            Ok(None)
        }
    }
}

/// Decodes `crossmousePromo` leniently so corrupted or incompatible entries fall back to defaults
/// rather than quarantining the entire `state.json`.
fn deserialize_lenient_crossmouse_promo<'de, D>(
    deserializer: D,
) -> Result<Option<CrossMousePromoState>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = Option::<Value>::deserialize(deserializer)?;
    let Some(value) = raw else {
        return Ok(None);
    };
    match serde_json::from_value::<CrossMousePromoState>(value) {
        Ok(promo) => Ok(Some(promo)),
        Err(error) => {
            tracing::warn!(%error, "Unreadable crossmousePromo in state.json; resetting to defaults");
            Ok(None)
        }
    }
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// Decodes a JSON [`Value`] into [`AppState`], validating it is an object with an explicit
/// `schemaVersion >= 1`. Future versions (`schemaVersion > STATE_SCHEMA_VERSION`) are preserved
/// verbatim alongside any unknown keys.
pub fn decode_app_state_value(value: Value) -> Result<AppState, String> {
    let Some(map) = value.as_object() else {
        return Err("state root must be a JSON object".into());
    };
    let Some(version_val) = map.get("schemaVersion") else {
        return Err("missing required field schemaVersion".into());
    };
    let Some(version) = version_val.as_u64() else {
        return Err("schemaVersion must be an integer >= 1".into());
    };
    if version < u64::from(STATE_SCHEMA_VERSION) || u32::try_from(version).is_err() {
        return Err(format!("invalid state schemaVersion {version}"));
    }
    let state: AppState = serde_json::from_value(value).map_err(|e| e.to_string())?;
    Ok(state)
}

pub fn encode_app_state_value(state: &AppState) -> io::Result<Value> {
    serde_json::to_value(state).map_err(io::Error::other)
}

/// Abstract persistence backend for [`AppState`].
pub trait StateStore: Send + Sync {
    fn load(&self) -> io::Result<AppState>;

    fn update(
        &self,
        mutator: &mut (dyn FnMut(&mut AppState) -> io::Result<()> + Send),
    ) -> io::Result<AppState>;
}

/// Cross-process atomic `state.json` implementation of [`StateStore`].
pub struct JsonStateStore {
    file: AtomicJsonFile,
}

impl JsonStateStore {
    pub fn new(path: PathBuf) -> Self {
        Self {
            file: AtomicJsonFile::new(path),
        }
    }

    pub fn for_user_dir(user_dir: &Path) -> Self {
        Self::new(user_dir.join(STATE_FILE_NAME))
    }

    pub fn path(&self) -> &Path {
        self.file.path()
    }

    pub fn exists(&self) -> bool {
        self.file.exists() || self.file.bak_path().exists()
    }

    /// Saves an initial or migrated state snapshot atomically.
    pub fn save(&self, state: &AppState) -> io::Result<()> {
        let value = encode_app_state_value(state)?;
        self.file.save_raw(&value)
    }

    /// Reads `state.json` without modifying disk or quarantining corrupt files.
    ///
    /// Falls back to `state.json.bak` on missing, syntactically corrupt, or schema-invalid
    /// primary files.
    pub fn load_readonly(&self) -> AppState {
        match self.file.read_typed_readonly(decode_app_state_value) {
            Ok(Some(state)) => state,
            Ok(None) => AppState::default(),
            Err(err) => {
                tracing::error!(
                    "failed to read app state {} ({err}); using defaults without modifying disk",
                    self.file.path().display()
                );
                AppState::default()
            }
        }
    }
}

impl StateStore for JsonStateStore {
    fn load(&self) -> io::Result<AppState> {
        match self.file.load_or_recover_or_reset(
            decode_app_state_value,
            AppState::default,
            encode_app_state_value,
        ) {
            Ok(LoadOrResetOutcome::Loaded(state)) => Ok(state),
            Ok(LoadOrResetOutcome::Missing) => Ok(AppState::default()),
            Ok(LoadOrResetOutcome::RecoveredFromBackup {
                value,
                corrupt_backup,
                reason,
            }) => {
                tracing::warn!(
                    "app state {} was corrupt ({reason}); quarantined to {} and recovered from backup",
                    self.file.path().display(),
                    corrupt_backup
                        .as_deref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_default()
                );
                Ok(value)
            }
            Ok(LoadOrResetOutcome::ResetToDefault {
                value,
                corrupt_backup,
                reason,
            }) => {
                tracing::error!(
                    "app state {} is corrupt ({reason}); backed it up to {} and reset to defaults",
                    self.file.path().display(),
                    corrupt_backup
                        .as_deref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_default()
                );
                Ok(value)
            }
            Err(e) => {
                tracing::error!(
                    "failed to read app state {} ({e})",
                    self.file.path().display()
                );
                Err(e)
            }
        }
    }

    fn update(
        &self,
        mutator: &mut (dyn FnMut(&mut AppState) -> io::Result<()> + Send),
    ) -> io::Result<AppState> {
        let (updated, meta) = self.file.update_typed(
            decode_app_state_value,
            AppState::default,
            encode_app_state_value,
            |mut current| {
                mutator(&mut current)?;
                let snapshot = current.clone();
                Ok((current, snapshot))
            },
        )?;
        if let Some(reason) = meta.corrupt_reason {
            let backup = meta
                .corrupt_backup
                .as_deref()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            if meta.recovered_from_backup {
                tracing::warn!(
                    "app state {} was corrupt ({reason}); quarantined to {backup} and recovered from backup before applying update",
                    self.file.path().display()
                );
            } else {
                tracing::error!(
                    "app state {} is corrupt ({reason}); backed it up to {backup} before applying update",
                    self.file.path().display()
                );
            }
        }
        Ok(updated)
    }
}

/// Observable in-process runtime state manager, independent of [`crate::config::ConfigManager`]
/// so frequent runtime cursor updates never rewrite `config.json` or wake settings-only watchers.
pub struct StateManager {
    store: Arc<dyn StateStore>,
    update_lock: Mutex<()>,
    tx: watch::Sender<(u64, AppState)>,
}

impl StateManager {
    pub fn new(store: Arc<dyn StateStore>, initial: AppState) -> Self {
        let (tx, _) = watch::channel((1, initial));
        Self {
            store,
            update_lock: Mutex::new(()),
            tx,
        }
    }

    pub fn for_user_dir(user_dir: &Path, initial: AppState) -> Self {
        Self::new(Arc::new(JsonStateStore::for_user_dir(user_dir)), initial)
    }

    pub fn current(&self) -> AppState {
        self.tx.borrow().1.clone()
    }

    pub fn current_with_revision(&self) -> (u64, AppState) {
        self.tx.borrow().clone()
    }

    pub fn subscribe(&self) -> watch::Receiver<(u64, AppState)> {
        self.tx.subscribe()
    }

    pub fn update<F>(&self, mutate: F) -> io::Result<AppState>
    where
        F: FnOnce(&mut AppState) + Send,
    {
        self.try_update_with_revision(|state| {
            mutate(state);
            Ok(())
        })
        .map(|(_, state)| state)
    }

    pub fn update_with_revision<F>(&self, mutate: F) -> io::Result<(u64, AppState)>
    where
        F: FnOnce(&mut AppState) + Send,
    {
        self.try_update_with_revision(|state| {
            mutate(state);
            Ok(())
        })
    }

    pub fn try_update_with_revision<F>(&self, mutate: F) -> io::Result<(u64, AppState)>
    where
        F: FnOnce(&mut AppState) -> io::Result<()> + Send,
    {
        let _guard = self
            .update_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut mutate = Some(mutate);
        let mut thunk = |state: &mut AppState| -> io::Result<()> {
            (mutate.take().expect("state mutator called once"))(state)
        };
        let updated = self.store.update(&mut thunk)?;
        let next_rev = self.tx.borrow().0.saturating_add(1);
        self.tx.send_replace((next_rev, updated.clone()));
        Ok((next_rev, updated))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_all_state_fields_and_preserves_future_schema_and_unknown_keys() {
        let dir = tempfile::tempdir().unwrap();
        let store = JsonStateStore::for_user_dir(dir.path());
        std::fs::write(
            store.path(),
            r#"{
                "schemaVersion": 99,
                "lastPasteboardChangeCount": 42,
                "lastSeenChangelogVersion": "3.1.0",
                "futureTopLevel": true,
                "platform": {
                    "macos": {
                        "showGrantAccessibility": false,
                        "showInstallCliPrompt": false,
                        "futureMacFlag": "keep"
                    },
                    "windows": {
                        "networkBlockingDismissedFingerprint": "PUBLIC|false"
                    },
                    "linux": {
                        "remoteDesktopRestoreToken": "tok-1"
                    },
                    "ios": {
                        "showShareSyncTip": false
                    }
                }
            }"#,
        )
        .unwrap();

        let loaded = store.load().unwrap();
        assert_eq!(loaded.schema_version, 99);
        assert_eq!(loaded.last_pasteboard_change_count, 42);
        assert_eq!(loaded.last_seen_changelog_version, "3.1.0");
        assert!(!loaded.platform.macos.show_grant_accessibility);
        assert!(!loaded.platform.macos.show_install_cli_prompt);
        assert_eq!(
            loaded
                .platform
                .windows
                .network_blocking_dismissed_fingerprint,
            "PUBLIC|false"
        );
        assert_eq!(loaded.platform.linux.remote_desktop_restore_token, "tok-1");
        assert!(!loaded.platform.ios.show_share_sync_tip);

        let manager = StateManager::new(Arc::new(store), loaded);
        let updated = manager
            .update(|s| {
                s.last_pasteboard_change_count = 43;
            })
            .unwrap();
        assert_eq!(updated.schema_version, 99);
        assert_eq!(updated.last_pasteboard_change_count, 43);

        let raw: Value = serde_json::from_str(
            &std::fs::read_to_string(dir.path().join(STATE_FILE_NAME)).unwrap(),
        )
        .unwrap();
        assert_eq!(raw["schemaVersion"], 99);
        assert_eq!(raw["lastPasteboardChangeCount"], 43);
        assert_eq!(raw["futureTopLevel"], true);
        assert_eq!(raw["platform"]["macos"]["futureMacFlag"], "keep");
    }

    #[test]
    fn corrupt_state_recovers_from_backup() {
        let dir = tempfile::tempdir().unwrap();
        let store = JsonStateStore::for_user_dir(dir.path());
        store
            .update(&mut |s| {
                s.last_pasteboard_change_count = 10;
                Ok(())
            })
            .unwrap();
        store
            .update(&mut |s| {
                s.last_pasteboard_change_count = 20;
                Ok(())
            })
            .unwrap();

        std::fs::write(store.path(), "{ broken state").unwrap();
        let recovered = store.load().unwrap();
        assert_eq!(recovered.last_pasteboard_change_count, 10);
        assert!(dir.path().join("state.json.corrupt").is_file());

        // Missing `schemaVersion` (`{}`) and schema-invalid primary fall back to `.bak` on both
        // readonly and owner paths.
        std::fs::write(
            store.path(),
            br#"{"schemaVersion":1,"lastPasteboardChangeCount":"bad"}"#,
        )
        .unwrap();
        assert_eq!(store.load_readonly().last_pasteboard_change_count, 10);
        std::fs::write(store.path(), b"{}").unwrap();
        assert_eq!(store.load().unwrap().last_pasteboard_change_count, 10);
    }

    #[test]
    fn crossmouse_promo_state_round_trips_and_decodes_corrupt_entries_leniently() {
        // Default AppState must omit optional CrossMouse promo keys to keep migration goldens exact.
        let default_json = encode_app_state_value(&AppState::default()).unwrap();
        assert!(default_json.get("firstSeenAtMs").is_none());
        assert!(default_json.get("crossmousePromo").is_none());

        let dir = tempfile::tempdir().unwrap();
        let store = JsonStateStore::for_user_dir(dir.path());
        store
            .update(&mut |s| {
                s.first_seen_at_ms = Some(1_700_000_000_000);
                s.crossmouse_promo = Some(CrossMousePromoState {
                    permanently_dismissed: true,
                    owned_prompt_dismissed: true,
                    plugins_page_viewed: true,
                    ever_enabled: true,
                    main_window_notice_pending: false,
                    main_window_notice_completed: true,
                });
                Ok(())
            })
            .unwrap();

        let loaded = store.load().unwrap();
        assert_eq!(loaded.first_seen_at_ms, Some(1_700_000_000_000));
        assert_eq!(
            loaded.crossmouse_promo,
            Some(CrossMousePromoState {
                permanently_dismissed: true,
                owned_prompt_dismissed: true,
                plugins_page_viewed: true,
                ever_enabled: true,
                main_window_notice_pending: false,
                main_window_notice_completed: true,
            })
        );

        // Legacy state.json carrying obsolete `lastShownMajorVersion` deserializes cleanly.
        std::fs::write(
            store.path(),
            r#"{
                "schemaVersion": 1,
                "crossmousePromo": {
                    "permanentlyDismissed": true,
                    "lastShownMajorVersion": 3,
                    "ownedPromptDismissed": false
                }
            }"#,
        )
        .unwrap();
        let legacy = store.load().unwrap();
        assert_eq!(
            legacy.crossmouse_promo,
            Some(CrossMousePromoState {
                permanently_dismissed: true,
                owned_prompt_dismissed: false,
                plugins_page_viewed: false,
                ever_enabled: false,
                main_window_notice_pending: false,
                main_window_notice_completed: false,
            })
        );

        // Corrupt promo / timestamp fields degrade cleanly without quarantining state.json.
        std::fs::write(
            store.path(),
            r#"{
                "schemaVersion": 1,
                "lastPasteboardChangeCount": 7,
                "firstSeenAtMs": "not-a-number",
                "crossmousePromo": "invalid"
            }"#,
        )
        .unwrap();
        let lenient = store.load().unwrap();
        assert_eq!(lenient.last_pasteboard_change_count, 7);
        assert_eq!(lenient.first_seen_at_ms, None);
        assert_eq!(lenient.crossmouse_promo, None);
    }
}
