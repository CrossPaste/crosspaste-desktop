//! L2 GTK-free domain stores for Linux, aligned 1:1 with macOS (`Stores/`) and Windows
//! (`CrossPaste.Core/`).
//!
//! Boundary invariant (`docs/rewrite/ui-patterns.md`):
//! - Every module in `stores/` is strictly GTK-free (no `gtk4`, `gdk4`, `gio`, or `glib` imports)
//!   so every store can be unit-tested headlessly without a display server or Tokio runtime.
//! - Replaceable state snapshot streams use [`crate::mailbox::LatestValueMailbox`].
//! - Discrete event streams (`UiNotification`) use [`crate::mailbox::OrderedEventQueue`].
//! - Detaching any store cancels its underlying subscription handle and closes its mailbox/queue
//!   synchronously so stale background callbacks never touch UI state.

use std::cell::RefCell;

use crosspaste_ui_core::{
    AccountSubscriptionHandle, CrossMousePromoSubscriptionHandle, DevicesSubscriptionHandle,
    LocaleSubscriptionHandle, NetworkInterfacesSubscriptionHandle,
    NotificationCenterSubscriptionHandle, NotificationSubscriptionHandle,
    OfficialPluginsSubscriptionHandle, PluginsSubscriptionHandle, SettingsSubscriptionHandle,
    ShortcutsSubscriptionHandle, SyncProgressSubscriptionHandle,
};

pub mod account_store;
pub mod bubble_editor_store;
pub mod devices_store;
pub mod history;
pub mod locale_store;
pub mod notification_store;
pub mod paste_panel_store;
pub mod plugins_store;
pub mod settings_store;
pub mod shortcuts_store;
pub mod storage_store;
pub mod update_check_store;

/// Shared bundle of app-scoped GTK-free domain stores owned by the Linux shell and shared across
/// the Search Window, Main Window, Tray, and Floating Paste Panel so every `AppHost::subscribe_*`
/// stream is subscribed once and acts as a single source of truth.
pub struct AppStores {
    pub settings: RefCell<settings_store::SettingsStore>,
    pub locale: RefCell<locale_store::LocaleStore>,
    pub shortcuts: RefCell<shortcuts_store::ShortcutsStore>,
    pub plugins: RefCell<plugins_store::PluginsStore>,
    pub account: RefCell<account_store::AccountStore>,
    pub notifications: RefCell<notification_store::NotificationStore>,
    pub devices: RefCell<devices_store::DevicesStore>,
    pub storage: RefCell<storage_store::StorageStore>,
    pub update_check: RefCell<update_check_store::UpdateCheckStore>,
}

impl Default for AppStores {
    fn default() -> Self {
        Self::new("en")
    }
}

impl AppStores {
    pub fn new(initial_locale: impl Into<String>) -> Self {
        Self {
            settings: RefCell::new(settings_store::SettingsStore::new()),
            locale: RefCell::new(locale_store::LocaleStore::new(initial_locale)),
            shortcuts: RefCell::new(shortcuts_store::ShortcutsStore::new()),
            plugins: RefCell::new(plugins_store::PluginsStore::new()),
            account: RefCell::new(account_store::AccountStore::new()),
            notifications: RefCell::new(notification_store::NotificationStore::new()),
            devices: RefCell::new(devices_store::DevicesStore::new()),
            storage: RefCell::new(storage_store::StorageStore::new()),
            update_check: RefCell::new(update_check_store::UpdateCheckStore::new()),
        }
    }

    /// Cancels all app-scoped subscriptions and closes their coalescing mailboxes and event queues.
    pub fn detach_all(&self) {
        self.settings.borrow_mut().detach();
        self.locale.borrow_mut().detach();
        self.shortcuts.borrow_mut().detach();
        self.plugins.borrow_mut().detach();
        self.account.borrow_mut().detach();
        self.notifications.borrow_mut().detach();
        self.devices.borrow_mut().detach();
        self.storage.borrow_mut().detach();
    }
}

/// Abstract cancelable subscription handle implemented by all `crosspaste-ui-core` subscription
/// handles so Linux L2 stores can be unit-tested without a live `AppHost` runtime.
pub use crate::mailbox::CancelableSubscription;

macro_rules! impl_cancelable_subscription {
    ($($ty:ty),+ $(,)?) => {
        $(
            impl CancelableSubscription for $ty {
                fn cancel(&self) {
                    <$ty>::cancel(self);
                }
            }
        )+
    };
}

impl_cancelable_subscription!(
    AccountSubscriptionHandle,
    CrossMousePromoSubscriptionHandle,
    DevicesSubscriptionHandle,
    LocaleSubscriptionHandle,
    NetworkInterfacesSubscriptionHandle,
    NotificationCenterSubscriptionHandle,
    NotificationSubscriptionHandle,
    OfficialPluginsSubscriptionHandle,
    PluginsSubscriptionHandle,
    SettingsSubscriptionHandle,
    ShortcutsSubscriptionHandle,
    SyncProgressSubscriptionHandle,
);
