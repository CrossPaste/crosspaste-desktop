//! GTK-free global shortcuts store backed by [`LatestValueMailbox`].
//!
//! Canonical L2 store matching macOS `ShortcutsStore.swift` and Windows `ShortcutsStore.cs`.
//! Holds the single app-scoped `ShortcutsSubscriptionHandle` shared by the Search Window shell,
//! X11/KDE/Wayland hotkey backends, and Main Window Shortcut Keys page.

use crosspaste_ui_core::ShortcutKeyViewModel;
use std::collections::HashSet;
use std::sync::Arc;

use crosspaste_ui_core::{
    AppHost, ShortcutAction, ShortcutsListener, ShortcutsSnapshot, UiError,
    default_shortcuts_snapshot,
};

use crate::mailbox::LatestValueMailbox;
use crate::platform::wayland_shortcuts::WaylandShortcutsSnapshot;
use crate::stores::CancelableSubscription;

/// Abstract host seam for [`ShortcutsStore`].
pub trait ShortcutsHost: Send + Sync {
    fn subscribe_shortcuts(
        &self,
        listener: Arc<dyn ShortcutsListener>,
    ) -> Result<Box<dyn CancelableSubscription>, UiError>;
}

impl ShortcutsHost for AppHost {
    fn subscribe_shortcuts(
        &self,
        listener: Arc<dyn ShortcutsListener>,
    ) -> Result<Box<dyn CancelableSubscription>, UiError> {
        AppHost::subscribe_shortcuts(self, listener)
            .map(|handle| Box::new(handle) as Box<dyn CancelableSubscription>)
    }
}

struct MailboxShortcutsListener<W>
where
    W: Fn() + Send + Sync + 'static,
{
    mailbox: Arc<LatestValueMailbox<ShortcutsSnapshot>>,
    schedule_wakeup: W,
}

impl<W> ShortcutsListener for MailboxShortcutsListener<W>
where
    W: Fn() + Send + Sync + 'static,
{
    fn on_snapshot(&self, snapshot: ShortcutsSnapshot) {
        if self.mailbox.push(snapshot) {
            (self.schedule_wakeup)();
        }
    }
}

/// App-scoped GTK-free store for shortcut bindings, registration conflicts, and Wayland portal
/// shortcut state.
pub struct ShortcutsStore {
    snapshot: ShortcutsSnapshot,
    has_initial_shortcuts: bool,
    hotkey_conflicts: HashSet<ShortcutAction>,
    wayland_shortcuts: WaylandShortcutsSnapshot,
    subscription: Option<Box<dyn CancelableSubscription>>,
    mailbox: Option<Arc<LatestValueMailbox<ShortcutsSnapshot>>>,
}

impl Default for ShortcutsStore {
    fn default() -> Self {
        Self::new()
    }
}

impl ShortcutsStore {
    pub fn new() -> Self {
        Self {
            snapshot: default_shortcuts_snapshot(),
            has_initial_shortcuts: false,
            hotkey_conflicts: HashSet::new(),
            wayland_shortcuts: WaylandShortcutsSnapshot::default(),
            subscription: None,
            mailbox: None,
        }
    }

    pub fn attach<W>(&mut self, host: &dyn ShortcutsHost, schedule_wakeup: W) -> Result<(), UiError>
    where
        W: Fn() + Send + Sync + 'static,
    {
        self.detach();
        let mailbox = LatestValueMailbox::new();
        let listener: Arc<dyn ShortcutsListener> = Arc::new(MailboxShortcutsListener {
            mailbox: mailbox.clone(),
            schedule_wakeup,
        });
        let sub = host.subscribe_shortcuts(listener)?;
        self.mailbox = Some(mailbox);
        self.subscription = Some(sub);
        Ok(())
    }

    pub fn detach(&mut self) {
        if let Some(mailbox) = self.mailbox.take() {
            mailbox.close();
        }
        if let Some(sub) = self.subscription.take() {
            sub.cancel();
        }
    }

    /// Drains the latest coalesced shortcuts snapshot, returning a clone when updated.
    pub fn drain_mailbox(&mut self) -> Option<ShortcutsSnapshot> {
        let snapshot = self.mailbox.as_ref()?.take_latest()?;
        self.apply_snapshot(snapshot.clone());
        Some(snapshot)
    }

    pub fn apply_snapshot(&mut self, snapshot: ShortcutsSnapshot) {
        self.snapshot = snapshot;
        self.has_initial_shortcuts = true;
    }

    pub fn snapshot(&self) -> &ShortcutsSnapshot {
        &self.snapshot
    }

    pub fn has_initial_shortcuts(&self) -> bool {
        self.has_initial_shortcuts
    }

    pub fn hotkey_conflicts(&self) -> &HashSet<ShortcutAction> {
        &self.hotkey_conflicts
    }

    pub fn set_hotkey_conflicts(&mut self, conflicts: HashSet<ShortcutAction>) {
        self.hotkey_conflicts = conflicts;
    }

    pub fn wayland_shortcuts(&self) -> &WaylandShortcutsSnapshot {
        &self.wayland_shortcuts
    }

    pub fn set_wayland_shortcuts(&mut self, state: WaylandShortcutsSnapshot) {
        self.wayland_shortcuts = state;
    }
}

impl Drop for ShortcutsStore {
    fn drop(&mut self) {
        self.detach();
    }
}

/// Validates whether a captured shortcut key list is a legal binding matching Kotlin
/// `SetShortcutKeysDialog.kt`: either empty (clear), contains at least one modifier + one
/// non-modifier key, or is a single function key (`F1..F20`).
pub fn is_valid_shortcut_combination(keys: &[ShortcutKeyViewModel]) -> bool {
    if keys.is_empty() {
        return true;
    }
    let modifier_count = keys.iter().filter(|k| k.is_modifier).count();
    let regular_count = keys.len() - modifier_count;
    if regular_count == 0 {
        return false;
    }
    if modifier_count > 0 {
        return true;
    }
    regular_count == 1 && is_function_key_label(&keys[0].label)
}

fn is_function_key_label(label: &str) -> bool {
    let Some(rest) = label.strip_prefix('F') else {
        return false;
    };
    rest.parse::<u8>().is_ok_and(|n| (1..=20).contains(&n))
}

/// Canonical groups for `ShortcutKeysContentView.kt`.
pub const SHORTCUT_PASTE_ACTIONS: [ShortcutAction; 4] = [
    ShortcutAction::PastePlainText,
    ShortcutAction::PastePrimaryType,
    ShortcutAction::PasteLocalLast,
    ShortcutAction::PasteRemoteLast,
];

pub const SHORTCUT_WINDOW_ACTIONS: [ShortcutAction; 4] = [
    ShortcutAction::ShowMain,
    ShortcutAction::ShowSearch,
    ShortcutAction::ShowPastePanel,
    ShortcutAction::HideWindow,
];

pub const SHORTCUT_QUICK_ACTIONS: [ShortcutAction; 2] = [
    ShortcutAction::TogglePasteboardMonitoring,
    ShortcutAction::ToggleEncrypt,
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    struct FakeSub(Arc<AtomicBool>);
    impl CancelableSubscription for FakeSub {
        fn cancel(&self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    struct FakeShortcutsHost {
        listener: Mutex<Option<Arc<dyn ShortcutsListener>>>,
        cancelled: Arc<AtomicBool>,
    }

    impl FakeShortcutsHost {
        fn new() -> Self {
            Self {
                listener: Mutex::new(None),
                cancelled: Arc::new(AtomicBool::new(false)),
            }
        }

        fn emit(&self, snapshot: ShortcutsSnapshot) {
            if let Some(l) = self.listener.lock().unwrap().as_ref() {
                l.on_snapshot(snapshot);
            }
        }
    }

    impl ShortcutsHost for FakeShortcutsHost {
        fn subscribe_shortcuts(
            &self,
            listener: Arc<dyn ShortcutsListener>,
        ) -> Result<Box<dyn CancelableSubscription>, UiError> {
            *self.listener.lock().unwrap() = Some(listener);
            Ok(Box::new(FakeSub(self.cancelled.clone())))
        }
    }

    #[test]
    fn coalesces_shortcut_snapshots_and_tracks_conflicts_and_detach() {
        let host = FakeShortcutsHost::new();
        let wakeups = Arc::new(AtomicUsize::new(0));
        let w = wakeups.clone();

        let mut store = ShortcutsStore::new();
        assert!(!store.has_initial_shortcuts());
        store
            .attach(&host, move || {
                w.fetch_add(1, Ordering::SeqCst);
            })
            .unwrap();

        let first = default_shortcuts_snapshot();
        let mut second = default_shortcuts_snapshot();
        second.bindings.truncate(2);
        host.emit(first);
        host.emit(second.clone());
        assert_eq!(wakeups.load(Ordering::SeqCst), 1);

        let drained = store.drain_mailbox().expect("snapshot expected");
        assert_eq!(drained.bindings.len(), 2);
        assert!(store.has_initial_shortcuts());
        assert_eq!(store.snapshot().bindings.len(), 2);

        let conflicts: HashSet<ShortcutAction> = [ShortcutAction::ShowSearch].into_iter().collect();
        store.set_hotkey_conflicts(conflicts.clone());
        assert_eq!(store.hotkey_conflicts(), &conflicts);

        host.emit(default_shortcuts_snapshot());
        store.detach();
        assert!(host.cancelled.load(Ordering::SeqCst));
        assert!(store.drain_mailbox().is_none());
    }

    use crosspaste_ui_core::current_platform_key_catalog;

    #[test]
    fn shortcut_combination_validation_rules() {
        let catalog = current_platform_key_catalog();
        let ctrl = catalog.iter().find(|k| k.label == "Ctrl").cloned().unwrap();
        let v = catalog.iter().find(|k| k.label == "V").cloned().unwrap();
        let f5 = catalog.iter().find(|k| k.label == "F5").cloned().unwrap();

        assert!(is_valid_shortcut_combination(&[]));
        assert!(!is_valid_shortcut_combination(std::slice::from_ref(&ctrl)));
        assert!(!is_valid_shortcut_combination(std::slice::from_ref(&v)));
        assert!(is_valid_shortcut_combination(&[ctrl, v]));
        assert!(is_valid_shortcut_combination(&[f5]));
    }
}
