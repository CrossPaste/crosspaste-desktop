use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crosspaste_app::shortcut_keys::{
    ShortcutAction as AppShortcutAction, ShortcutKeySpec, ShortcutKeysManager, ShortcutKeysState,
    ShortcutPlatform, ShortcutUpdateOutcome, key_catalog,
};
use tokio::runtime::Handle;
use tokio::sync::watch;

use crate::error::UiError;
use crate::subscription::{dispatch_listener_blocking, wait_cancelled};

/// Global shortcut action matching Kotlin `DesktopShortcutKeys`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ShortcutAction {
    Paste,
    PastePlainText,
    PastePrimaryType,
    PasteLocalLast,
    PasteRemoteLast,
    ShowMain,
    ShowSearch,
    ShowPastePanel,
    HideWindow,
    TogglePasteboardMonitoring,
    ToggleEncrypt,
}

impl ShortcutAction {
    pub const fn as_key(self) -> &'static str {
        match self {
            Self::Paste => "paste",
            Self::PastePlainText => "paste_plain_text",
            Self::PastePrimaryType => "paste_primary_type",
            Self::PasteLocalLast => "paste_local_last",
            Self::PasteRemoteLast => "paste_remote_last",
            Self::ShowMain => "show_main",
            Self::ShowSearch => "show_search",
            Self::ShowPastePanel => "show_paste_panel",
            Self::HideWindow => "hide_window",
            Self::TogglePasteboardMonitoring => "toggle_pasteboard_monitoring",
            Self::ToggleEncrypt => "toggle_encrypt",
        }
    }
}

impl From<AppShortcutAction> for ShortcutAction {
    fn from(action: AppShortcutAction) -> Self {
        match action {
            AppShortcutAction::Paste => Self::Paste,
            AppShortcutAction::PastePlainText => Self::PastePlainText,
            AppShortcutAction::PastePrimaryType => Self::PastePrimaryType,
            AppShortcutAction::PasteLocalLast => Self::PasteLocalLast,
            AppShortcutAction::PasteRemoteLast => Self::PasteRemoteLast,
            AppShortcutAction::ShowMain => Self::ShowMain,
            AppShortcutAction::ShowSearch => Self::ShowSearch,
            AppShortcutAction::ShowPastePanel => Self::ShowPastePanel,
            AppShortcutAction::HideWindow => Self::HideWindow,
            AppShortcutAction::TogglePasteboardMonitoring => Self::TogglePasteboardMonitoring,
            AppShortcutAction::ToggleEncrypt => Self::ToggleEncrypt,
        }
    }
}

impl From<ShortcutAction> for AppShortcutAction {
    fn from(action: ShortcutAction) -> Self {
        match action {
            ShortcutAction::Paste => Self::Paste,
            ShortcutAction::PastePlainText => Self::PastePlainText,
            ShortcutAction::PastePrimaryType => Self::PastePrimaryType,
            ShortcutAction::PasteLocalLast => Self::PasteLocalLast,
            ShortcutAction::PasteRemoteLast => Self::PasteRemoteLast,
            ShortcutAction::ShowMain => Self::ShowMain,
            ShortcutAction::ShowSearch => Self::ShowSearch,
            ShortcutAction::ShowPastePanel => Self::ShowPastePanel,
            ShortcutAction::HideWindow => Self::HideWindow,
            ShortcutAction::TogglePasteboardMonitoring => Self::TogglePasteboardMonitoring,
            ShortcutAction::ToggleEncrypt => Self::ToggleEncrypt,
        }
    }
}

/// Which global paste shortcut is being prepared for clipboard write + simulated paste.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortcutPasteKind {
    PlainText,
    PrimaryType,
    LocalLast,
    RemoteLast,
}

/// Single key in a shortcut combination, ready for native rendering and OS hotkey registration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutKeyViewModel {
    /// Persisted virtual key code (`VC_*` in `shortcut-keys.properties`).
    pub code: i32,
    /// Platform-native virtual key code (macOS Carbon `kVK_*`, Win32 `VK_*`, X11 keycode).
    pub raw_code: u32,
    /// Keycap label (e.g. `"⌘"`, `"⇧"`, `"Space"`, `"Esc"`).
    pub label: String,
    /// Whether this key is one of the 4 modifier keys.
    pub is_modifier: bool,
}

impl From<&ShortcutKeySpec> for ShortcutKeyViewModel {
    fn from(spec: &ShortcutKeySpec) -> Self {
        Self {
            code: spec.code,
            raw_code: spec.raw_code,
            label: spec.name.to_owned(),
            is_modifier: spec.is_modifier,
        }
    }
}

impl From<ShortcutKeySpec> for ShortcutKeyViewModel {
    fn from(spec: ShortcutKeySpec) -> Self {
        Self::from(&spec)
    }
}

/// Persisted shortcut binding for a single action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutBindingViewModel {
    pub action: ShortcutAction,
    pub keys: Vec<ShortcutKeyViewModel>,
    /// True if a hand-edited or legacy properties file bound this non-`paste` action to the same
    /// combination as `paste`; shells must skip dispatching it (issue #4500).
    pub has_reserved_paste_conflict: bool,
}

/// Revisioned snapshot of all configured global shortcuts for the active desktop platform.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutsSnapshot {
    pub revision: u64,
    pub bindings: Vec<ShortcutBindingViewModel>,
}

/// Outcome of updating a single shortcut binding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShortcutUpdateResult {
    Updated { snapshot: ShortcutsSnapshot },
    ReservedForPaste,
    AlreadyAssigned { conflicting_action: ShortcutAction },
}

/// Callback receiving coalesced [`ShortcutsSnapshot`] updates.
pub trait ShortcutsListener: Send + Sync + 'static {
    fn on_snapshot(&self, snapshot: ShortcutsSnapshot);
}

/// Cancels a shortcuts subscription when dropped or when [`Self::cancel`] is called.
pub struct ShortcutsSubscriptionHandle {
    cancelled: Arc<AtomicBool>,
    cancel_tx: Option<watch::Sender<bool>>,
}

impl ShortcutsSubscriptionHandle {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        if let Some(tx) = &self.cancel_tx {
            let _ = tx.send(true);
        }
    }
}

impl Drop for ShortcutsSubscriptionHandle {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Returns the platform key catalog for the current desktop OS.
pub fn current_platform_key_catalog() -> Vec<ShortcutKeyViewModel> {
    key_catalog(ShortcutPlatform::current())
        .into_iter()
        .map(ShortcutKeyViewModel::from)
        .collect()
}

/// Returns a revision-0 default [`ShortcutsSnapshot`] for the current desktop OS (used by native
/// shells before attaching to [`crate::AppHost`]).
pub fn default_shortcuts_snapshot() -> ShortcutsSnapshot {
    let state = ShortcutKeysState::defaults(ShortcutPlatform::current());
    snapshot_from_state(&state, 0)
}

/// Presentation-layer facade over [`ShortcutKeysManager`].
pub struct ShortcutsService {
    manager: Arc<ShortcutKeysManager>,
    host_cancel_tx: watch::Sender<bool>,
    runtime: Handle,
}

impl ShortcutsService {
    pub fn new(manager: Arc<ShortcutKeysManager>, runtime: Handle) -> Self {
        let (host_cancel_tx, _) = watch::channel(false);
        Self {
            manager,
            host_cancel_tx,
            runtime,
        }
    }

    /// Cancels all active subscriptions spawned by this service (called from `AppHost::shutdown`).
    pub fn shutdown(&self) {
        let _ = self.host_cancel_tx.send_replace(true);
    }

    pub fn key_catalog(&self) -> Vec<ShortcutKeyViewModel> {
        self.manager
            .key_catalog()
            .into_iter()
            .map(ShortcutKeyViewModel::from)
            .collect()
    }

    pub fn current_snapshot(&self) -> ShortcutsSnapshot {
        let (rev, state) = self.manager.current_with_revision();
        snapshot_from_state(&state, rev)
    }

    pub fn update(
        &self,
        action: ShortcutAction,
        key_codes: &[i32],
    ) -> Result<ShortcutUpdateResult, UiError> {
        let outcome = self
            .manager
            .update(action.into(), key_codes)
            .map_err(|e| UiError::InvalidInput(format!("failed to persist shortcuts: {e}")))?;
        Ok(match outcome {
            ShortcutUpdateOutcome::Updated { revision, state } => ShortcutUpdateResult::Updated {
                snapshot: snapshot_from_state(&state, revision),
            },
            ShortcutUpdateOutcome::ReservedForPaste => ShortcutUpdateResult::ReservedForPaste,
            ShortcutUpdateOutcome::AlreadyAssigned { conflicting_action } => {
                ShortcutUpdateResult::AlreadyAssigned {
                    conflicting_action: conflicting_action.into(),
                }
            }
        })
    }

    pub fn subscribe(&self, listener: Arc<dyn ShortcutsListener>) -> ShortcutsSubscriptionHandle {
        let mut rx = self.manager.subscribe();
        let (initial_rev, initial_state) = rx.borrow_and_update().clone();
        let initial = snapshot_from_state(&initial_state, initial_rev);
        let (cancel_tx, mut cancel_rx) = watch::channel(false);
        let mut host_cancel_rx = self.host_cancel_tx.subscribe();
        let cancelled = Arc::new(AtomicBool::new(*host_cancel_rx.borrow()));
        if cancelled.load(Ordering::SeqCst) {
            return ShortcutsSubscriptionHandle {
                cancelled,
                cancel_tx: None,
            };
        }
        let cancelled_for_task = cancelled.clone();

        self.runtime.spawn(async move {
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
                let next_snap = tokio::select! {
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
                        let (rev, state) = rx.borrow_and_update().clone();
                        snapshot_from_state(&state, rev)
                    }
                };
                if !dispatch_listener_blocking(
                    &listener,
                    &cancelled_for_task,
                    &mut cancel_rx,
                    &mut host_cancel_rx,
                    move |l| l.on_snapshot(next_snap),
                )
                .await
                {
                    break;
                }
            }
        });

        ShortcutsSubscriptionHandle {
            cancelled,
            cancel_tx: Some(cancel_tx),
        }
    }
}

fn snapshot_from_state(state: &ShortcutKeysState, revision: u64) -> ShortcutsSnapshot {
    let bindings = AppShortcutAction::ALL
        .into_iter()
        .map(|action| {
            let keys = state
                .keys_for(action)
                .iter()
                .map(ShortcutKeyViewModel::from)
                .collect();
            ShortcutBindingViewModel {
                action: action.into(),
                keys,
                has_reserved_paste_conflict: state.reserved_conflict_actions.contains(&action),
            }
        })
        .collect();
    ShortcutsSnapshot { revision, bindings }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::time::Duration;

    use crosspaste_app::shortcut_keys::{VC_META, VC_SHIFT, VC_SPACE, VC_T, VC_V};

    use super::*;

    struct CollectingListener(Mutex<Vec<ShortcutsSnapshot>>);

    impl ShortcutsListener for CollectingListener {
        fn on_snapshot(&self, snapshot: ShortcutsSnapshot) {
            self.0.lock().unwrap().push(snapshot);
        }
    }

    #[test]
    fn shortcuts_service_updates_validates_and_notifies() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let manager = Arc::new(ShortcutKeysManager::for_user_dir_with_platform(
            dir.path(),
            ShortcutPlatform::Macos,
        ));
        let service = ShortcutsService::new(manager, rt.handle().clone());

        let listener = Arc::new(CollectingListener(Mutex::new(Vec::new())));
        let _handle = service.subscribe(listener.clone());

        assert_eq!(service.key_catalog().len(), 81);

        let reserved = service
            .update(ShortcutAction::PastePlainText, &[VC_META, VC_V])
            .unwrap();
        assert_eq!(reserved, ShortcutUpdateResult::ReservedForPaste);

        let duplicate = service
            .update(
                ShortcutAction::PastePlainText,
                &[VC_SHIFT, VC_META, VC_SPACE],
            )
            .unwrap();
        assert_eq!(
            duplicate,
            ShortcutUpdateResult::AlreadyAssigned {
                conflicting_action: ShortcutAction::ShowSearch
            }
        );

        let updated = service
            .update(ShortcutAction::PastePlainText, &[VC_T, VC_META, VC_SHIFT])
            .unwrap();
        match updated {
            ShortcutUpdateResult::Updated { snapshot } => {
                assert_eq!(snapshot.revision, 2);
                let binding = snapshot
                    .bindings
                    .iter()
                    .find(|b| b.action == ShortcutAction::PastePlainText)
                    .unwrap();
                assert_eq!(
                    binding
                        .keys
                        .iter()
                        .map(|k| k.label.as_str())
                        .collect::<Vec<_>>(),
                    vec!["⇧", "⌘", "T"]
                );
            }
            other => panic!("expected Updated, got {other:?}"),
        }

        std::thread::sleep(Duration::from_millis(40));
        let received = listener.0.lock().unwrap();
        assert!(!received.is_empty());
        assert_eq!(received.last().unwrap().revision, 2);
    }
}
