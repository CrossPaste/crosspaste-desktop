//! GTK-free plugins catalog store backed by [`LatestValueMailbox`].
//!
//! Canonical L2 store matching macOS `PluginsStore.swift` and Windows `PluginsStore.cs`.
//! Holds the single app-scoped `PluginsSubscriptionHandle` shared by the Search Window card
//! context menus and the Main Window Plugins page.

use std::sync::Arc;

use crosspaste_ui_core::{
    AppHost, PluginItemViewModel, PluginListSnapshot, PluginsListener, UiError,
};

use crate::mailbox::LatestValueMailbox;
use crate::main_window_model::plugin_consent_still_valid;
use crate::stores::CancelableSubscription;

/// Abstract host seam for [`PluginsStore`].
pub trait PluginsHost: Send + Sync {
    fn subscribe_plugins(
        &self,
        listener: Arc<dyn PluginsListener>,
    ) -> Result<Box<dyn CancelableSubscription>, UiError>;
}

impl PluginsHost for AppHost {
    fn subscribe_plugins(
        &self,
        listener: Arc<dyn PluginsListener>,
    ) -> Result<Box<dyn CancelableSubscription>, UiError> {
        AppHost::subscribe_plugins(self, listener)
            .map(|handle| Box::new(handle) as Box<dyn CancelableSubscription>)
    }
}

struct MailboxPluginsListener<W>
where
    W: Fn() + Send + Sync + 'static,
{
    mailbox: Arc<LatestValueMailbox<PluginListSnapshot>>,
    schedule_wakeup: W,
}

impl<W> PluginsListener for MailboxPluginsListener<W>
where
    W: Fn() + Send + Sync + 'static,
{
    fn on_plugins_changed(&self, snapshot: PluginListSnapshot) {
        if self.mailbox.push(snapshot) {
            (self.schedule_wakeup)();
        }
    }
}

/// App-scoped GTK-free store for installed plugins and reload state.
pub struct PluginsStore {
    snapshot: Option<PluginListSnapshot>,
    reloading: bool,
    subscription: Option<Box<dyn CancelableSubscription>>,
    mailbox: Option<Arc<LatestValueMailbox<PluginListSnapshot>>>,
}

impl Default for PluginsStore {
    fn default() -> Self {
        Self::new()
    }
}

impl PluginsStore {
    pub fn new() -> Self {
        Self {
            snapshot: None,
            reloading: false,
            subscription: None,
            mailbox: None,
        }
    }

    pub fn attach<W>(&mut self, host: &dyn PluginsHost, schedule_wakeup: W) -> Result<(), UiError>
    where
        W: Fn() + Send + Sync + 'static,
    {
        self.detach();
        let mailbox = LatestValueMailbox::new();
        let listener: Arc<dyn PluginsListener> = Arc::new(MailboxPluginsListener {
            mailbox: mailbox.clone(),
            schedule_wakeup,
        });
        let sub = host.subscribe_plugins(listener)?;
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

    /// Drains the latest coalesced plugin catalog snapshot. Returns `true` if a new snapshot arrived.
    pub fn drain_mailbox(&mut self) -> bool {
        let Some(snapshot) = self.mailbox.as_ref().and_then(|m| m.take_latest()) else {
            return false;
        };
        self.snapshot = Some(snapshot);
        true
    }

    pub fn set_snapshot(&mut self, snapshot: Option<PluginListSnapshot>) {
        self.snapshot = snapshot;
    }

    pub fn snapshot(&self) -> Option<&PluginListSnapshot> {
        self.snapshot.as_ref()
    }

    pub fn is_reloading(&self) -> bool {
        self.reloading
    }

    pub fn set_reloading(&mut self, reloading: bool) {
        self.reloading = reloading;
    }

    /// Returns `true` if `pending` still matches the currently loaded plugin manifest & eligibility.
    pub fn is_consent_still_valid(&self, pending: &PluginItemViewModel) -> bool {
        self.snapshot
            .as_ref()
            .is_some_and(|snap| plugin_consent_still_valid(pending, &snap.plugins))
    }
}

impl Drop for PluginsStore {
    fn drop(&mut self) {
        self.detach();
    }
}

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

    struct FakePluginsHost {
        listener: Mutex<Option<Arc<dyn PluginsListener>>>,
        cancelled: Arc<AtomicBool>,
    }

    impl FakePluginsHost {
        fn new() -> Self {
            Self {
                listener: Mutex::new(None),
                cancelled: Arc::new(AtomicBool::new(false)),
            }
        }

        fn emit(&self, snapshot: PluginListSnapshot) {
            if let Some(l) = self.listener.lock().unwrap().as_ref() {
                l.on_plugins_changed(snapshot);
            }
        }
    }

    impl PluginsHost for FakePluginsHost {
        fn subscribe_plugins(
            &self,
            listener: Arc<dyn PluginsListener>,
        ) -> Result<Box<dyn CancelableSubscription>, UiError> {
            *self.listener.lock().unwrap() = Some(listener);
            Ok(Box::new(FakeSub(self.cancelled.clone())))
        }
    }

    #[test]
    fn coalesces_plugin_catalog_updates_and_cancels_on_detach() {
        let host = FakePluginsHost::new();
        let wakeups = Arc::new(AtomicUsize::new(0));
        let w = wakeups.clone();

        let mut store = PluginsStore::new();
        store
            .attach(&host, move || {
                w.fetch_add(1, Ordering::SeqCst);
            })
            .unwrap();

        host.emit(PluginListSnapshot {
            revision: 1,
            plugins_directory: "/tmp/plugins-1".to_owned(),
            plugins: Vec::new(),
        });
        host.emit(PluginListSnapshot {
            revision: 2,
            plugins_directory: "/tmp/plugins-2".to_owned(),
            plugins: Vec::new(),
        });
        assert_eq!(wakeups.load(Ordering::SeqCst), 1);

        assert!(store.drain_mailbox());
        assert_eq!(
            store.snapshot().map(|s| s.plugins_directory.as_str()),
            Some("/tmp/plugins-2")
        );
        assert!(!store.drain_mailbox());

        host.emit(PluginListSnapshot {
            revision: 3,
            plugins_directory: "/tmp/plugins-3".to_owned(),
            plugins: Vec::new(),
        });
        store.detach();
        assert!(host.cancelled.load(Ordering::SeqCst));
        assert!(!store.drain_mailbox());
        assert_eq!(
            store.snapshot().map(|s| s.plugins_directory.as_str()),
            Some("/tmp/plugins-2")
        );
    }

    #[test]
    fn synchronous_initial_callback_during_attach_preserves_first_snapshot_for_deferred_drain() {
        struct SyncInitialPluginsHost {
            cancelled: Arc<AtomicBool>,
        }

        impl PluginsHost for SyncInitialPluginsHost {
            fn subscribe_plugins(
                &self,
                listener: Arc<dyn PluginsListener>,
            ) -> Result<Box<dyn CancelableSubscription>, UiError> {
                // Mirrors `PluginsService::subscribe`, which emits the initial snapshot
                // synchronously on the calling thread before returning the subscription handle.
                listener.on_plugins_changed(PluginListSnapshot {
                    revision: 1,
                    plugins_directory: "/tmp/sync-initial".to_owned(),
                    plugins: Vec::new(),
                });
                Ok(Box::new(FakeSub(self.cancelled.clone())))
            }
        }

        let host = SyncInitialPluginsHost {
            cancelled: Arc::new(AtomicBool::new(false)),
        };
        let wakeups = Arc::new(AtomicUsize::new(0));
        let w = wakeups.clone();

        let store = std::cell::RefCell::new(PluginsStore::new());
        // Simulates `ShellController::attach_host_subscriptions` holding a `RefMut` while
        // scheduling a deferred wakeup (e.g. `glib::idle_add_once`).
        store
            .borrow_mut()
            .attach(&host, move || {
                w.fetch_add(1, Ordering::SeqCst);
            })
            .unwrap();
        assert_eq!(wakeups.load(Ordering::SeqCst), 1);

        // Once the deferred wakeup runs after `attach` returns, the mailbox is installed and the
        // initial snapshot is drained cleanly.
        assert!(store.borrow_mut().drain_mailbox());
        assert_eq!(
            store
                .borrow()
                .snapshot()
                .map(|s| s.plugins_directory.as_str()),
            Some("/tmp/sync-initial")
        );
    }
}
