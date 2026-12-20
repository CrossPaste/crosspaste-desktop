//! GTK-free locale & translation store backed by [`LatestValueMailbox`].
//!
//! Canonical L2 store matching macOS `LocaleStore.swift` and Windows `LocaleStore.cs`.

use std::sync::Arc;

use crosspaste_ui_core::{
    AppHost, LayoutDirection, LocaleListener, LocaleSnapshot, TextArg, UiError,
    translate_for_locale,
};

use crate::mailbox::CoalescedSubscription;
use crate::stores::CancelableSubscription;

/// Abstract host seam for [`LocaleStore`] so it can be unit-tested without a live [`AppHost`].
pub trait LocaleHost: Send + Sync {
    fn subscribe_locale(
        &self,
        listener: Arc<dyn LocaleListener>,
    ) -> Result<Box<dyn CancelableSubscription>, UiError>;
}

impl LocaleHost for AppHost {
    fn subscribe_locale(
        &self,
        listener: Arc<dyn LocaleListener>,
    ) -> Result<Box<dyn CancelableSubscription>, UiError> {
        AppHost::subscribe_locale(self, listener)
            .map(|handle| Box::new(handle) as Box<dyn CancelableSubscription>)
    }
}

/// App-scoped GTK-free store owning active locale, RTL layout direction, and translation lookup.
pub struct LocaleStore {
    locale_code: String,
    layout_direction: LayoutDirection,
    subscription: CoalescedSubscription<LocaleSnapshot>,
}

impl Default for LocaleStore {
    fn default() -> Self {
        Self::new("en")
    }
}

impl LocaleStore {
    pub fn new(initial_locale: impl Into<String>) -> Self {
        Self {
            locale_code: initial_locale.into(),
            layout_direction: LayoutDirection::LeftToRight,
            subscription: CoalescedSubscription::new(),
        }
    }

    /// Attaches a coalesced `LocaleListener` subscription to `host`.
    pub fn attach<W>(&mut self, host: &dyn LocaleHost, schedule_wakeup: W) -> Result<(), UiError>
    where
        W: Fn() + Send + Sync + 'static,
    {
        self.subscription
            .attach(schedule_wakeup, |listener| host.subscribe_locale(listener))
    }

    /// Cancels the active subscription and closes the mailbox immediately.
    pub fn detach(&mut self) {
        self.subscription.detach();
    }

    /// Drains the latest coalesced locale snapshot, updating local state if present.
    pub fn drain_mailbox(&mut self) -> Option<LocaleSnapshot> {
        let snapshot = self.subscription.take_latest()?;
        self.apply_snapshot(&snapshot);
        Some(snapshot)
    }

    pub fn apply_snapshot(&mut self, snapshot: &LocaleSnapshot) {
        self.locale_code = snapshot.locale.clone();
        self.layout_direction = snapshot.layout_direction;
    }

    pub fn set_locale_code(&mut self, locale: String) {
        self.locale_code = locale;
    }

    pub fn locale_code(&self) -> &str {
        &self.locale_code
    }

    pub fn layout_direction(&self) -> LayoutDirection {
        self.layout_direction
    }

    pub fn is_rtl(&self) -> bool {
        self.layout_direction == LayoutDirection::RightToLeft
    }

    pub fn translate(&self, key: &str) -> String {
        translate_for_locale(&self.locale_code, key, &[])
    }

    pub fn translate_args(&self, key: &str, args: &[TextArg]) -> String {
        translate_for_locale(&self.locale_code, key, args)
    }

    pub fn translate_arg(&self, key: &str, name: &str, value: &str) -> String {
        translate_for_locale(
            &self.locale_code,
            key,
            &[TextArg {
                name: name.to_owned(),
                value: value.to_owned(),
            }],
        )
    }
}

impl Drop for LocaleStore {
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

    struct FakeLocaleHost {
        listener: Mutex<Option<Arc<dyn LocaleListener>>>,
        cancelled: Arc<AtomicBool>,
    }

    impl FakeLocaleHost {
        fn new() -> Self {
            Self {
                listener: Mutex::new(None),
                cancelled: Arc::new(AtomicBool::new(false)),
            }
        }

        fn emit(&self, locale: &str, dir: LayoutDirection) {
            if let Some(l) = self.listener.lock().unwrap().as_ref() {
                l.on_locale_changed(LocaleSnapshot {
                    locale: locale.to_owned(),
                    legacy_code: locale.to_owned(),
                    display_name: locale.to_owned(),
                    layout_direction: dir,
                    revision: 1,
                });
            }
        }
    }

    impl LocaleHost for FakeLocaleHost {
        fn subscribe_locale(
            &self,
            listener: Arc<dyn LocaleListener>,
        ) -> Result<Box<dyn CancelableSubscription>, UiError> {
            *self.listener.lock().unwrap() = Some(listener);
            Ok(Box::new(FakeSub(self.cancelled.clone())))
        }
    }

    #[test]
    fn coalesces_locale_updates_and_cancels_on_detach() {
        let host = FakeLocaleHost::new();
        let wakeups = Arc::new(AtomicUsize::new(0));
        let w = wakeups.clone();

        let mut store = LocaleStore::default();
        store
            .attach(&host, move || {
                w.fetch_add(1, Ordering::SeqCst);
            })
            .unwrap();

        host.emit("zh-CN", LayoutDirection::LeftToRight);
        host.emit("fa", LayoutDirection::RightToLeft);
        assert_eq!(wakeups.load(Ordering::SeqCst), 1);

        let drained = store.drain_mailbox().expect("expected coalesced snapshot");
        assert_eq!(drained.locale, "fa");
        assert_eq!(store.locale_code(), "fa");
        assert!(store.is_rtl());
        assert_eq!(store.drain_mailbox(), None);

        // Detach cancels subscription and drops any queued updates.
        host.emit("en", LayoutDirection::LeftToRight);
        store.detach();
        assert!(host.cancelled.load(Ordering::SeqCst));
        assert_eq!(store.drain_mailbox(), None);
        assert_eq!(store.locale_code(), "fa");
    }
}
