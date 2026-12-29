//! Native GTK4 Main Window (`CrossPaste`, `600×700`) matching Kotlin Desktop 1:1.
//!
//! Layout (`CrossPasteMainWindowContent.kt`, `MainMenuView.kt`, `WindowDecoration.kt`):
//! - Left `160 px` sidebar (primary top group + divider + secondary bottom group)
//! - `1 px` vertical divider
//! - Right `439 px` content pane with `64 px` top decoration bar (back + title + notification bell
//!   + always-on-top pin) and scrollable route content
//! - Overlays: `NotificationHost` toasts, Drag-and-Drop ingestion overlay, and Pairing v3 PIN modal.

mod bootstrap;
pub(crate) mod commands;
pub mod devices_pages;
mod events;
mod lifecycle;
mod render;
pub mod router;
pub mod secondary_pages;
pub mod settings_pages;
#[cfg(test)]
pub(crate) mod tests;
pub mod transfer_pages;
pub mod widgets;

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crosspaste_ui_core::{
    AccountActionOutcome, AddDeviceOutcome, ChangelogEntry, CliInstallResult, CliToolStatus,
    CrossMousePromoSnapshot, DroppedPastePayload, EmailCodeStartOutcome, ExportRequest,
    ExportResult, ImportResult, LocaleInfo, NotificationCenterSnapshot, NotificationMessageType,
    OfficialPluginInstallOutcome, OfficialPluginViewModel, OfficialPluginsSnapshot,
    PairingSessionState, PairingV3UiError, PairingV3UiResult, PasteKind, PluginEnableApproval,
    PluginItemViewModel, SettingsPatch, SettingsSnapshot, ShortcutAction, ShortcutKeyViewModel,
    ShortcutUpdateResult, StorageStatisticsViewModel, TextArg, ThemePalette, UiError,
    inspect_cli_tool, install_cli_tool,
};
use gtk4::gdk;
use gtk4::glib;
use gtk4::prelude::*;

use crate::controllers::app_shell::AppShellCoordinator;
use crate::controllers::session::DisplayServer;
use crate::icons::CrossPasteIcon;
use crate::layout_metrics::{MonitorGeometry, select_active_monitor};
use crate::platform::x11_window;
use crate::stores::AppStores;
use crate::stores::devices_store::DevicesDrainOutcome;
use crate::stores::devices_store::{PairingTokenCardLogic, TokenViewMetrics};
use crate::stores::notification_store::notification_relative_time_interval_ms;
use crate::stores::plugins_store::McpExtensionConfig;
use crate::stores::storage_store::StorageStatsRequestToken;
use crate::ui::icons::icon_image;
use crate::ui::main_window::devices_pages::ActiveDevicesDialog;
pub use crate::ui::main_window::router::{CrossPasteWebUrl, MainWindowRoute, MainWindowTrigger};
use crate::ui::main_window::router::{
    MainWindowDropAction, MainWindowMetrics, MainWindowRouter, classify_dropped_paths,
    effective_usable_logical_height,
};
use crate::ui::main_window::secondary_pages::{SHARE_COPY_BEFORE_OPEN_DELAY_MS, SharePlatform};
use crate::ui::search::paste_card::sanitize_for_gtk_label;

pub const MAIN_WINDOW_TITLE: &str = "CrossPaste";

/// Callbacks from the Main Window back into the top-level Linux `ShellController`.
pub struct MainWindowCallbacks {
    pub on_quit: Rc<dyn Fn()>,
    pub on_hidden: Rc<dyn Fn()>,
    pub on_open_external: Rc<dyn Fn(&str)>,
    pub on_open_local_path: Rc<dyn Fn(&str)>,
    pub on_preview_search_height: Rc<dyn Fn(u32)>,
    pub on_end_preview_search_height: Rc<dyn Fn()>,
    pub on_check_for_updates: Rc<dyn Fn()>,
    pub on_set_hotkeys_paused: Rc<dyn Fn(bool)>,
    pub on_configure_wayland_shortcuts: Rc<dyn Fn() -> bool>,
    pub on_recover_after_migration_failure: Rc<dyn Fn(String)>,
}

/// Linux local-only clipboard MIME marker matching `crosspaste_platform::pasteboard::markers::LINUX_CROSSPASTE_ORIGIN_MIME`.
const CROSSPASTE_LOCAL_ONLY_MIME: &str = "application/x-crosspaste-origin";
const CROSSPASTE_LOCAL_ONLY_MARKER: &[u8] = b"crosspaste";

/// Confirmation payload for centered in-window confirmation modals (Storage clear/migration, etc.).
#[derive(Clone)]
pub struct PendingConfirmModal {
    pub title: String,
    pub body: String,
    pub cancel_label: String,
    pub confirm_label: String,
    pub destructive: bool,
    pub on_confirm: Rc<dyn Fn()>,
}

/// Active non-Devices centered in-window modal presented inside the Main Window scrim overlay.
#[derive(Clone)]
pub enum ActiveAppModal {
    EnablePlugin(PluginItemViewModel),
    UninstallOfficialPlugin(OfficialPluginViewModel),
    ClearSavedNotifications,
    SetShortcut {
        action: ShortcutAction,
    },
    WaylandCliShortcut {
        action: ShortcutAction,
        portal_active: bool,
    },
    ExcludeAppPicker,
    AccountSignIn,
    AccountRemovedNotice,
    Confirm(PendingConfirmModal),
}

pub enum MainEvent {
    SavedNotificationsLoadResult(Result<NotificationCenterSnapshot, UiError>),
    SavedNotificationsClearResult(Result<NotificationCenterSnapshot, UiError>),
    PluginsReloadFinished(Result<(), UiError>),
    CrossMousePromoUpdated(CrossMousePromoSnapshot),
    OfficialPluginsUpdated(OfficialPluginsSnapshot),
    OfficialPluginInstallFinished(Box<Result<OfficialPluginInstallOutcome, UiError>>),
    McpSettingsUpdateFinished(Result<Box<SettingsSnapshot>, String>),
    OcrLanguageSaveFinished(Result<Box<SettingsSnapshot>, String>),
    StorageStats {
        token: StorageStatsRequestToken,
        result: Box<Result<StorageStatisticsViewModel, UiError>>,
    },
    ClearUntaggedFinished(Result<u64, UiError>),
    ExportFinished(Result<ExportResult, UiError>),
    ImportFinished {
        file_name: String,
        result: Result<ImportResult, UiError>,
    },
    CliStatus(CliToolStatus),
    CliInstallFinished(CliInstallResult),
    OcrEnv(crate::platform::ocr::LinuxOcrEnvironment),
    AddDeviceFinished {
        dialog_seq: u64,
        ip: String,
        port: u16,
        result: Result<AddDeviceOutcome, UiError>,
    },
    DeviceRefreshFinished {
        app_instance_id: String,
        started_at: std::time::Instant,
    },
    PairingStartFinished {
        peer_app_instance_id: String,
        result: Result<PairingV3UiResult, UiError>,
    },
    PairingStepFinished {
        peer_app_instance_id: String,
        session_id: String,
        from_submit_pin: bool,
        result: Result<PairingV3UiResult, UiError>,
    },
    SourcesLoaded(Vec<String>),
    MigrateFinished {
        result: Result<(), UiError>,
        host_stopped: bool,
    },
    ShortcutUpdated {
        action: ShortcutAction,
        modal_seq: u64,
        result: Result<ShortcutUpdateResult, UiError>,
    },
    ActionError(String),
    ShareOpenFailed {
        platform: SharePlatform,
        target_url: String,
    },
    Toast {
        title: String,
        message: Option<String>,
        kind: NotificationMessageType,
        duration_ms: u64,
    },
    AccountSendCodeFinished {
        generation: u64,
        is_resend: bool,
        target_email: String,
        result: Result<EmailCodeStartOutcome, UiError>,
    },
    AccountVerifyCodeFinished {
        generation: u64,
        result: Result<AccountActionOutcome, UiError>,
    },
    AccountRemoveDeviceFinished(Result<AccountActionOutcome, UiError>),
    AccountDeleteFinished(Result<AccountActionOutcome, UiError>),
}

struct MainEventBridge {
    queue: Mutex<VecDeque<MainEvent>>,
    notify: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
}

impl MainEventBridge {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            queue: Mutex::new(VecDeque::new()),
            notify: Mutex::new(None),
        })
    }

    fn set_notifier(&self, cb: Box<dyn Fn() + Send + Sync>) {
        *self
            .notify
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(cb);
    }

    fn post(&self, event: MainEvent) {
        self.queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push_back(event);
        if let Some(cb) = self
            .notify
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
        {
            cb();
        }
    }

    fn drain(&self) -> Vec<MainEvent> {
        self.queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .drain(..)
            .collect()
    }
}

thread_local! {
    static ACTIVE_MAIN_WINDOW: RefCell<Option<Weak<MainWindowController>>> = const { RefCell::new(None) };
}

fn drain_main_events_on_main_thread() {
    ACTIVE_MAIN_WINDOW.with(|slot| {
        if let Some(ctrl) = slot.borrow().as_ref().and_then(Weak::upgrade) {
            ctrl.drain_events();
        }
    });
}

fn drain_storage_progress_on_main_thread() {
    ACTIVE_MAIN_WINDOW.with(|slot| {
        if let Some(ctrl) = slot.borrow().as_ref().and_then(Weak::upgrade) {
            ctrl.drain_storage_progress_mailboxes();
        }
    });
}

fn refresh_crossmouse_notice_on_main_thread() {
    ACTIVE_MAIN_WINDOW.with(|slot| {
        if let Some(ctrl) = slot.borrow().as_ref().and_then(Weak::upgrade) {
            ctrl.render_crossmouse_notice();
        }
    });
}

/// Owns the GTK4 Main Window, its navigation router, view overlays, and shared L2 [`AppStores`] reference.
pub struct MainWindowController {
    pub window: gtk4::Window,
    main_row: gtk4::Box,
    sidebar_box: gtk4::Box,
    decoration_bar: gtk4::Box,
    content_container: gtk4::Box,
    content_bottom_bar_host: gtk4::Box,
    content_fab_host: gtk4::Box,
    crossmouse_notice_host: gtk4::Box,
    toast_stack: gtk4::Box,
    persistent_toast_count: Rc<Cell<usize>>,
    drop_overlay: gtk4::Box,
    drop_overlay_label: gtk4::Label,
    devices_modal_host: gtk4::Box,
    token_overlay_host: gtk4::Box,

    display_server: DisplayServer,
    shell: Arc<AppShellCoordinator>,
    pub stores: Rc<AppStores>,
    pub callbacks: MainWindowCallbacks,
    events: Arc<MainEventBridge>,

    // View-scoped state (domain state lives in `self.stores`)
    pub router: RefCell<MainWindowRouter>,
    pub palette: Cell<ThemePalette>,
    last_rendered_settings: RefCell<Option<SettingsSnapshot>>,
    active_storage_stats_table: RefCell<Option<settings_pages::ActiveStorageStatsTable>>,
    active_storage_counters: RefCell<Option<settings_pages::ActiveStorageCounters>>,
    active_network_counters: RefCell<Option<settings_pages::ActiveNetworkCounters>>,
    active_mcp_page: RefCell<Option<secondary_pages::ActiveMcpPageHandle>>,
    pub(crate) extension_plugins_badge: RefCell<Option<gtk4::Box>>,
    active_notification_center: RefCell<Option<secondary_pages::ActiveNotificationCenterHandle>>,
    active_set_shortcut_modal: RefCell<Option<secondary_pages::ActiveSetShortcutModal>>,
    active_account_sign_in_modal: RefCell<Option<Rc<secondary_pages::ActiveAccountSignInModal>>>,
    pub active_pairing_code_view: RefCell<Option<devices_pages::ActivePairingCodeView>>,
    active_transfer_bottom_bar: RefCell<Option<transfer_pages::TransferBottomBarHandle>>,
    active_export_chips: RefCell<Option<transfer_pages::ActiveExportChipsHandle>>,
    pub cli_status: RefCell<Option<CliToolStatus>>,
    pub ocr_env: RefCell<Option<crate::platform::ocr::LinuxOcrEnvironment>>,
    pub cli_installing: Cell<bool>,

    // UI transient state
    has_rendered_ui: Cell<bool>,
    pub always_on_top: Cell<bool>,
    pub proxy_expanded: Cell<bool>,
    pub changelog_expanded: Cell<bool>,
    pub first_launch_completed: Cell<bool>,

    // Devices modal, generic in-window app modal, floating token popup, and view timers
    active_devices_dialog: RefCell<Option<ActiveDevicesDialog>>,
    rendered_devices_dialog: RefCell<Option<ActiveDevicesDialog>>,
    active_app_modal: RefCell<Option<ActiveAppModal>>,
    app_modal_seq: Cell<u64>,
    rendered_app_modal_seq: Cell<Option<u64>>,
    app_modal_cleanup: RefCell<Option<Rc<dyn Fn()>>>,
    active_add_device_modal: RefCell<Option<devices_pages::ActiveAddDeviceModal>>,
    add_device_dialog_seq: Cell<u64>,
    in_flight_add_device_seq: Cell<Option<u64>>,
    devices_modal_open: Cell<bool>,
    previously_focused_widget: RefCell<Option<glib::WeakRef<gtk4::Widget>>>,
    active_pairing_modal: RefCell<Option<Rc<devices_pages::ActivePairingV3Modal>>>,
    active_token_popup: RefCell<Option<devices_pages::ActiveTokenPopupStack>>,
    pairing_code_active: Cell<bool>,
    pairing_countdown_source: RefCell<Option<glib::SourceId>>,
    acceptance_renew_source: RefCell<Option<glib::SourceId>>,
    storage_stats_refresh_source: RefCell<Option<glib::SourceId>>,
    notification_time_refresh_source: RefCell<Option<glib::SourceId>>,
    account_resend_countdown_source: RefCell<Option<glib::SourceId>>,
    share_pending_source: RefCell<Option<glib::SourceId>>,
    height_preview_hide_source: RefCell<Option<glib::SourceId>>,
    height_commit_debounce: RefCell<Option<glib::SourceId>>,
    pending_search_height: Cell<Option<u32>>,
    previewing_search_height: Cell<bool>,
}

pub fn clear_box(container: &gtk4::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

pub fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn is_inside_devices_modal_card(widget: Option<gtk4::Widget>, stop_at: &gtk4::Widget) -> bool {
    let mut current = widget;
    while let Some(w) = current {
        if w == *stop_at {
            return false;
        }
        if w.has_css_class("cp-devices-modal-card") {
            return true;
        }
        current = w.parent();
    }
    false
}

fn active_monitor_usable_height(display_server: DisplayServer) -> i32 {
    let pointer = if display_server == DisplayServer::X11 {
        x11_window::query_x11_pointer_position()
    } else {
        None
    };

    let mut monitors_list = Vec::new();
    if let Some(display) = gdk::Display::default() {
        let monitors = display.monitors();
        for i in 0..monitors.n_items() {
            if let Some(obj) = monitors.item(i)
                && let Ok(mon) = obj.downcast::<gdk::Monitor>()
            {
                let g = mon.geometry();
                monitors_list.push(MonitorGeometry {
                    x: g.x(),
                    y: g.y(),
                    width: g.width(),
                    height: g.height(),
                    scale_factor: mon.scale_factor().max(1),
                });
            }
        }
    }

    if monitors_list.is_empty() {
        return MainWindowMetrics::DEFAULT_HEIGHT + MainWindowMetrics::CLAMP_MARGIN;
    }

    let active_mon = select_active_monitor(&monitors_list, pointer);
    let x11_workarea = if display_server == DisplayServer::X11 {
        x11_window::query_x11_workarea()
    } else {
        None
    };
    effective_usable_logical_height(active_mon, x11_workarea)
}
