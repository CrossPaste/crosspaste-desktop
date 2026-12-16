//! Native GTK4 Main Window (`CrossPaste`, `600×700`) matching Kotlin Desktop 1:1.
//!
//! Layout (`CrossPasteMainWindowContent.kt`, `MainMenuView.kt`, `WindowDecoration.kt`):
//! - Left `160 px` sidebar (primary top group + divider + secondary bottom group)
//! - `1 px` vertical divider
//! - Right `439 px` content pane with `64 px` top decoration bar (back + title + notification bell
//!   + always-on-top pin) and scrollable route content
//! - Overlays: `NotificationHost` toasts, Drag-and-Drop ingestion overlay, and Pairing v3 PIN modal.

pub(crate) mod commands;
pub mod devices_pages;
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
    AddDeviceOutcome, AppHost, CliInstallResult, CliToolStatus, DeviceConnectState,
    DroppedPastePayload, ExportRequest, ExportResult, ImportResult, LocaleInfo,
    NearbyDeviceViewModel, NotificationCenterSnapshot, NotificationMessageType,
    PairedDeviceViewModel, PairingSessionState, PairingV3UiError, PairingV3UiResult, PasteKind,
    PluginEnableApproval, PluginItemViewModel, SettingsPatch, SettingsSnapshot, ShortcutAction,
    ShortcutKeyViewModel, ShortcutUpdateResult, StorageStatisticsViewModel, TextArg, ThemePalette,
    UiError, UpdateCheckEvaluation, inspect_cli_tool, install_cli_tool,
};
use gtk4::gdk;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;

use crate::controllers::lifecycle::AppLifecycleController;
use crate::controllers::session::DisplayServer;
use crate::icons::CrossPasteIcon;
use crate::layout_metrics::{MonitorGeometry, select_active_monitor};
use crate::main_window_model::{
    ActiveDevicesDialog, CrossPasteWebUrl, MainWindowDropAction, MainWindowMetrics,
    MainWindowRoute, MainWindowRouter, MainWindowTrigger, McpExtensionConfig,
    PairingTokenCardLogic, SHARE_COPY_BEFORE_OPEN_DELAY_MS, SharePlatform,
    StorageStatsRequestToken, TokenViewMetrics, classify_dropped_paths,
    effective_usable_logical_height, notification_relative_time_interval_ms,
};
use crate::platform::x11_window;
use crate::stores::AppStores;
use crate::stores::devices_store::DevicesDrainOutcome;
use crate::ui::icons::icon_image;
use crate::ui::search::paste_card::sanitize_for_gtk_label;

pub const MAIN_WINDOW_TITLE: &str = "CrossPaste";

/// Callbacks from the Main Window back into the top-level Linux `ShellController`.
pub struct MainWindowCallbacks {
    pub on_quit: Rc<dyn Fn()>,
    pub on_hidden: Rc<dyn Fn()>,
    pub on_open_external: Rc<dyn Fn(&str)>,
    pub on_preview_search_height: Rc<dyn Fn(u32)>,
    pub on_end_preview_search_height: Rc<dyn Fn()>,
    pub on_check_for_updates: Rc<dyn Fn()>,
    pub on_set_hotkeys_paused: Rc<dyn Fn(bool)>,
    pub on_configure_wayland_shortcuts: Rc<dyn Fn() -> bool>,
}

/// Linux local-only clipboard MIME marker matching `crosspaste_platform::linux::mime::CROSSPASTE_ORIGIN_MIME`.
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
    ClearSavedNotifications,
    SetShortcut {
        action: ShortcutAction,
    },
    WaylandCliShortcut {
        action: ShortcutAction,
        portal_active: bool,
    },
    ExcludeAppPicker,
    Confirm(PendingConfirmModal),
}

pub enum MainEvent {
    SavedNotificationsLoadResult(Result<NotificationCenterSnapshot, UiError>),
    SavedNotificationsClearResult(Result<NotificationCenterSnapshot, UiError>),
    PluginsReloadFinished(Result<(), UiError>),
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
        started_at_ms: i64,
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
    MigrateFinished(Result<(), UiError>),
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

fn reclaim_allocator_memory() {
    #[cfg(target_env = "gnu")]
    // SAFETY: `malloc_trim(0)` is a thread-safe glibc hint with no pointer arguments.
    unsafe {
        let _ = libc::malloc_trim(0);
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

/// Owns the GTK4 Main Window, its navigation router, view overlays, and shared L2 [`AppStores`] reference.
pub struct MainWindowController {
    pub window: gtk4::Window,
    main_row: gtk4::Box,
    sidebar_box: gtk4::Box,
    decoration_bar: gtk4::Box,
    content_container: gtk4::Box,
    content_bottom_bar_host: gtk4::Box,
    content_fab_host: gtk4::Box,
    toast_stack: gtk4::Box,
    drop_overlay: gtk4::Box,
    drop_overlay_label: gtk4::Label,
    devices_modal_host: gtk4::Box,
    token_overlay_host: gtk4::Box,

    display_server: DisplayServer,
    pub lifecycle: Arc<AppLifecycleController<AppHost>>,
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
    active_notification_center: RefCell<Option<secondary_pages::ActiveNotificationCenterHandle>>,
    active_set_shortcut_modal: RefCell<Option<secondary_pages::ActiveSetShortcutModal>>,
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
    share_pending_source: RefCell<Option<glib::SourceId>>,
    height_preview_hide_source: RefCell<Option<glib::SourceId>>,
    height_commit_debounce: RefCell<Option<glib::SourceId>>,
    pending_search_height: Cell<Option<u32>>,
    previewing_search_height: Cell<bool>,
}

impl MainWindowController {
    pub fn new(
        app: &gtk4::Application,
        display_server: DisplayServer,
        lifecycle: Arc<AppLifecycleController<AppHost>>,
        stores: Rc<AppStores>,
        initial_palette: ThemePalette,
        callbacks: MainWindowCallbacks,
    ) -> Rc<Self> {
        let usable_h = active_monitor_usable_height(display_server);
        let (win_w, win_h) = MainWindowMetrics::clamped_logical_size(usable_h);

        let window = gtk4::Window::builder()
            .application(app)
            .title(MAIN_WINDOW_TITLE)
            .default_width(win_w)
            .default_height(win_h)
            .resizable(false)
            .decorated(false)
            .hide_on_close(true)
            .build();
        window.add_css_class("cp-main-window");
        crate::platform::wayland_layer_shell::apply_borderless_window_chrome(
            &window,
            display_server,
        );
        window.set_size_request(win_w, win_h);

        let overlay = gtk4::Overlay::new();
        overlay.add_css_class("cp-main-surface");
        overlay.set_overflow(gtk4::Overflow::Hidden);
        overlay.set_hexpand(true);
        overlay.set_vexpand(true);

        let main_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        main_row.set_hexpand(true);
        main_row.set_vexpand(true);

        // Left 160px sidebar column: 64px top drag strip + scrollable menu below
        let sidebar_col = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        sidebar_col.add_css_class("cp-main-sidebar");
        sidebar_col.set_width_request(MainWindowMetrics::SIDEBAR_WIDTH);
        sidebar_col.set_hexpand(false);
        sidebar_col.set_vexpand(true);

        let sidebar_drag_fill = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        sidebar_drag_fill.set_size_request(
            MainWindowMetrics::SIDEBAR_WIDTH,
            MainWindowMetrics::WINDOW_DECORATION_HEIGHT,
        );
        sidebar_drag_fill.set_hexpand(true);
        let sidebar_drag_handle = gtk4::WindowHandle::new();
        sidebar_drag_handle.add_css_class("cp-main-sidebar-drag");
        sidebar_drag_handle.set_size_request(
            MainWindowMetrics::SIDEBAR_WIDTH,
            MainWindowMetrics::WINDOW_DECORATION_HEIGHT,
        );
        sidebar_drag_handle.set_child(Some(&sidebar_drag_fill));

        let sidebar_scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .width_request(MainWindowMetrics::SIDEBAR_WIDTH)
            .hexpand(false)
            .vexpand(true)
            .build();
        sidebar_scroll.add_css_class("cp-main-sidebar-scroll");

        let sidebar_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        sidebar_box.set_vexpand(true);
        sidebar_box.set_width_request(MainWindowMetrics::SIDEBAR_WIDTH);
        sidebar_scroll.set_child(Some(&sidebar_box));

        sidebar_col.append(&sidebar_drag_handle);
        sidebar_col.append(&sidebar_scroll);

        // 1px vertical divider (spans full height including the 64px top bar)
        let divider = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        divider.add_css_class("cp-main-divider");
        divider.set_width_request(MainWindowMetrics::DIVIDER_WIDTH);
        divider.set_vexpand(true);

        // Right 439px content pane
        let right_col = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        right_col.add_css_class("cp-main-content-pane");
        right_col.set_hexpand(true);
        right_col.set_vexpand(true);
        right_col.set_width_request(MainWindowMetrics::CONTENT_WIDTH);

        let decoration_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        decoration_bar.add_css_class("cp-main-decoration");
        decoration_bar.set_size_request(-1, MainWindowMetrics::WINDOW_DECORATION_HEIGHT);
        decoration_bar.set_hexpand(true);
        decoration_bar.set_valign(gtk4::Align::Fill);

        let decoration_handle = gtk4::WindowHandle::new();
        decoration_handle.set_hexpand(true);
        decoration_handle.set_size_request(-1, MainWindowMetrics::WINDOW_DECORATION_HEIGHT);
        decoration_handle.set_child(Some(&decoration_bar));

        let content_overlay = gtk4::Overlay::new();
        content_overlay.set_hexpand(true);
        content_overlay.set_vexpand(true);

        let content_scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .hexpand(true)
            .vexpand(true)
            .build();
        content_scroll.add_css_class("cp-main-content-scroll");

        let content_container = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        content_container.set_margin_start(16);
        content_container.set_margin_end(16);
        content_container.set_margin_bottom(16);
        content_container.set_hexpand(true);
        content_container.set_vexpand(true);
        content_scroll.set_child(Some(&content_container));

        content_overlay.set_child(Some(&content_scroll));

        let content_fab_host = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        content_fab_host.set_halign(gtk4::Align::End);
        content_fab_host.set_valign(gtk4::Align::End);
        content_fab_host.set_margin_end(16);
        content_fab_host.set_margin_bottom(16);
        content_fab_host.set_visible(false);
        content_overlay.add_overlay(&content_fab_host);

        let content_bottom_bar_host = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        content_bottom_bar_host.set_hexpand(true);
        content_bottom_bar_host.set_visible(false);

        right_col.append(&decoration_handle);
        right_col.append(&content_overlay);
        right_col.append(&content_bottom_bar_host);

        main_row.append(&sidebar_col);
        main_row.append(&divider);
        main_row.append(&right_col);
        overlay.set_child(Some(&main_row));

        // Toast overlay (below 64px decoration bar, centered, 280..400px)
        let toast_stack = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        toast_stack.set_halign(gtk4::Align::Center);
        toast_stack.set_valign(gtk4::Align::Start);
        toast_stack.set_margin_top(MainWindowMetrics::WINDOW_DECORATION_HEIGHT + 6);
        toast_stack.set_can_target(false);
        overlay.add_overlay(&toast_stack);

        // Drag-and-drop overlay
        let drop_overlay = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        drop_overlay.add_css_class("cp-drop-overlay");
        drop_overlay.set_halign(gtk4::Align::Fill);
        drop_overlay.set_valign(gtk4::Align::Fill);
        drop_overlay.set_visible(false);
        drop_overlay.set_can_target(false);
        let drop_inner = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        drop_inner.set_halign(gtk4::Align::Center);
        drop_inner.set_valign(gtk4::Align::Center);
        drop_inner.set_vexpand(true);
        drop_inner.append(&icon_image(CrossPasteIcon::UploadFile, 36));
        let drop_overlay_label = gtk4::Label::new(None);
        drop_overlay_label.add_css_class("cp-row-title");
        drop_overlay_label.set_wrap(true);
        drop_overlay_label.set_justify(gtk4::Justification::Center);
        drop_inner.append(&drop_overlay_label);
        drop_overlay.append(&drop_inner);
        overlay.add_overlay(&drop_overlay);

        // Centered in-window Devices modal overlay (`DevicesModalOverlay`: scrim + 380px card)
        let devices_modal_host = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        devices_modal_host.add_css_class("cp-devices-modal-scrim");
        devices_modal_host.set_halign(gtk4::Align::Fill);
        devices_modal_host.set_valign(gtk4::Align::Fill);
        devices_modal_host.set_visible(false);
        overlay.add_overlay(&devices_modal_host);

        // Top-centered floating Acceptor PIN token card stack (`TokenPopupOverlay`, clicks outside pass through)
        let token_overlay_host = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        token_overlay_host.set_halign(gtk4::Align::Center);
        token_overlay_host.set_valign(gtk4::Align::Start);
        token_overlay_host.set_margin_top(TokenViewMetrics::TOP_OFFSET);
        token_overlay_host.set_visible(false);
        overlay.add_overlay(&token_overlay_host);

        // Linux undecorated window 1px outline matching Kotlin `MainWindow.kt#mainWindowOutline`.
        let outline_frame = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        outline_frame.add_css_class("cp-main-outline");
        outline_frame.set_halign(gtk4::Align::Fill);
        outline_frame.set_valign(gtk4::Align::Fill);
        outline_frame.set_can_target(false);
        overlay.add_overlay(&outline_frame);

        window.set_child(Some(&overlay));

        let events = MainEventBridge::new();
        events.set_notifier(Box::new(|| {
            glib::MainContext::default().invoke(drain_main_events_on_main_thread);
        }));

        let controller = Rc::new(Self {
            window,
            main_row,
            sidebar_box,
            decoration_bar,
            content_container,
            content_bottom_bar_host,
            content_fab_host,
            toast_stack,
            drop_overlay,
            drop_overlay_label,
            devices_modal_host,
            token_overlay_host,
            display_server,
            lifecycle,
            stores,
            callbacks,
            events,
            router: RefCell::new(MainWindowRouter::new(MainWindowRoute::Devices)),
            palette: Cell::new(initial_palette),
            last_rendered_settings: RefCell::new(None),
            active_storage_stats_table: RefCell::new(None),
            active_storage_counters: RefCell::new(None),
            active_network_counters: RefCell::new(None),
            active_mcp_page: RefCell::new(None),
            active_notification_center: RefCell::new(None),
            active_set_shortcut_modal: RefCell::new(None),
            active_pairing_code_view: RefCell::new(None),
            active_transfer_bottom_bar: RefCell::new(None),
            active_export_chips: RefCell::new(None),
            cli_status: RefCell::new(None),
            ocr_env: RefCell::new(None),
            cli_installing: Cell::new(false),
            always_on_top: Cell::new(false),
            proxy_expanded: Cell::new(false),
            changelog_expanded: Cell::new(false),
            first_launch_completed: Cell::new(false),
            active_devices_dialog: RefCell::new(None),
            rendered_devices_dialog: RefCell::new(None),
            active_app_modal: RefCell::new(None),
            app_modal_seq: Cell::new(0),
            rendered_app_modal_seq: Cell::new(None),
            app_modal_cleanup: RefCell::new(None),
            active_add_device_modal: RefCell::new(None),
            add_device_dialog_seq: Cell::new(0),
            in_flight_add_device_seq: Cell::new(None),
            devices_modal_open: Cell::new(false),
            previously_focused_widget: RefCell::new(None),
            active_pairing_modal: RefCell::new(None),
            active_token_popup: RefCell::new(None),
            pairing_code_active: Cell::new(false),
            pairing_countdown_source: RefCell::new(None),
            acceptance_renew_source: RefCell::new(None),
            storage_stats_refresh_source: RefCell::new(None),
            notification_time_refresh_source: RefCell::new(None),
            share_pending_source: RefCell::new(None),
            height_preview_hide_source: RefCell::new(None),
            height_commit_debounce: RefCell::new(None),
            pending_search_height: Cell::new(None),
            previewing_search_height: Cell::new(false),
            has_rendered_ui: Cell::new(false),
        });

        ACTIVE_MAIN_WINDOW.with(|slot| {
            *slot.borrow_mut() = Some(Rc::downgrade(&controller));
        });

        controller.wire_window_events();
        controller.wire_drop_target();
        controller
    }

    fn wire_window_events(self: &Rc<Self>) {
        // Hide cleanly on close and stop PairingCode/height-preview sessions.
        {
            let ctrl = self.clone();
            self.window.connect_close_request(move |_| {
                ctrl.on_window_hidden();
                ctrl.teardown_hidden_ui();
                ctrl.window.set_visible(false);
                (ctrl.callbacks.on_hidden)();
                glib::Propagation::Stop
            });
        }

        // Backdrop scrim click dismisses open in-window Devices modal (1:1 Kotlin/macOS/Windows).
        // Hit-test via `pick()` rather than claiming `pressed` on the modal card, so child
        // GtkButtons, GtkEntries, and selectable labels receive uninterrupted pointer events.
        {
            let ctrl = self.clone();
            let scrim_click = gtk4::GestureClick::new();
            scrim_click.set_button(1);
            let pressed_on_scrim = Rc::new(Cell::new(false));
            let host_weak = self.devices_modal_host.downgrade();
            {
                let pressed = pressed_on_scrim.clone();
                let host_w = host_weak.clone();
                scrim_click.connect_pressed(move |_, _, x, y| {
                    let on_scrim = host_w.upgrade().is_some_and(|host| {
                        let picked = host.pick(x, y, gtk4::PickFlags::DEFAULT);
                        !is_inside_devices_modal_card(picked, host.upcast_ref())
                    });
                    pressed.set(on_scrim);
                });
            }
            scrim_click.connect_released(move |_, _, x, y| {
                if !pressed_on_scrim.replace(false) {
                    return;
                }
                let released_on_scrim = host_weak.upgrade().is_some_and(|host| {
                    let picked = host.pick(x, y, gtk4::PickFlags::DEFAULT);
                    !is_inside_devices_modal_card(picked, host.upcast_ref())
                });
                if released_on_scrim {
                    ctrl.handle_devices_modal_backdrop_click();
                }
            });
            self.devices_modal_host.add_controller(scrim_click);
        }

        // Esc closes modal overlay or navigates back when on a sub-page.
        {
            let ctrl = self.clone();
            let key_ctrl = gtk4::EventControllerKey::new();
            key_ctrl.connect_key_pressed(move |_, key, _, modifiers| {
                if key == gdk::Key::Escape {
                    if let Some(modal) = ctrl.active_pairing_modal.borrow().clone() {
                        modal.cancel_pairing(&ctrl);
                        return glib::Propagation::Stop;
                    }
                    if ctrl.active_devices_dialog.borrow().is_some() {
                        if !ctrl.is_add_device_busy() {
                            ctrl.close_devices_dialog();
                        }
                        return glib::Propagation::Stop;
                    }
                    if ctrl.active_app_modal.borrow().is_some() {
                        ctrl.close_app_modal();
                        return glib::Propagation::Stop;
                    }
                    if ctrl.router.borrow().can_navigate_back() {
                        ctrl.navigate_back();
                        return glib::Propagation::Stop;
                    }
                }
                if modifiers.contains(gdk::ModifierType::CONTROL_MASK)
                    && matches!(key, gdk::Key::q | gdk::Key::Q)
                {
                    (ctrl.callbacks.on_quit)();
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
            self.window.add_controller(key_ctrl);
        }

        // Reapply X11 always-on-top when mapped.
        {
            let ctrl = self.clone();
            self.window.connect_map(move |_| {
                if ctrl.always_on_top.get() {
                    ctrl.apply_x11_always_on_top();
                }
            });
        }

        // Capture pointer/touch release at the window level so releasing a Scale drag (even when
        // the pointer moved outside the Scale widget) commits any pending Search Window height
        // immediately without fighting GtkScale's internal GestureDrag claim.
        {
            let ctrl = self.clone();
            let legacy = gtk4::EventControllerLegacy::new();
            legacy.set_propagation_phase(gtk4::PropagationPhase::Capture);
            legacy.connect_event(move |_, event| {
                if matches!(
                    event.event_type(),
                    gdk::EventType::ButtonRelease | gdk::EventType::TouchEnd
                ) && let Some(h) = ctrl.pending_search_height.get()
                {
                    ctrl.commit_search_height(h);
                }
                glib::Propagation::Proceed
            });
            self.window.add_controller(legacy);
        }
    }

    fn wire_drop_target(self: &Rc<Self>) {
        let drop_target = gtk4::DropTarget::builder()
            .actions(gdk::DragAction::COPY)
            .build();
        drop_target.set_types(&[gdk::FileList::static_type(), gio::File::static_type()]);
        {
            let ctrl = self.clone();
            drop_target.connect_enter(move |_, _, _| {
                let on_import = ctrl.router.borrow().current_route() == MainWindowRoute::ImportData;
                let key = if on_import {
                    "drop_to_import"
                } else {
                    "drop_to_clipboard_and_sync"
                };
                ctrl.drop_overlay_label.set_text(&ctrl.translate(key));
                ctrl.drop_overlay.set_visible(true);
                gdk::DragAction::COPY
            });
        }
        {
            let ctrl = self.clone();
            drop_target.connect_leave(move |_| {
                ctrl.drop_overlay.set_visible(false);
            });
        }
        {
            let ctrl = self.clone();
            drop_target.connect_drop(move |_, value, _, _| {
                ctrl.drop_overlay.set_visible(false);
                let paths: Vec<PathBuf> = if let Ok(list) = value.get::<gdk::FileList>() {
                    list.files().into_iter().filter_map(|f| f.path()).collect()
                } else if let Ok(file) = value.get::<gio::File>() {
                    file.path().into_iter().collect()
                } else {
                    return false;
                };
                let on_import = ctrl.router.borrow().current_route() == MainWindowRoute::ImportData;
                let Some(action) = classify_dropped_paths(paths, on_import) else {
                    return false;
                };
                match action {
                    MainWindowDropAction::ImportSingle(path) => {
                        ctrl.select_import_file(path);
                        ctrl.navigate_and_clear_stack(MainWindowRoute::ImportData, None);
                    }
                    MainWindowDropAction::RejectImport => {
                        ctrl.show_toast(
                            &ctrl.translate("import_fail"),
                            Some(&ctrl.translate("drop_import_hint")),
                            NotificationMessageType::Warning,
                            3_500,
                        );
                    }
                    MainWindowDropAction::SyncFiles(file_paths) => {
                        ctrl.spawn_consume_dropped_files(file_paths);
                    }
                }
                true
            });
        }
        self.window.add_controller(drop_target);
    }

    // ========================================================================
    // Lifecycle & External Coordination
    // ========================================================================

    pub fn detach_subscriptions(&self) {
        self.on_window_hidden();
    }

    /// Shows the Main Window at `route` (clearing stack if `clear_stack`).
    pub fn show_route(
        self: &Rc<Self>,
        route: MainWindowRoute,
        trigger: MainWindowTrigger,
        activation_token: Option<String>,
    ) {
        let usable_h = active_monitor_usable_height(self.display_server);
        let (win_w, win_h) = MainWindowMetrics::clamped_logical_size(usable_h);
        self.window.set_default_size(win_w, win_h);
        self.window.set_size_request(win_w, win_h);

        let prev_route = self.router.borrow().current_route();
        self.router
            .borrow_mut()
            .navigate_and_clear_stack(route, None);
        self.on_route_changed(prev_route, route, trigger);

        if let Some(token) = activation_token {
            self.window.set_startup_id(&token);
        }
        self.window.set_visible(true);
        self.window.present();
        if self.always_on_top.get() {
            self.apply_x11_always_on_top();
        }
    }

    /// Brings the Main Window to the foreground on its current route without switching pages
    /// or re-arming local pairing acceptance (1:1 with macOS `show(route: nil, trigger: .system)`
    /// and Windows `OpenManagementWindow(route: null, trigger: MainWindowTrigger.System)`).
    pub fn present_current_route_for_system_wake(self: &Rc<Self>) {
        let was_visible = self.window.is_visible();
        if !was_visible {
            let usable_h = active_monitor_usable_height(self.display_server);
            let (win_w, win_h) = MainWindowMetrics::clamped_logical_size(usable_h);
            self.window.set_default_size(win_w, win_h);
            self.window.set_size_request(win_w, win_h);
        }

        if !was_visible && self.router.borrow().current_route() == MainWindowRoute::PairingCode {
            self.start_pairing_code_session(MainWindowTrigger::System);
        }

        if !self.has_rendered_ui.get() {
            self.render_all();
        }
        self.window.set_visible(true);
        self.window.present();
        if self.always_on_top.get() {
            self.apply_x11_always_on_top();
        }
    }

    pub fn navigate(self: &Rc<Self>, route: MainWindowRoute, parameter: Option<String>) {
        let prev = self.router.borrow().current_route();
        if self.router.borrow_mut().navigate(route, parameter) {
            self.on_route_changed(prev, route, MainWindowTrigger::User);
        }
    }

    pub fn navigate_and_clear_stack(
        self: &Rc<Self>,
        route: MainWindowRoute,
        parameter: Option<String>,
    ) {
        let prev = self.router.borrow().current_route();
        if self
            .router
            .borrow_mut()
            .navigate_and_clear_stack(route, parameter)
        {
            self.on_route_changed(prev, route, MainWindowTrigger::User);
        }
    }

    pub fn navigate_back(self: &Rc<Self>) {
        let prev = self.router.borrow().current_route();
        if self.router.borrow_mut().navigate_back() {
            let next = self.router.borrow().current_route();
            self.on_route_changed(prev, next, MainWindowTrigger::User);
        }
    }

    fn on_route_changed(
        self: &Rc<Self>,
        prev: MainWindowRoute,
        next: MainWindowRoute,
        trigger: MainWindowTrigger,
    ) {
        // Leaving Appearance page cancels any active Search Window height preview.
        if prev == MainWindowRoute::AppearanceSettings
            && next != MainWindowRoute::AppearanceSettings
        {
            self.end_search_height_preview();
        }

        // Entering Devices refreshes all devices (1:1 Kotlin `DevicesContentView.kt`).
        if next == MainWindowRoute::Devices {
            self.spawn_refresh_all_devices();
        }

        // Entering/leaving PairingCode manages QR rotation & local Pairing v3 acceptance window.
        if prev == MainWindowRoute::PairingCode && next != MainWindowRoute::PairingCode {
            self.stop_pairing_code_session();
        }
        if next == MainWindowRoute::PairingCode {
            self.start_pairing_code_session(trigger);
        }

        // Entering/leaving StorageSettings manages 5s statistics refresh (matches Kotlin/macOS/Windows).
        if prev == MainWindowRoute::StorageSettings && next != MainWindowRoute::StorageSettings {
            self.stop_storage_stats_refresh();
        }
        if next == MainWindowRoute::StorageSettings {
            self.spawn_load_storage_stats();
            self.start_storage_stats_refresh();
        }

        // Entering SourceControl refreshes distinct paste sources.
        if next == MainWindowRoute::SourceControl {
            self.spawn_load_distinct_sources();
        }

        // Entering CliTool probes CLI availability off-thread.
        if next == MainWindowRoute::CliTool {
            self.spawn_inspect_cli_tool();
        }

        // Entering OcrSettings probes local Tesseract binary & language packs off-thread.
        if next == MainWindowRoute::OcrSettings {
            self.spawn_probe_ocr();
        }

        // Entering Plugins refreshes installed plugins off-thread (matches macOS/Windows parity).
        if next == MainWindowRoute::Plugins {
            self.spawn_reload_plugins();
        }

        // Entering ChangeLog clears the unread badge by recording current app version.
        if next == MainWindowRoute::ChangeLog {
            self.mark_changelog_seen();
        }

        // Entering ExportData seeds default max file size limit once from settings.
        if next == MainWindowRoute::ExportData
            && let Some(limit) = self
                .stores
                .settings
                .borrow()
                .snapshot()
                .map(|s| s.max_sync_file_size_mib)
        {
            self.stores
                .storage
                .borrow_mut()
                .export_state_mut()
                .sync_default_limit_if_unset(limit);
        }

        // Leaving McpSettings discards any queued copy-after-save action.
        if prev == MainWindowRoute::McpSettings && next != MainWindowRoute::McpSettings {
            self.stores
                .settings
                .borrow_mut()
                .set_pending_mcp_copy(false);
        }

        // Leaving Share cancels any pending delayed share action (1:1 macOS/Windows).
        if prev == MainWindowRoute::Share && next != MainWindowRoute::Share {
            self.cancel_pending_share_action();
        }

        // Entering/leaving NotificationCenter manages async load + relative-time timer.
        if prev == MainWindowRoute::NotificationCenter
            && next != MainWindowRoute::NotificationCenter
        {
            self.stop_notification_time_refresh();
        }
        if next == MainWindowRoute::NotificationCenter {
            self.spawn_load_saved_notifications();
            self.reschedule_notification_time_refresh();
        }

        self.render_all();
    }

    fn on_window_hidden(&self) {
        self.stop_pairing_code_session();
        self.stop_storage_stats_refresh();
        self.stop_notification_time_refresh();
        self.stores
            .settings
            .borrow_mut()
            .set_pending_mcp_copy(false);
        self.cancel_pending_share_action();
        self.end_search_height_preview();
        if self.active_app_modal.borrow_mut().take().is_some() {
            self.run_app_modal_cleanup();
            self.active_set_shortcut_modal.borrow_mut().take();
            self.rendered_app_modal_seq.set(None);
            if self.active_pairing_modal.borrow().is_none()
                && self.active_devices_dialog.borrow().is_none()
            {
                clear_box(&self.devices_modal_host);
                self.devices_modal_open.set(false);
                self.devices_modal_host.set_visible(false);
                self.main_row.set_can_focus(true);
                self.main_row.set_can_target(true);
            }
        }
    }

    /// Returns true when the Main Window is hidden and has no mounted page UI, so background
    /// store events skip building GTK widget trees until the window is presented.
    fn should_skip_background_render(&self) -> bool {
        !self.window.is_visible() && !self.has_rendered_ui.get()
    }

    /// Unmounts the rendered sidebar/content widget trees and reclaims freed allocator pages
    /// when the Main Window closes/hides so QR surfaces and settings pages do not stay resident.
    fn teardown_hidden_ui(&self) {
        if let Some(src) = self.pairing_countdown_source.borrow_mut().take() {
            src.remove();
        }
        self.active_token_popup.borrow_mut().take();
        clear_box(&self.token_overlay_host);
        self.token_overlay_host.set_visible(false);
        self.active_storage_stats_table.borrow_mut().take();
        self.active_storage_counters.borrow_mut().take();
        self.active_network_counters.borrow_mut().take();
        self.active_mcp_page.borrow_mut().take();
        self.active_notification_center.borrow_mut().take();
        self.active_pairing_code_view.borrow_mut().take();
        self.active_transfer_bottom_bar.borrow_mut().take();
        self.active_export_chips.borrow_mut().take();
        clear_box(&self.content_container);
        clear_box(&self.content_bottom_bar_host);
        self.content_bottom_bar_host.set_visible(false);
        clear_box(&self.sidebar_box);
        clear_box(&self.decoration_bar);
        self.has_rendered_ui.set(false);
        reclaim_allocator_memory();
    }

    pub fn hide_window(&self) {
        self.on_window_hidden();
        self.teardown_hidden_ui();
        self.window.set_visible(false);
        (self.callbacks.on_hidden)();
    }

    fn reschedule_notification_time_refresh(self: &Rc<Self>) {
        self.stop_notification_time_refresh();
        if self.should_skip_background_render()
            || self.router.borrow().current_route() != MainWindowRoute::NotificationCenter
        {
            return;
        }
        let newest_ms = self
            .stores
            .notifications
            .borrow()
            .saved_notifications()
            .and_then(|s| s.entries.first())
            .map(|e| e.created_at_ms);
        let Some(newest_ms) = newest_ms else {
            return;
        };
        let interval_ms = notification_relative_time_interval_ms(newest_ms, now_epoch_ms());
        let ctrl_weak = Rc::downgrade(self);
        let src = glib::timeout_add_local_once(Duration::from_millis(interval_ms), move || {
            let Some(ctrl) = ctrl_weak.upgrade() else {
                return;
            };
            ctrl.notification_time_refresh_source.borrow_mut().take();
            if !ctrl.window.is_visible()
                || ctrl.router.borrow().current_route() != MainWindowRoute::NotificationCenter
            {
                return;
            }
            if let Some(host) = ctrl.lifecycle.active_host() {
                let refreshed = host.current_saved_notifications();
                if ctrl.apply_saved_notifications_snapshot(refreshed) {
                    // Update relative-time labels in place so keyboard focus on buttons (such as
                    // "Clear all") is preserved across 1s/30s ticks.
                    if !ctrl.sync_notification_relative_times_in_place() {
                        ctrl.render_content();
                    }
                }
            }
            ctrl.reschedule_notification_time_refresh();
        });
        *self.notification_time_refresh_source.borrow_mut() = Some(src);
    }

    /// Applies `snapshot` only if its revision does not regress behind the currently held snapshot.
    /// Returns `true` when `saved_notifications` was updated.
    pub fn apply_saved_notifications_snapshot(&self, snapshot: NotificationCenterSnapshot) -> bool {
        self.stores
            .notifications
            .borrow_mut()
            .apply_saved_snapshot(snapshot)
    }

    pub fn sync_notification_relative_times_in_place(&self) -> bool {
        let store = self.stores.notifications.borrow();
        let Some(entries) = store.saved_notifications().map(|s| s.entries.as_slice()) else {
            return false;
        };
        self.active_notification_center
            .borrow()
            .as_ref()
            .is_some_and(|handle| handle.update_relative_times(entries))
    }

    pub fn apply_settings_snapshot(&self, snapshot: SettingsSnapshot) -> bool {
        let applied = self
            .stores
            .settings
            .borrow_mut()
            .apply_settings_snapshot(snapshot.clone());
        if applied {
            *self.last_rendered_settings.borrow_mut() = Some(snapshot);
        }
        applied
    }

    pub fn effective_mcp_server_enabled(&self, persisted: bool) -> bool {
        let store = self.stores.settings.borrow();
        store
            .pending_mcp_toggle()
            .or_else(|| store.in_flight_mcp_toggle())
            .unwrap_or(persisted)
    }

    pub fn sync_mcp_page_in_place(&self, settings: &SettingsSnapshot, force_port: bool) -> bool {
        let updating = self.stores.settings.borrow().is_mcp_updating();
        let effective_enabled = self.effective_mcp_server_enabled(settings.enable_mcp_server);
        self.active_mcp_page
            .borrow()
            .as_ref()
            .is_some_and(|handle| handle.sync(settings, effective_enabled, updating, force_port))
    }

    fn stop_notification_time_refresh(&self) {
        if let Some(src) = self.notification_time_refresh_source.borrow_mut().take() {
            src.remove();
        }
    }

    pub fn cancel_pending_share_action(&self) {
        if let Some(src) = self.share_pending_source.borrow_mut().take() {
            src.remove();
        }
    }

    fn start_storage_stats_refresh(self: &Rc<Self>) {
        if self.storage_stats_refresh_source.borrow().is_some() {
            return;
        }
        let ctrl_weak = Rc::downgrade(self);
        let src = glib::timeout_add_local(Duration::from_secs(5), move || {
            let Some(ctrl) = ctrl_weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if !ctrl.window.is_visible()
                || ctrl.router.borrow().current_route() != MainWindowRoute::StorageSettings
            {
                ctrl.storage_stats_refresh_source.borrow_mut().take();
                return glib::ControlFlow::Break;
            }
            ctrl.spawn_load_storage_stats_periodic();
            glib::ControlFlow::Continue
        });
        *self.storage_stats_refresh_source.borrow_mut() = Some(src);
    }

    fn stop_storage_stats_refresh(&self) {
        if let Some(src) = self.storage_stats_refresh_source.borrow_mut().take() {
            src.remove();
        }
        self.stores
            .storage
            .borrow_mut()
            .stats_tracker_mut()
            .reset_generation();
    }

    pub fn register_storage_stats_table(&self, table: settings_pages::ActiveStorageStatsTable) {
        *self.active_storage_stats_table.borrow_mut() = Some(table);
    }

    pub fn register_storage_counters(&self, counters: settings_pages::ActiveStorageCounters) {
        *self.active_storage_counters.borrow_mut() = Some(counters);
    }

    pub fn register_network_counters(&self, counters: settings_pages::ActiveNetworkCounters) {
        *self.active_network_counters.borrow_mut() = Some(counters);
    }

    pub fn register_pairing_code_view(&self, view: devices_pages::ActivePairingCodeView) {
        *self.active_pairing_code_view.borrow_mut() = Some(view);
    }

    fn sync_storage_counters_in_place(&self, settings: &SettingsSnapshot) -> bool {
        let counters = self.active_storage_counters.borrow().clone();
        if let Some(counters) = counters {
            if counters.sync_from_settings(settings) {
                return true;
            }
            self.active_storage_counters.borrow_mut().take();
        }
        false
    }

    fn sync_network_counters_in_place(&self, settings: &SettingsSnapshot) -> bool {
        let counters = self.active_network_counters.borrow().clone();
        if let Some(counters) = counters {
            if counters.sync_from_settings(settings) {
                return true;
            }
            self.active_network_counters.borrow_mut().take();
        }
        false
    }

    fn refresh_storage_stats_table(&self) -> bool {
        let table = self.active_storage_stats_table.borrow().clone();
        if let Some(table) = table {
            let store = self.stores.storage.borrow();
            let updated = table.update_stats(store.storage_stats());
            drop(store);
            if updated {
                return true;
            }
            self.active_storage_stats_table.borrow_mut().take();
        }
        false
    }

    pub fn set_storage_stats_tagged_only(self: &Rc<Self>, tagged_only: bool) {
        let changed = {
            let mut store = self.stores.storage.borrow_mut();
            if store.storage_stats_tagged_only() != tagged_only {
                store.set_storage_stats_tagged_only(tagged_only);
                store.stats_tracker_mut().reset_generation();
                store.set_storage_stats(None);
                true
            } else {
                false
            }
        };
        if changed {
            let updated_in_place = {
                let table = self.active_storage_stats_table.borrow().clone();
                table.is_some_and(|t| t.set_tagged_only(tagged_only) && t.update_stats(None))
            };
            if !updated_in_place {
                self.active_storage_stats_table.borrow_mut().take();
                self.render_content();
            }
            self.spawn_load_storage_stats();
        }
    }

    /// Refreshes the Shortcuts page if visible after X11/KDE conflict set updates in [`ShortcutsStore`].
    pub fn on_hotkey_conflicts_updated(self: &Rc<Self>) {
        if self.window.is_visible()
            && self.router.borrow().current_route() == MainWindowRoute::ShortcutKeys
        {
            self.render_content();
        }
    }

    /// Refreshes the Shortcuts page if visible after Wayland `GlobalShortcuts` state updates in [`ShortcutsStore`].
    pub fn on_wayland_shortcuts_updated(self: &Rc<Self>) {
        if self.window.is_visible()
            && self.router.borrow().current_route() == MainWindowRoute::ShortcutKeys
        {
            self.render_content();
        }
    }

    pub fn on_network_interfaces_updated(self: &Rc<Self>) {
        if self.should_skip_background_render() {
            return;
        }
        if self.router.borrow().current_route() == MainWindowRoute::NetworkSettings {
            self.render_content();
        }
    }

    pub fn on_shortcuts_updated(self: &Rc<Self>) {
        if self.should_skip_background_render() {
            return;
        }
        if self.router.borrow().current_route() == MainWindowRoute::ShortcutKeys {
            self.render_content();
        }
    }

    pub fn on_saved_notifications_updated(self: &Rc<Self>) {
        if self.should_skip_background_render() {
            return;
        }
        self.render_decoration_bar();
        if self.router.borrow().current_route() == MainWindowRoute::NotificationCenter {
            if !self.sync_notification_relative_times_in_place() {
                self.render_content();
            }
            self.reschedule_notification_time_refresh();
        }
    }

    pub fn on_plugins_updated(self: &Rc<Self>) {
        // Manifest drift guard: dismiss an open EnablePlugin consent modal if the
        // plugin manifest or eligibility changed since the dialog was opened.
        let should_dismiss_consent = matches!(
            self.active_app_modal.borrow().as_ref(),
            Some(ActiveAppModal::EnablePlugin(pending))
                if !self.stores.plugins.borrow().is_consent_still_valid(pending)
        );
        if should_dismiss_consent {
            self.close_app_modal();
        }
        if self.should_skip_background_render() {
            return;
        }
        if self.router.borrow().current_route() == MainWindowRoute::Plugins {
            self.render_content();
        }
    }

    #[cfg(test)]
    pub(crate) fn handle_devices_snapshot(
        self: &Rc<Self>,
        snapshot: crosspaste_ui_core::DevicesSnapshot,
    ) {
        let outcome = self.stores.devices.borrow_mut().apply_snapshot(snapshot);
        self.on_devices_updated(outcome);
    }

    pub fn on_devices_updated(self: &Rc<Self>, outcome: DevicesDrainOutcome) {
        // Auto-dismiss `TRUSTED` and `CANCELLED` acceptor sessions (Kotlin `PairingV3SelfDismissEffect`).
        if !outcome.self_dismiss_ids.is_empty()
            && let Some(host) = self.lifecycle.active_host()
        {
            for sid in outcome.self_dismiss_ids {
                let h = host.clone();
                std::thread::spawn(move || {
                    let _ = h.pairing_v3_dismiss(&sid);
                });
            }
        }

        // Remote `/sync/showPairingCode` wakeup or incoming acceptor PIN token: bring Main Window
        // forward on its current route so `TokenPopupOverlay` displays over whichever page is open
        // without hijacking navigation to `PairingCode` (1:1 macOS/Windows).
        if outcome.should_wake_window {
            self.present_current_route_for_system_wake();
        }

        if self.should_skip_background_render() {
            return;
        }

        self.render_devices_modal();
        self.render_token_overlay();
        if self
            .active_token_popup
            .borrow()
            .as_ref()
            .is_some_and(devices_pages::ActiveTokenPopupStack::has_any_active_pin)
        {
            self.ensure_pairing_countdown_timer();
        }

        // Auto-return to Devices when the device shown in a detail page disappears (1:1 Kotlin/macOS/Windows).
        let route = self.router.borrow().current_route();
        let param = self
            .router
            .borrow()
            .current_parameter()
            .map(ToOwned::to_owned);
        if route == MainWindowRoute::DeviceDetail
            && param
                .as_deref()
                .is_none_or(|id| self.paired_device(id).is_none())
        {
            self.navigate_and_clear_stack(MainWindowRoute::Devices, None);
            return;
        }
        if route == MainWindowRoute::NearbyDeviceDetail
            && param
                .as_deref()
                .is_none_or(|id| self.nearby_device(id).is_none())
        {
            self.navigate_and_clear_stack(MainWindowRoute::Devices, None);
            return;
        }

        if route == MainWindowRoute::PairingCode {
            if devices_pages::refresh_pairing_code_countdown(self) {
                return;
            }
            self.render_content();
        } else if matches!(
            route,
            MainWindowRoute::Devices
                | MainWindowRoute::DeviceDetail
                | MainWindowRoute::NearbyDeviceDetail
                | MainWindowRoute::NetworkSettings
        ) {
            self.render_content();
        }
    }

    fn drain_storage_progress_mailboxes(self: &Rc<Self>) {
        let export_view = self.stores.storage.borrow_mut().drain_export_progress();
        let import_view = self.stores.storage.borrow_mut().drain_import_progress();

        if self.should_skip_background_render() {
            return;
        }

        if let Some(view) = export_view
            && self.router.borrow().current_route() == MainWindowRoute::ExportData
        {
            let updated_in_place = self
                .active_transfer_bottom_bar
                .borrow()
                .as_ref()
                .filter(|h| h.mode() == transfer_pages::TransferBottomBarMode::Export)
                .is_some_and(|h| h.sync(self, view.running, view.progress, view.can_start));
            if !updated_in_place {
                self.render_content();
            }
        }

        if let Some(view) = import_view
            && self.router.borrow().current_route() == MainWindowRoute::ImportData
        {
            let updated_in_place = self
                .active_transfer_bottom_bar
                .borrow()
                .as_ref()
                .filter(|h| h.mode() == transfer_pages::TransferBottomBarMode::Import)
                .is_some_and(|h| h.sync(self, view.running, view.progress, view.can_start));
            if !updated_in_place {
                self.render_content();
            }
        }
    }

    /// Hides the Main Window when it is visible and has no active modal dialog (such as a file
    /// chooser, shortcut capture dialog, confirmation dialog, or pairing PIN overlay).
    /// Matches Kotlin `DesktopShortKeysAction.hideWindow()`.
    pub fn hide_if_visible_without_modal(&self) -> bool {
        if !self.window.is_visible() {
            return false;
        }
        if self.devices_modal_host.is_visible()
            || self.token_overlay_host.is_visible()
            || widgets::has_active_native_file_chooser()
        {
            return false;
        }
        // Check all GTK toplevel windows (not just `app.windows()`), because modal child dialogs
        // built with `transient_for` + `modal(true)` without `.application(...)` are not listed
        // in `GtkApplication::windows()`.
        let toplevels = gtk4::Window::toplevels();
        for idx in 0..toplevels.n_items() {
            if let Some(win) = toplevels
                .item(idx)
                .and_then(|obj| obj.downcast::<gtk4::Window>().ok())
                && win != self.window
                && win.is_visible()
                && win.transient_for().as_ref() == Some(&self.window)
            {
                return false;
            }
        }
        self.window.set_visible(false);
        self.on_window_hidden();
        self.teardown_hidden_ui();
        (self.callbacks.on_hidden)();
        true
    }

    pub fn set_first_launch_completed(self: &Rc<Self>, completed: bool) {
        if self.first_launch_completed.replace(completed) != completed
            && !self.should_skip_background_render()
        {
            self.render_sidebar();
        }
    }

    pub fn on_settings_updated(self: &Rc<Self>, snapshot: &SettingsSnapshot) {
        let prev = self.last_rendered_settings.replace(Some(snapshot.clone()));
        let export_limit_synced = self
            .stores
            .storage
            .borrow_mut()
            .export_state_mut()
            .sync_default_limit_if_unset(snapshot.max_sync_file_size_mib);
        if self.should_skip_background_render() {
            return;
        }
        if prev.as_ref().is_none_or(|p| {
            p.show_changelog_badge != snapshot.show_changelog_badge
                || p.show_tutorial != snapshot.show_tutorial
        }) {
            self.render_sidebar();
        }
        let route = self.router.borrow().current_route();
        if route == MainWindowRoute::ExportData && export_limit_synced {
            self.render_content();
            return;
        }
        // Do not destroy the active Appearance height slider mid-preview when an echoed
        // height-only snapshot arrives.
        if route == MainWindowRoute::AppearanceSettings
            && self.previewing_search_height.get()
            && prev.as_ref().is_some_and(|p| {
                p.theme_mode == snapshot.theme_mode
                    && p.font == snapshot.font
                    && p.show_paste_panel_button == snapshot.show_paste_panel_button
                    && p.paste_panel_button_size == snapshot.paste_panel_button_size
            })
        {
            return;
        }
        // Sync numeric counters in place on Storage/Network pages so saving one counter on blur
        // never tears down a sibling counter's focus or uncommitted draft.
        if route == MainWindowRoute::StorageSettings
            && prev.as_ref().is_some_and(|p| {
                settings_pages::storage_settings_only_counters_changed(p, snapshot)
            })
            && self.sync_storage_counters_in_place(snapshot)
        {
            return;
        }
        if route == MainWindowRoute::NetworkSettings
            && prev.as_ref().is_some_and(|p| {
                settings_pages::network_settings_only_counters_changed(p, snapshot)
            })
            && self.sync_network_counters_in_place(snapshot)
        {
            return;
        }
        if route == MainWindowRoute::McpSettings && self.sync_mcp_page_in_place(snapshot, false) {
            return;
        }
        if route == MainWindowRoute::OcrSettings
            && self.stores.settings.borrow().ocr_save_queue().is_busy()
        {
            return;
        }
        if matches!(
            route,
            MainWindowRoute::PairingCode
                | MainWindowRoute::Settings
                | MainWindowRoute::AppearanceSettings
                | MainWindowRoute::PasteboardSettings
                | MainWindowRoute::SourceControl
                | MainWindowRoute::NetworkSettings
                | MainWindowRoute::StorageSettings
                | MainWindowRoute::Extension
                | MainWindowRoute::McpSettings
                | MainWindowRoute::OcrSettings
                | MainWindowRoute::About
        ) {
            self.render_content();
        }
    }

    pub fn on_theme_updated(self: &Rc<Self>, palette: ThemePalette) {
        self.palette.set(palette);
        if self.should_skip_background_render() {
            return;
        }
        self.render_all();
    }

    pub fn on_locale_updated(self: &Rc<Self>) {
        if self.should_skip_background_render() {
            return;
        }
        self.render_all();
    }

    pub fn show_toast(
        &self,
        title: &str,
        message: Option<&str>,
        kind: NotificationMessageType,
        duration_ms: u64,
    ) {
        if !self.window.is_visible() {
            return;
        }
        let css_class = match kind {
            NotificationMessageType::Info => "cp-toast-info",
            NotificationMessageType::Success => "cp-toast-success",
            NotificationMessageType::Warning => "cp-toast-warn",
            NotificationMessageType::Error => "cp-toast-error",
        };
        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        card.add_css_class(css_class);
        card.set_size_request(280, -1);

        let title_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(title)));
        title_lbl.set_xalign(0.0);
        title_lbl.set_wrap(true);
        title_lbl.set_max_width_chars(48);
        card.append(&title_lbl);

        if let Some(msg) = message
            && !msg.is_empty()
        {
            let msg_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(msg)));
            msg_lbl.set_xalign(0.0);
            msg_lbl.set_wrap(true);
            msg_lbl.set_max_width_chars(48);
            card.append(&msg_lbl);
        }

        self.toast_stack.append(&card);

        let stack_weak = self.toast_stack.downgrade();
        let card_weak = card.downgrade();
        glib::timeout_add_local_once(Duration::from_millis(duration_ms.max(1_500)), move || {
            if let (Some(stack), Some(c)) = (stack_weak.upgrade(), card_weak.upgrade()) {
                stack.remove(&c);
            }
        });
    }

    /// Refreshes the sidebar indicator and ChangeLog update banner when [`UpdateCheckStore`]
    /// records a changed release evaluation.
    pub fn on_latest_update_changed(self: &Rc<Self>) {
        if self.should_skip_background_render() {
            return;
        }
        self.render_sidebar();
        if self.router.borrow().current_route() == MainWindowRoute::ChangeLog {
            self.render_content();
        }
    }

    /// Shows the in-app Update Available dialog when a newer release is found.
    pub fn show_update_dialog(self: &Rc<Self>, eval: UpdateCheckEvaluation) {
        let dialog = gtk4::Window::builder()
            .transient_for(&self.window)
            .modal(true)
            .title(self.translate("update_available"))
            .default_width(380)
            .resizable(false)
            .build();
        dialog.add_css_class("cp-main-window");

        let root = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
        root.set_margin_top(18);
        root.set_margin_bottom(18);
        root.set_margin_start(18);
        root.set_margin_end(18);

        let title = gtk4::Label::new(Some(&format!(
            "{} (v{})",
            self.translate("update_available"),
            eval.latest_version
        )));
        title.add_css_class("cp-row-title");
        title.set_xalign(0.0);
        root.append(&title);

        let desc = gtk4::Label::new(Some(&self.translate("update_available_dialog_desc")));
        desc.add_css_class("cp-row-subtitle");
        desc.set_xalign(0.0);
        desc.set_wrap(true);
        root.append(&desc);

        let version_info = gtk4::Label::new(Some(&format!(
            "v{} → v{}",
            eval.current_version, eval.latest_version
        )));
        version_info.add_css_class("cp-muted");
        version_info.set_xalign(0.0);
        root.append(&version_info);

        let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        actions.set_halign(gtk4::Align::End);
        actions.set_margin_top(6);

        let later_btn = gtk4::Button::with_label(&self.translate("later"));
        later_btn.add_css_class("cp-tonal-btn");
        let dlg_later = dialog.clone();
        later_btn.connect_clicked(move |_| dlg_later.close());

        let dl_btn = gtk4::Button::with_label(&self.translate("update_download"));
        dl_btn.add_css_class("cp-primary-btn");
        let dlg_dl = dialog.clone();
        let open_ext = self.callbacks.on_open_external.clone();
        let url = eval.release_url;
        dl_btn.connect_clicked(move |_| {
            dlg_dl.close();
            open_ext(&url);
        });

        actions.append(&later_btn);
        actions.append(&dl_btn);
        root.append(&actions);

        dialog.set_child(Some(&root));
        dialog.present();
    }

    // ========================================================================
    // Search Window Live Height Preview (Appearance Settings)
    // ========================================================================

    pub fn preview_search_height(self: &Rc<Self>, height: u32) {
        self.previewing_search_height.set(true);
        self.pending_search_height.set(Some(height));
        (self.callbacks.on_preview_search_height)(height);

        if let Some(src) = self.height_preview_hide_source.borrow_mut().take() {
            src.remove();
        }
        let ctrl_weak = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(Duration::from_secs(3), move || {
            if let Some(ctrl) = ctrl_weak.upgrade() {
                ctrl.height_preview_hide_source.borrow_mut().take();
                ctrl.end_search_height_preview();
            }
        });
        *self.height_preview_hide_source.borrow_mut() = Some(id);

        // Schedule a debounced persist so keyboard adjustments or drags without a matching
        // release event still persist reliably.
        if let Some(src) = self.height_commit_debounce.borrow_mut().take() {
            src.remove();
        }
        let ctrl_save = Rc::downgrade(self);
        let save_id = glib::timeout_add_local_once(Duration::from_millis(350), move || {
            if let Some(ctrl) = ctrl_save.upgrade() {
                ctrl.height_commit_debounce.borrow_mut().take();
                if let Some(pending) = ctrl.pending_search_height.get() {
                    ctrl.commit_search_height(pending);
                }
            }
        });
        *self.height_commit_debounce.borrow_mut() = Some(save_id);
    }

    pub fn commit_search_height(&self, height: u32) {
        self.pending_search_height.set(None);
        if let Some(src) = self.height_commit_debounce.borrow_mut().take() {
            src.remove();
        }
        if self
            .stores
            .settings
            .borrow()
            .snapshot()
            .is_some_and(|s| s.search_window_height == height)
        {
            return;
        }
        self.update_settings_patch(SettingsPatch {
            search_window_height: Some(height),
            ..Default::default()
        });
    }

    fn end_search_height_preview(&self) {
        if let Some(pending) = self.pending_search_height.take() {
            self.commit_search_height(pending);
        }
        if let Some(src) = self.height_preview_hide_source.borrow_mut().take() {
            src.remove();
        }
        if self.previewing_search_height.replace(false) {
            (self.callbacks.on_end_preview_search_height)();
        }
    }

    // ========================================================================
    // Pairing Code Session & Countdown Timer
    // ========================================================================

    fn start_pairing_code_session(self: &Rc<Self>, trigger: MainWindowTrigger) {
        let Some(host) = self.lifecycle.active_host() else {
            return;
        };
        self.pairing_code_active.set(true);
        let _ = host.pairing_qr_start();
        if trigger == MainWindowTrigger::User {
            let _ = host.pairing_v3_open_acceptance_window();
            self.start_acceptance_renew_timer();
        }
        self.ensure_pairing_countdown_timer();
    }

    fn start_acceptance_renew_timer(self: &Rc<Self>) {
        if let Some(src) = self.acceptance_renew_source.borrow_mut().take() {
            src.remove();
        }
        let ctrl_weak = Rc::downgrade(self);
        let src = glib::timeout_add_local(
            Duration::from_secs(PairingTokenCardLogic::ACCEPTANCE_WINDOW_RENEW_INTERVAL_SECS),
            move || {
                let Some(ctrl) = ctrl_weak.upgrade() else {
                    return glib::ControlFlow::Break;
                };
                if !ctrl.pairing_code_active.get()
                    || !ctrl.window.is_visible()
                    || ctrl.router.borrow().current_route() != MainWindowRoute::PairingCode
                {
                    ctrl.acceptance_renew_source.borrow_mut().take();
                    return glib::ControlFlow::Break;
                }
                if let Some(h) = ctrl.lifecycle.active_host() {
                    std::thread::spawn(move || {
                        let _ = h.pairing_v3_renew_acceptance_window();
                    });
                }
                glib::ControlFlow::Continue
            },
        );
        *self.acceptance_renew_source.borrow_mut() = Some(src);
    }

    fn stop_pairing_code_session(&self) {
        if let Some(src) = self.acceptance_renew_source.borrow_mut().take() {
            src.remove();
        }
        if !self.pairing_code_active.replace(false) {
            return;
        }
        if let Some(host) = self.lifecycle.active_host() {
            let _ = host.pairing_qr_stop();
            let _ = host.pairing_v3_close_acceptance_window();
        }
    }

    fn ensure_pairing_countdown_timer(self: &Rc<Self>) {
        if self.pairing_countdown_source.borrow().is_some() {
            return;
        }
        let ctrl_weak = Rc::downgrade(self);
        let src = glib::timeout_add_local(Duration::from_millis(250), move || {
            let Some(ctrl) = ctrl_weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let on_pairing = ctrl.router.borrow().current_route() == MainWindowRoute::PairingCode;
            let has_token_pin = ctrl
                .active_token_popup
                .borrow()
                .as_ref()
                .is_some_and(devices_pages::ActiveTokenPopupStack::has_any_active_pin);
            if !on_pairing && !has_token_pin {
                ctrl.pairing_countdown_source.borrow_mut().take();
                return glib::ControlFlow::Break;
            }
            if on_pairing {
                devices_pages::refresh_pairing_code_countdown(&ctrl);
            }
            if has_token_pin {
                ctrl.refresh_token_overlay_countdown();
            }
            glib::ControlFlow::Continue
        });
        *self.pairing_countdown_source.borrow_mut() = Some(src);
    }

    // ========================================================================
    // Event Drain
    // ========================================================================

    fn drain_events(self: &Rc<Self>) {
        for event in self.events.drain() {
            match event {
                MainEvent::SavedNotificationsLoadResult(res) => {
                    let outcome = self
                        .stores
                        .notifications
                        .borrow_mut()
                        .apply_load_result(res);
                    if outcome.succeeded {
                        if outcome.applied {
                            self.render_decoration_bar();
                        }
                        if self.router.borrow().current_route()
                            == MainWindowRoute::NotificationCenter
                        {
                            let needs_render = !outcome.was_loaded
                                || outcome.had_load_failed
                                || (outcome.applied
                                    && !self.sync_notification_relative_times_in_place());
                            if needs_render {
                                self.render_content();
                            }
                            self.reschedule_notification_time_refresh();
                        }
                    } else if self.router.borrow().current_route()
                        == MainWindowRoute::NotificationCenter
                    {
                        self.render_content();
                    }
                }
                MainEvent::SavedNotificationsClearResult(res) => {
                    let outcome = self
                        .stores
                        .notifications
                        .borrow_mut()
                        .apply_clear_result(res);
                    if outcome.succeeded && outcome.applied {
                        self.render_decoration_bar();
                    }
                    if self.router.borrow().current_route() == MainWindowRoute::NotificationCenter {
                        self.render_content();
                        self.reschedule_notification_time_refresh();
                    }
                }
                MainEvent::PluginsReloadFinished(res) => {
                    self.stores.plugins.borrow_mut().set_reloading(false);
                    if let Err(err) = res {
                        self.show_toast(
                            &err.to_string(),
                            None,
                            NotificationMessageType::Error,
                            4_000,
                        );
                    }
                    if self.router.borrow().current_route() == MainWindowRoute::Plugins {
                        self.render_content();
                    }
                }
                MainEvent::McpSettingsUpdateFinished(res) => {
                    {
                        let mut store = self.stores.settings.borrow_mut();
                        store.set_mcp_updating(false);
                        store.set_in_flight_mcp_toggle(None);
                    }
                    let failed = res.is_err();
                    match res {
                        Err(err_msg) => {
                            self.stores
                                .settings
                                .borrow_mut()
                                .set_pending_mcp_copy(false);
                            self.show_toast(
                                &self.translate("mcp_server_update_failed"),
                                Some(&err_msg),
                                NotificationMessageType::Error,
                                3_500,
                            );
                        }
                        Ok(updated_snapshot) => {
                            let _ = self.apply_settings_snapshot(*updated_snapshot);
                            let should_copy = self
                                .stores
                                .settings
                                .borrow_mut()
                                .replace_pending_mcp_copy(false);
                            if should_copy
                                && self.window.is_visible()
                                && self.router.borrow().current_route()
                                    == MainWindowRoute::McpSettings
                            {
                                let port = self
                                    .stores
                                    .settings
                                    .borrow()
                                    .snapshot()
                                    .map(|s| McpExtensionConfig::resolve_port(s.mcp_server_port))
                                    .unwrap_or(McpExtensionConfig::DEFAULT_PORT);
                                let cmd = McpExtensionConfig::claude_command(port);
                                let copied_title = self.translate("mcp_config_copied");
                                self.copy_text_to_clipboard_with_toast(&cmd, &copied_title);
                            }
                        }
                    }
                    let next_toggle = {
                        let mut store = self.stores.settings.borrow_mut();
                        let current_enabled = store.snapshot().map(|s| s.enable_mcp_server);
                        store
                            .take_pending_mcp_toggle()
                            .filter(|&desired| current_enabled != Some(desired))
                    };
                    if let Some(next_enabled) = next_toggle {
                        self.spawn_update_mcp_settings(SettingsPatch {
                            enable_mcp_server: Some(next_enabled),
                            ..Default::default()
                        });
                    } else if self.router.borrow().current_route() == MainWindowRoute::McpSettings {
                        let synced = self
                            .stores
                            .settings
                            .borrow()
                            .snapshot()
                            .cloned()
                            .is_some_and(|s| self.sync_mcp_page_in_place(&s, failed));
                        if !synced {
                            self.render_content();
                        }
                    }
                }
                MainEvent::OcrLanguageSaveFinished(res) => {
                    let succeeded = match res {
                        Ok(updated_snapshot) => {
                            let _ = self.apply_settings_snapshot(*updated_snapshot);
                            true
                        }
                        Err(err_msg) => {
                            self.show_toast(
                                &self.translate("failed_to_save_config"),
                                Some(&err_msg),
                                NotificationMessageType::Error,
                                4_000,
                            );
                            false
                        }
                    };
                    let next_to_save = self
                        .stores
                        .settings
                        .borrow_mut()
                        .ocr_save_queue_mut()
                        .finish(succeeded);
                    if let Some(next_lang) = next_to_save {
                        self.dispatch_ocr_language_save(next_lang);
                    } else if self.router.borrow().current_route() == MainWindowRoute::OcrSettings {
                        self.render_content();
                    }
                }
                MainEvent::StorageStats { token, result } => {
                    if self
                        .stores
                        .storage
                        .borrow_mut()
                        .complete_stats_request(token, *result)
                        && self.router.borrow().current_route() == MainWindowRoute::StorageSettings
                    {
                        self.refresh_storage_stats_table();
                    }
                }
                MainEvent::ClearUntaggedFinished(res) => match res {
                    Ok(_) => {
                        self.show_toast(
                            &self.translate("save_successful"),
                            None,
                            NotificationMessageType::Success,
                            3_000,
                        );
                        self.spawn_load_storage_stats();
                    }
                    Err(err) => {
                        self.show_toast(
                            &self.translate("save_failed"),
                            Some(&err.to_string()),
                            NotificationMessageType::Error,
                            4_000,
                        );
                    }
                },
                MainEvent::ExportFinished(res) => {
                    self.stores.storage.borrow_mut().finish_export();
                    // `StorageTransferCoordinator::run_export` already posts localized
                    // success/partial/empty/failed notifications for `Ok(...)`; only surface
                    // host-level transport/concurrency errors locally (matching macOS/Windows).
                    if let Err(err) = res {
                        self.show_toast(
                            &err.to_string(),
                            None,
                            NotificationMessageType::Error,
                            4_500,
                        );
                    }
                    if self.router.borrow().current_route() == MainWindowRoute::ExportData
                        && !self.should_skip_background_render()
                    {
                        self.render_content();
                    }
                }
                MainEvent::ImportFinished { file_name, result } => {
                    match result {
                        Ok(outcome) => {
                            self.stores
                                .storage
                                .borrow_mut()
                                .finish_import(file_name, outcome);
                            self.spawn_load_storage_stats();
                        }
                        Err(err) => {
                            let message = err.to_string();
                            self.stores.storage.borrow_mut().finish_import(
                                file_name,
                                ImportResult::Failed {
                                    message: message.clone(),
                                },
                            );
                            self.show_toast(&message, None, NotificationMessageType::Error, 4_500);
                        }
                    }
                    if self.router.borrow().current_route() == MainWindowRoute::ImportData
                        && !self.should_skip_background_render()
                    {
                        self.render_content();
                    }
                }
                MainEvent::CliStatus(status) => {
                    *self.cli_status.borrow_mut() = Some(status);
                    if self.router.borrow().current_route() == MainWindowRoute::CliTool {
                        self.render_content();
                    }
                }
                MainEvent::OcrEnv(env) => {
                    *self.ocr_env.borrow_mut() = Some(env);
                    if self.router.borrow().current_route() == MainWindowRoute::OcrSettings {
                        self.render_content();
                    }
                }
                MainEvent::CliInstallFinished(res) => {
                    self.cli_installing.set(false);
                    match res {
                        CliInstallResult::Success => {
                            self.show_toast(
                                &self.translate("cli_tool_installed"),
                                None,
                                NotificationMessageType::Success,
                                3_500,
                            );
                        }
                        CliInstallResult::Cancelled => {}
                        CliInstallResult::Failure => {
                            self.show_toast(
                                &self.translate("install_cli_tool_failed"),
                                None,
                                NotificationMessageType::Error,
                                4_000,
                            );
                        }
                    }
                    self.spawn_inspect_cli_tool();
                }
                MainEvent::AddDeviceFinished {
                    dialog_seq,
                    ip,
                    port,
                    result,
                } => {
                    if self.in_flight_add_device_seq.get() == Some(dialog_seq) {
                        self.in_flight_add_device_seq.set(None);
                    }
                    let outcome_opt = result.as_ref().ok().copied();
                    match result {
                        Ok(AddDeviceOutcome::Added) => {
                            self.show_toast(
                                &self.translate("save_successful"),
                                Some(&format!("{ip}:{port}")),
                                NotificationMessageType::Success,
                                3_000,
                            );
                        }
                        Ok(AddDeviceOutcome::NotDiscoverable) => {
                            self.show_toast(
                                &self.translate("add_device_failed"),
                                Some(&self.translate("add_device_check_discoverable")),
                                NotificationMessageType::Warning,
                                4_500,
                            );
                        }
                        Ok(AddDeviceOutcome::Unreachable) => {
                            self.show_toast(
                                &self.translate("add_device_failed"),
                                Some(&self.translate("add_device_check_address")),
                                NotificationMessageType::Error,
                                4_500,
                            );
                        }
                        Err(err) => {
                            self.show_toast(
                                &self.translate("add_device_failed"),
                                Some(&err.to_string()),
                                NotificationMessageType::Error,
                                4_500,
                            );
                        }
                    }
                    let is_matching_add_dialog = self.add_device_dialog_seq.get() == dialog_seq
                        && self.active_devices_dialog.borrow().as_ref()
                            == Some(&ActiveDevicesDialog::AddDevice);
                    if is_matching_add_dialog {
                        if outcome_opt == Some(AddDeviceOutcome::Added) {
                            self.close_devices_dialog();
                        } else {
                            let modal = self.active_add_device_modal.borrow().clone();
                            if let Some(m) = modal {
                                m.set_loading(false);
                            }
                        }
                    }
                }
                MainEvent::DeviceRefreshFinished {
                    app_instance_id,
                    started_at_ms,
                } => {
                    let elapsed = now_epoch_ms().saturating_sub(started_at_ms);
                    let remaining = (1_000 - elapsed).max(0) as u64;
                    if remaining == 0 {
                        self.finish_device_manual_refresh(&app_instance_id);
                    } else {
                        let ctrl_weak = Rc::downgrade(self);
                        glib::timeout_add_local_once(Duration::from_millis(remaining), move || {
                            if let Some(ctrl) = ctrl_weak.upgrade() {
                                ctrl.finish_device_manual_refresh(&app_instance_id);
                            }
                        });
                    }
                }
                MainEvent::PairingStartFinished {
                    peer_app_instance_id,
                    result,
                } => {
                    let modal = self.active_pairing_modal.borrow().clone();
                    if let Some(m) = modal
                        && m.peer_app_instance_id == peer_app_instance_id
                    {
                        m.handle_start_result(self, result);
                    }
                }
                MainEvent::PairingStepFinished {
                    peer_app_instance_id,
                    session_id,
                    from_submit_pin,
                    result,
                } => {
                    let modal = self.active_pairing_modal.borrow().clone();
                    if let Some(m) = modal
                        && m.peer_app_instance_id == peer_app_instance_id
                    {
                        m.handle_step_result(self, &session_id, result, from_submit_pin);
                    }
                }
                MainEvent::SourcesLoaded(sources) => {
                    self.stores
                        .settings
                        .borrow_mut()
                        .set_distinct_sources(sources);
                    if self.router.borrow().current_route() == MainWindowRoute::SourceControl {
                        self.render_content();
                    }
                }
                MainEvent::MigrateFinished(res) => {
                    self.stores.storage.borrow_mut().set_migrating(false);
                    match res {
                        Ok(()) => {
                            if let Err(err) =
                                crate::controllers::launch::relaunch_current_executable_after_exit()
                            {
                                tracing::warn!(
                                    "Storage migration succeeded but auto-relaunch failed: {err}"
                                );
                            }
                            (self.callbacks.on_quit)();
                        }
                        Err(err) => {
                            if !self.should_skip_background_render() {
                                self.render_sidebar();
                                self.render_content();
                            }
                            self.show_toast(
                                &self.translate("save_failed"),
                                Some(&err.to_string()),
                                NotificationMessageType::Error,
                                4_500,
                            );
                        }
                    }
                }
                MainEvent::ShortcutUpdated {
                    modal_seq, result, ..
                } => {
                    let matches_current_modal = self.app_modal_seq.get() == modal_seq
                        && self
                            .active_set_shortcut_modal
                            .borrow()
                            .as_ref()
                            .is_some_and(|m| m.modal_seq == modal_seq);
                    match result {
                        Ok(ShortcutUpdateResult::Updated { snapshot }) => {
                            self.stores.shortcuts.borrow_mut().apply_snapshot(snapshot);
                            if matches_current_modal {
                                self.close_app_modal();
                            }
                            if self.router.borrow().current_route() == MainWindowRoute::ShortcutKeys
                            {
                                self.render_content();
                            }
                        }
                        Ok(ShortcutUpdateResult::ReservedForPaste) => {
                            if matches_current_modal
                                && let Some(m) = self.active_set_shortcut_modal.borrow().as_ref()
                            {
                                m.set_submitting(false);
                            }
                            self.show_toast(
                                &self.translate("shortcut_reserved_for_paste"),
                                None,
                                NotificationMessageType::Error,
                                3_500,
                            );
                        }
                        Ok(ShortcutUpdateResult::AlreadyAssigned { conflicting_action }) => {
                            if matches_current_modal
                                && let Some(m) = self.active_set_shortcut_modal.borrow().as_ref()
                            {
                                m.set_submitting(false);
                            }
                            let action_name = self.translate(conflicting_action.as_key());
                            let msg = self.translate_arg(
                                "shortcut_already_assigned",
                                "action",
                                &action_name,
                            );
                            self.show_toast(&msg, None, NotificationMessageType::Warning, 3_500);
                        }
                        Err(err) => {
                            if matches_current_modal
                                && let Some(m) = self.active_set_shortcut_modal.borrow().as_ref()
                            {
                                m.set_submitting(false);
                            }
                            self.show_toast(
                                &self.translate("save_failed"),
                                Some(&err.to_string()),
                                NotificationMessageType::Error,
                                4_000,
                            );
                        }
                    }
                }
                MainEvent::ActionError(msg) => {
                    self.show_toast(&msg, None, NotificationMessageType::Error, 4_000);
                }
                MainEvent::ShareOpenFailed {
                    platform,
                    target_url,
                } => {
                    let (title_key, message) = platform.open_failure_notification(&target_url);
                    self.show_toast(
                        &self.translate(title_key),
                        message.as_deref(),
                        NotificationMessageType::Error,
                        4_000,
                    );
                }
                MainEvent::Toast {
                    title,
                    message,
                    kind,
                    duration_ms,
                } => {
                    self.show_toast(&title, message.as_deref(), kind, duration_ms);
                }
            }
        }
    }

    // ========================================================================
    // Rendering: Sidebar, Decoration Bar, Content, Devices Modal, Token Overlay
    // ========================================================================

    pub fn render_all(self: &Rc<Self>) {
        self.has_rendered_ui.set(true);
        let active_sidebar_btn = self.render_sidebar();
        self.render_decoration_bar();
        self.render_content();
        self.rebuild_devices_modal_for_appearance();
        self.render_token_overlay();
        if self
            .active_token_popup
            .borrow()
            .as_ref()
            .is_some_and(devices_pages::ActiveTokenPopupStack::has_any_active_pin)
        {
            self.ensure_pairing_countdown_timer();
        }
        // When entering/rendering Share without an open modal, keep initial window focus on the
        // active sidebar navigation button so GTK4 never auto-focuses and highlights the entire
        // selectable preview label on open, while keeping the label focusable for mouse drag + Ctrl+C.
        if self.router.borrow().current_route() == MainWindowRoute::Share
            && !self.devices_modal_open.get()
            && let Some(btn) = active_sidebar_btn
        {
            let current_focus = gtk4::prelude::GtkWindowExt::focus(&self.window);
            let focus_is_preview = current_focus
                .as_ref()
                .is_some_and(|w| w.has_css_class("cp-share-preview-text"));
            if current_focus.is_none() || focus_is_preview {
                gtk4::prelude::GtkWindowExt::set_focus(&self.window, Some(&btn));
            }
        }
    }

    fn render_sidebar(self: &Rc<Self>) -> Option<gtk4::Button> {
        if self.should_skip_background_render() {
            return None;
        }
        clear_box(&self.sidebar_box);
        let mut active_sidebar_btn: Option<gtk4::Button> = None;

        let active_root = self.router.borrow().highlighted_sidebar_root();
        let (show_changelog_badge, show_tutorial) = {
            let store = self.stores.settings.borrow();
            let settings = store.snapshot();
            (
                settings.is_some_and(|s| s.show_changelog_badge),
                self.first_launch_completed.get() && settings.is_some_and(|s| s.show_tutorial),
            )
        };

        // Top primary group (Devices, PairingCode, Settings, Extension)
        let top_group = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        top_group.set_margin_start(8);
        top_group.set_margin_end(8);

        let primary_items = [
            ("devices", MainWindowRoute::Devices, CrossPasteIcon::Devices),
            (
                "pairing_code",
                MainWindowRoute::PairingCode,
                CrossPasteIcon::VpnKey,
            ),
            (
                "settings",
                MainWindowRoute::Settings,
                CrossPasteIcon::Settings,
            ),
            (
                "extension",
                MainWindowRoute::Extension,
                CrossPasteIcon::Extension,
            ),
        ];

        for (key, route, icon) in primary_items {
            let ctrl = self.clone();
            let btn = build_sidebar_button(
                &self.translate(key),
                icon,
                active_root == route,
                false,
                false,
                false,
                Box::new(move || ctrl.navigate_and_clear_stack(route, None)),
            );
            top_group.append(&btn);
        }

        // Expanding middle spacer (SpaceBetween parity)
        let spacer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        spacer.set_vexpand(true);

        // Bottom secondary group
        let bottom_group = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        bottom_group.set_margin_start(8);
        bottom_group.set_margin_end(8);
        bottom_group.set_margin_bottom(16);

        let sep = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        sep.add_css_class("cp-sidebar-divider");
        bottom_group.append(&sep);

        if show_tutorial {
            let tut_btn = gtk4::Button::new();
            tut_btn.add_css_class("cp-tutorial-btn");
            tut_btn.set_margin_top(4);
            tut_btn.set_margin_bottom(4);
            let inner = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            inner.set_halign(gtk4::Align::Center);
            inner.append(&icon_image(CrossPasteIcon::School, 14));
            let lbl = gtk4::Label::new(Some(&self.translate("getting_started")));
            lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            inner.append(&lbl);
            tut_btn.set_child(Some(&inner));
            let ctrl = self.clone();
            tut_btn.connect_clicked(move |_| {
                let url = CrossPasteWebUrl::tutorial_url(ctrl.stores.locale.borrow().locale_code());
                (ctrl.callbacks.on_open_external)(&url);
                ctrl.update_settings_patch(SettingsPatch {
                    show_tutorial: Some(false),
                    ..Default::default()
                });
            });
            bottom_group.append(&tut_btn);
        }

        let secondary_items = [
            (
                "import",
                MainWindowRoute::ImportData,
                CrossPasteIcon::Download,
            ),
            (
                "export",
                MainWindowRoute::ExportData,
                CrossPasteIcon::Upload,
            ),
            (
                "shortcut_keys",
                MainWindowRoute::ShortcutKeys,
                CrossPasteIcon::Keyboard,
            ),
            ("share", MainWindowRoute::Share, CrossPasteIcon::Share),
            ("about", MainWindowRoute::About, CrossPasteIcon::Info),
        ];

        for (key, route, icon) in secondary_items {
            let ctrl = self.clone();
            let is_active = active_root == route;
            let btn = build_sidebar_button(
                &self.translate(key),
                icon,
                is_active,
                true,
                false,
                false,
                Box::new(move || ctrl.navigate_and_clear_stack(route, None)),
            );
            if is_active {
                active_sidebar_btn = Some(btn.clone());
            }
            bottom_group.append(&btn);
        }

        // Change log with unread badge dot
        {
            let ctrl = self.clone();
            let btn = build_sidebar_button(
                &self.translate("change_log"),
                CrossPasteIcon::AutoAwesome,
                active_root == MainWindowRoute::ChangeLog,
                true,
                show_changelog_badge,
                false,
                Box::new(move || ctrl.navigate_and_clear_stack(MainWindowRoute::ChangeLog, None)),
            );
            bottom_group.append(&btn);
        }

        // Check for updates (red badge dot when a newer release is known)
        {
            let show_update_badge = self
                .stores
                .update_check
                .borrow()
                .latest_update()
                .is_some_and(|e| e.has_update);
            let cb = self.callbacks.on_check_for_updates.clone();
            let btn = build_sidebar_button(
                &self.translate("check_for_updates"),
                CrossPasteIcon::Refresh,
                false,
                true,
                show_update_badge,
                false,
                Box::new(move || cb()),
            );
            bottom_group.append(&btn);
        }

        // Quit (error tint; disabled while storage migration is in progress)
        {
            let cb = self.callbacks.on_quit.clone();
            let btn = build_sidebar_button(
                &self.translate("quit"),
                CrossPasteIcon::ExitToApp,
                false,
                true,
                false,
                true,
                Box::new(move || cb()),
            );
            btn.set_sensitive(!self.stores.storage.borrow().is_migrating());
            bottom_group.append(&btn);
        }

        self.sidebar_box.append(&top_group);
        self.sidebar_box.append(&spacer);
        self.sidebar_box.append(&bottom_group);
        active_sidebar_btn
    }

    fn render_decoration_bar(self: &Rc<Self>) {
        if self.should_skip_background_render() {
            return;
        }
        clear_box(&self.decoration_bar);

        let route = self.router.borrow().current_route();
        let can_back = self.router.borrow().can_navigate_back();
        let title_text = self.translate(route.title_key());

        if can_back {
            let back_btn = gtk4::Button::new();
            back_btn.add_css_class("cp-main-back-btn");
            back_btn.set_valign(gtk4::Align::Center);
            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
            row.set_valign(gtk4::Align::Center);
            row.append(&icon_image(CrossPasteIcon::ChevronLeft, 22));
            let lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(&title_text)));
            lbl.add_css_class("cp-main-title");
            lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            row.append(&lbl);
            back_btn.set_child(Some(&row));
            let ctrl = self.clone();
            back_btn.connect_clicked(move |_| ctrl.navigate_back());
            self.decoration_bar.append(&back_btn);
        } else {
            let lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(&title_text)));
            lbl.add_css_class("cp-main-title");
            lbl.set_xalign(0.0);
            lbl.set_valign(gtk4::Align::Center);
            lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            self.decoration_bar.append(&lbl);
        }

        let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        spacer.set_hexpand(true);
        self.decoration_bar.append(&spacer);

        // Notification Center bell button (matches Kotlin `MainWindow.kt`: disabled & hides dot
        // while Notification Center is open; primary-colored unread indicator dot).
        let has_saved = self
            .stores
            .notifications
            .borrow()
            .saved_notifications()
            .is_some_and(|s| s.has_saved_notifications);
        let notif_open = route == MainWindowRoute::NotificationCenter;

        let bell_btn = gtk4::Button::new();
        bell_btn.add_css_class("cp-main-icon-btn");
        bell_btn.set_valign(gtk4::Align::Start);
        bell_btn.set_margin_top(16);
        bell_btn.set_margin_end(4);
        bell_btn.set_sensitive(!notif_open);
        bell_btn.set_tooltip_text(Some(&self.translate("notification_center")));

        let bell_overlay = gtk4::Overlay::new();
        let bell_icon = icon_image(CrossPasteIcon::Notifications, 20);
        bell_icon.set_halign(gtk4::Align::Center);
        bell_icon.set_valign(gtk4::Align::Center);
        bell_overlay.set_child(Some(&bell_icon));
        if has_saved && !notif_open {
            let dot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
            dot.add_css_class("cp-notif-badge-dot");
            dot.set_halign(gtk4::Align::End);
            dot.set_valign(gtk4::Align::Start);
            dot.set_margin_top(2);
            dot.set_margin_end(2);
            bell_overlay.add_overlay(&dot);
        }
        bell_btn.set_child(Some(&bell_overlay));
        {
            let ctrl = self.clone();
            bell_btn.connect_clicked(move |_| {
                if ctrl.router.borrow().current_route() != MainWindowRoute::NotificationCenter {
                    ctrl.navigate(MainWindowRoute::NotificationCenter, None);
                }
            });
        }
        self.decoration_bar.append(&bell_btn);

        // Always-on-top pin toggle button (`pinEndPadding = 8`)
        let pinned = self.always_on_top.get();
        let pin_btn = gtk4::Button::new();
        pin_btn.add_css_class("cp-main-icon-btn");
        if pinned {
            pin_btn.add_css_class("cp-pin-active");
        }
        pin_btn.set_valign(gtk4::Align::Start);
        pin_btn.set_margin_top(16);
        pin_btn.set_margin_end(8);
        pin_btn.set_tooltip_text(Some(&self.translate("always_on_top")));
        pin_btn.set_child(Some(&icon_image(
            if pinned {
                CrossPasteIcon::PushPinFilled
            } else {
                CrossPasteIcon::PushPin
            },
            20,
        )));
        {
            let ctrl = self.clone();
            pin_btn.connect_clicked(move |_| {
                let next = !ctrl.always_on_top.get();
                ctrl.always_on_top.set(next);
                ctrl.apply_x11_always_on_top();
                ctrl.render_decoration_bar();
            });
        }
        self.decoration_bar.append(&pin_btn);

        // Undecorated full-height close (hide) button (`48 × 64`, matches Kotlin `TitleBarCloseButton`)
        let close_btn = gtk4::Button::new();
        close_btn.add_css_class("cp-main-close-btn");
        close_btn.set_size_request(48, MainWindowMetrics::WINDOW_DECORATION_HEIGHT);
        close_btn.set_valign(gtk4::Align::Fill);
        close_btn.set_tooltip_text(Some(&self.translate("hide_window")));
        close_btn.set_child(Some(&icon_image(CrossPasteIcon::Close, 20)));
        {
            let ctrl = self.clone();
            close_btn.connect_clicked(move |_| {
                ctrl.hide_window();
            });
        }
        self.decoration_bar.append(&close_btn);
    }

    fn apply_x11_always_on_top(&self) {
        if self.display_server != DisplayServer::X11 {
            return;
        }
        let pid = std::process::id();
        let pinned = self.always_on_top.get();
        glib::idle_add_local_once(move || {
            x11_window::set_x11_always_on_top(MAIN_WINDOW_TITLE, pid, pinned);
        });
    }

    pub fn render_content(self: &Rc<Self>) {
        if self.should_skip_background_render() {
            return;
        }
        self.active_storage_stats_table.borrow_mut().take();
        self.active_storage_counters.borrow_mut().take();
        self.active_network_counters.borrow_mut().take();
        self.active_mcp_page.borrow_mut().take();
        self.active_notification_center.borrow_mut().take();
        self.active_pairing_code_view.borrow_mut().take();
        self.active_transfer_bottom_bar.borrow_mut().take();
        self.active_export_chips.borrow_mut().take();
        clear_box(&self.content_container);
        clear_box(&self.content_bottom_bar_host);
        self.content_bottom_bar_host.set_visible(false);

        let route = self.router.borrow().current_route();
        let param = self
            .router
            .borrow()
            .current_parameter()
            .map(ToOwned::to_owned);

        let page: gtk4::Widget = match route {
            MainWindowRoute::Devices => devices_pages::build_devices_page(self),
            MainWindowRoute::DeviceDetail => {
                devices_pages::build_device_detail_page(self, param.as_deref().unwrap_or(""))
            }
            MainWindowRoute::NearbyDeviceDetail => {
                devices_pages::build_nearby_device_detail_page(self, param.as_deref().unwrap_or(""))
            }
            MainWindowRoute::PairingCode => devices_pages::build_pairing_code_page(self),
            MainWindowRoute::Settings => settings_pages::build_settings_overview_page(self),
            MainWindowRoute::AppearanceSettings => {
                settings_pages::build_appearance_settings_page(self)
            }
            MainWindowRoute::PasteboardSettings => {
                settings_pages::build_pasteboard_settings_page(self)
            }
            MainWindowRoute::SourceControl => settings_pages::build_source_control_page(self),
            MainWindowRoute::NetworkSettings => settings_pages::build_network_settings_page(self),
            MainWindowRoute::StorageSettings => settings_pages::build_storage_settings_page(self),
            MainWindowRoute::ShortcutKeys => secondary_pages::build_shortcuts_page(self),
            MainWindowRoute::Extension => secondary_pages::build_extension_overview_page(self),
            MainWindowRoute::McpSettings => {
                let (widget, handle) = secondary_pages::build_mcp_settings_page(self);
                *self.active_mcp_page.borrow_mut() = handle;
                widget
            }
            MainWindowRoute::OcrSettings => secondary_pages::build_ocr_settings_page(self),
            MainWindowRoute::CliTool => secondary_pages::build_cli_tool_page(self),
            MainWindowRoute::Plugins => secondary_pages::build_plugins_page(self),
            MainWindowRoute::ImportData => {
                let (body, bottom_bar, handle) = transfer_pages::build_import_page(self);
                self.content_bottom_bar_host.append(&bottom_bar);
                self.content_bottom_bar_host.set_visible(true);
                *self.active_transfer_bottom_bar.borrow_mut() = Some(handle);
                body
            }
            MainWindowRoute::ExportData => {
                let (body, bottom_bar, handle, chips_handle) =
                    transfer_pages::build_export_page(self);
                self.content_bottom_bar_host.append(&bottom_bar);
                self.content_bottom_bar_host.set_visible(true);
                *self.active_transfer_bottom_bar.borrow_mut() = Some(handle);
                *self.active_export_chips.borrow_mut() = Some(chips_handle);
                body
            }
            MainWindowRoute::NotificationCenter => {
                let (widget, handle) = secondary_pages::build_notification_center_page(self);
                *self.active_notification_center.borrow_mut() = handle;
                widget
            }
            MainWindowRoute::ChangeLog => secondary_pages::build_changelog_page(self),
            MainWindowRoute::About => secondary_pages::build_about_page(self),
            MainWindowRoute::Share => secondary_pages::build_share_page(self),
        };

        self.content_container.append(&page);

        // Floating `+ Add Device Manually` button is pinned bottom-right only on Devices root page.
        clear_box(&self.content_fab_host);
        if route == MainWindowRoute::Devices && self.stores.devices.borrow().snapshot().is_some() {
            self.content_fab_host
                .append(&devices_pages::build_add_device_fab(self));
            self.content_fab_host.set_visible(true);
        } else {
            self.content_fab_host.set_visible(false);
        }
    }

    pub fn paired_device(&self, app_instance_id: &str) -> Option<PairedDeviceViewModel> {
        self.stores.devices.borrow().paired_device(app_instance_id)
    }

    pub fn nearby_device(&self, app_instance_id: &str) -> Option<NearbyDeviceViewModel> {
        self.stores.devices.borrow().nearby_device(app_instance_id)
    }

    pub fn is_device_connecting_visual(&self, dev: &PairedDeviceViewModel) -> bool {
        dev.connect_state == DeviceConnectState::Connecting
            || self
                .stores
                .devices
                .borrow()
                .is_manual_refreshing(&dev.app_instance_id)
    }

    pub fn is_add_device_busy(&self) -> bool {
        self.in_flight_add_device_seq.get() == Some(self.add_device_dialog_seq.get())
            && self.active_devices_dialog.borrow().as_ref() == Some(&ActiveDevicesDialog::AddDevice)
    }

    pub fn open_devices_dialog(self: &Rc<Self>, dialog: ActiveDevicesDialog) {
        if matches!(dialog, ActiveDevicesDialog::AddDevice) {
            self.add_device_dialog_seq
                .set(self.add_device_dialog_seq.get().wrapping_add(1));
            self.in_flight_add_device_seq.set(None);
        }
        *self.active_devices_dialog.borrow_mut() = Some(dialog);
        self.render_devices_modal();
    }

    pub fn close_devices_dialog(self: &Rc<Self>) {
        *self.active_devices_dialog.borrow_mut() = None;
        self.render_devices_modal();
    }

    fn set_devices_modal_visible(self: &Rc<Self>, is_open: bool) {
        let was_open = self.devices_modal_open.replace(is_open);
        if is_open && !was_open {
            if let Some(focused) = gtk4::prelude::RootExt::focus(&self.window)
                && !focused.is_ancestor(&self.devices_modal_host)
            {
                *self.previously_focused_widget.borrow_mut() = Some(focused.downgrade());
            } else {
                *self.previously_focused_widget.borrow_mut() = None;
            }
            self.main_row.set_can_focus(false);
            self.main_row.set_can_target(false);
            self.devices_modal_host.set_visible(true);
        } else if !is_open && was_open {
            self.devices_modal_host.set_visible(false);
            self.main_row.set_can_focus(true);
            self.main_row.set_can_target(true);
            if let Some(prev_weak) = self.previously_focused_widget.borrow_mut().take() {
                let ctrl_weak = Rc::downgrade(self);
                glib::idle_add_local_once(move || {
                    if let Some(ctrl) = ctrl_weak.upgrade()
                        && !ctrl.devices_modal_open.get()
                        && let Some(prev) = prev_weak.upgrade()
                        && prev.is_visible()
                        && prev.is_sensitive()
                        && prev.is_focusable()
                    {
                        prev.grab_focus();
                    }
                });
            }
        } else {
            self.devices_modal_host.set_visible(is_open);
        }
    }

    pub fn open_app_modal(self: &Rc<Self>, modal: ActiveAppModal) {
        self.run_app_modal_cleanup();
        self.app_modal_seq
            .set(self.app_modal_seq.get().wrapping_add(1));
        *self.active_app_modal.borrow_mut() = Some(modal);
        self.render_devices_modal();
    }

    pub fn close_app_modal(self: &Rc<Self>) {
        self.run_app_modal_cleanup();
        self.active_set_shortcut_modal.borrow_mut().take();
        *self.active_app_modal.borrow_mut() = None;
        self.rendered_app_modal_seq.set(None);
        self.render_devices_modal();
    }

    pub fn open_confirm_modal(
        self: &Rc<Self>,
        title: String,
        body: String,
        cancel_label: String,
        confirm_label: String,
        destructive: bool,
        on_confirm: Rc<dyn Fn()>,
    ) {
        self.open_app_modal(ActiveAppModal::Confirm(PendingConfirmModal {
            title,
            body,
            cancel_label,
            confirm_label,
            destructive,
            on_confirm,
        }));
    }

    fn set_app_modal_cleanup(&self, cleanup: Option<Rc<dyn Fn()>>) {
        *self.app_modal_cleanup.borrow_mut() = cleanup;
    }

    fn run_app_modal_cleanup(&self) {
        if let Some(cb) = self.app_modal_cleanup.borrow_mut().take() {
            cb();
        }
    }

    fn handle_devices_modal_backdrop_click(self: &Rc<Self>) {
        if let Some(modal) = self.active_pairing_modal.borrow().clone() {
            modal.cancel_pairing(self);
            return;
        }
        if !self.is_add_device_busy() && self.active_devices_dialog.borrow().is_some() {
            self.close_devices_dialog();
            return;
        }
        if self.active_app_modal.borrow().is_some() {
            self.close_app_modal();
        }
    }

    fn teardown_pairing_modal(&self, cancel_active: bool) {
        if let Some(modal) = self.active_pairing_modal.borrow_mut().take() {
            modal.dispose(self, cancel_active);
        }
    }

    fn rebuild_devices_modal_for_appearance(self: &Rc<Self>) {
        // Never tear down an open Pairing v3 input, SetShortcut capture modal, or busy AddDevice dialog.
        // Still reconcile an existing pairing modal against the latest snapshot so an obsolete
        // modal whose device is no longer unverified is torn down on reopen.
        if let Some(modal) = self.active_pairing_modal.borrow().clone() {
            let matching_unverified = self
                .stores
                .devices
                .borrow()
                .snapshot()
                .and_then(|s| s.unverified_device.clone())
                .filter(|dev| dev.app_instance_id == modal.peer_app_instance_id);
            if let Some(unverified) = matching_unverified {
                modal.update_from_snapshot(self, unverified);
                return;
            }
        }
        if self.is_add_device_busy() {
            return;
        }
        if matches!(
            self.active_app_modal.borrow().as_ref(),
            Some(ActiveAppModal::SetShortcut { .. })
        ) {
            return;
        }
        *self.rendered_devices_dialog.borrow_mut() = None;
        self.rendered_app_modal_seq.set(None);
        self.render_devices_modal();
    }

    pub fn render_devices_modal(self: &Rc<Self>) {
        let unverified = self
            .stores
            .devices
            .borrow()
            .snapshot()
            .and_then(|s| s.unverified_device.clone());

        if let Some(dev) = unverified {
            // Preserve `active_devices_dialog` behind unverified overlay so an in-flight AddDevice
            // completion can still cleanly dismiss itself.
            *self.rendered_devices_dialog.borrow_mut() = None;
            self.rendered_app_modal_seq.set(None);
            self.run_app_modal_cleanup();
            self.active_set_shortcut_modal.borrow_mut().take();
            *self.active_add_device_modal.borrow_mut() = None;

            let existing = self.active_pairing_modal.borrow().clone();
            if let Some(modal) = existing
                && modal.peer_app_instance_id == dev.app_instance_id
            {
                modal.update_from_snapshot(self, dev);
                self.set_devices_modal_visible(true);
                return;
            }

            self.teardown_pairing_modal(true);
            clear_box(&self.devices_modal_host);
            let (widget, modal) = devices_pages::build_pairing_v3_trust_modal(self, &dev);
            self.devices_modal_host.append(&widget);
            *self.active_pairing_modal.borrow_mut() = Some(modal);
            self.set_devices_modal_visible(true);
            return;
        }

        // Unverified device cleared: tear down pairing modal cleanly.
        self.teardown_pairing_modal(true);

        if let Some(dialog) = self.active_devices_dialog.borrow().clone() {
            self.rendered_app_modal_seq.set(None);
            self.run_app_modal_cleanup();
            self.active_set_shortcut_modal.borrow_mut().take();
            if self.rendered_devices_dialog.borrow().as_ref() == Some(&dialog)
                && self.devices_modal_host.first_child().is_some()
            {
                self.set_devices_modal_visible(true);
                return;
            }

            *self.rendered_devices_dialog.borrow_mut() = Some(dialog.clone());
            *self.active_add_device_modal.borrow_mut() = None;
            clear_box(&self.devices_modal_host);

            let card_widget = match dialog {
                ActiveDevicesDialog::CurrentDevice => {
                    let Some(local) = self
                        .stores
                        .devices
                        .borrow()
                        .snapshot()
                        .map(|s| s.local_device.clone())
                    else {
                        self.set_devices_modal_visible(false);
                        return;
                    };
                    devices_pages::build_current_device_modal(self, &local)
                }
                ActiveDevicesDialog::AddDevice => {
                    let (w, handle) = devices_pages::build_add_device_modal(self);
                    *self.active_add_device_modal.borrow_mut() = Some(handle);
                    w
                }
                ActiveDevicesDialog::EditNote(ref dev) => {
                    devices_pages::build_edit_note_modal(self, dev)
                }
                ActiveDevicesDialog::RemoveDevice(ref dev) => {
                    devices_pages::build_remove_device_modal(self, dev)
                }
            };

            self.devices_modal_host.append(&card_widget);
            self.set_devices_modal_visible(true);
            return;
        }

        *self.rendered_devices_dialog.borrow_mut() = None;
        *self.active_add_device_modal.borrow_mut() = None;

        if let Some(app_modal) = self.active_app_modal.borrow().clone() {
            let seq = self.app_modal_seq.get();
            if self.rendered_app_modal_seq.get() == Some(seq)
                && self.devices_modal_host.first_child().is_some()
            {
                self.set_devices_modal_visible(true);
                return;
            }

            self.run_app_modal_cleanup();
            self.active_set_shortcut_modal.borrow_mut().take();
            self.rendered_app_modal_seq.set(Some(seq));
            clear_box(&self.devices_modal_host);

            let (card_widget, cleanup): (gtk4::Widget, Option<Rc<dyn Fn()>>) = match app_modal {
                ActiveAppModal::EnablePlugin(plugin) => (
                    secondary_pages::build_enable_plugin_consent_modal(self, &plugin),
                    None,
                ),
                ActiveAppModal::ClearSavedNotifications => {
                    (secondary_pages::build_clear_notifications_modal(self), None)
                }
                ActiveAppModal::SetShortcut { action } => {
                    let (widget, cleanup, handle) =
                        secondary_pages::build_set_shortcut_modal(self, action, seq);
                    *self.active_set_shortcut_modal.borrow_mut() = Some(handle);
                    (widget, Some(cleanup))
                }
                ActiveAppModal::WaylandCliShortcut {
                    action,
                    portal_active,
                } => (
                    secondary_pages::build_wayland_cli_shortcut_modal(self, action, portal_active),
                    None,
                ),
                ActiveAppModal::ExcludeAppPicker => {
                    (settings_pages::build_exclude_app_picker_modal(self), None)
                }
                ActiveAppModal::Confirm(pending) => {
                    (widgets::build_in_window_confirm_modal(self, pending), None)
                }
            };
            self.set_app_modal_cleanup(cleanup);
            self.devices_modal_host.append(&card_widget);
            self.set_devices_modal_visible(true);
            return;
        }

        self.run_app_modal_cleanup();
        self.active_set_shortcut_modal.borrow_mut().take();
        self.rendered_app_modal_seq.set(None);
        clear_box(&self.devices_modal_host);
        self.set_devices_modal_visible(false);
    }

    pub fn render_token_overlay(self: &Rc<Self>) {
        let locale = self.stores.locale.borrow().locale_code().to_owned();
        let visible = self
            .stores
            .devices
            .borrow()
            .snapshot()
            .map(|s| {
                crate::main_window_model::PairingTokenCardLogic::visible_token_card_sessions(
                    &s.pairing_sessions,
                )
            })
            .unwrap_or_default();

        if visible.is_empty() {
            clear_box(&self.token_overlay_host);
            *self.active_token_popup.borrow_mut() = None;
            self.token_overlay_host.set_visible(false);
            return;
        }

        let signature = devices_pages::token_popup_signature(&visible, &locale);
        if let Some(active) = self.active_token_popup.borrow().as_ref()
            && active.signature == signature
        {
            active.update_countdowns(self);
            self.token_overlay_host.set_visible(true);
            return;
        }

        clear_box(&self.token_overlay_host);
        let (widget, active) = devices_pages::build_token_popup_stack(self, &visible, signature);
        let has_pin = active.has_any_active_pin();
        self.token_overlay_host.append(&widget);
        *self.active_token_popup.borrow_mut() = Some(active);
        self.token_overlay_host.set_visible(true);
        if has_pin {
            self.ensure_pairing_countdown_timer();
        }
    }

    fn refresh_token_overlay_countdown(&self) {
        if let Some(active) = self.active_token_popup.borrow().as_ref() {
            active.update_countdowns(self);
        }
    }
}

fn build_sidebar_button(
    label: &str,
    icon: CrossPasteIcon,
    selected: bool,
    compact: bool,
    show_badge: bool,
    is_quit: bool,
    on_click: Box<dyn Fn()>,
) -> gtk4::Button {
    let btn = gtk4::Button::new();
    btn.add_css_class("cp-sidebar-item");
    if compact {
        btn.add_css_class("cp-compact");
    }
    if selected {
        btn.add_css_class("cp-active");
    }
    if is_quit {
        btn.add_css_class("cp-quit");
    }

    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    row.set_valign(gtk4::Align::Center);

    let icon_px = if compact { 16 } else { 18 };
    let img = icon_image(icon, icon_px);
    if show_badge {
        let ov = gtk4::Overlay::new();
        ov.set_child(Some(&img));
        let dot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        dot.add_css_class("cp-badge-dot");
        dot.set_halign(gtk4::Align::End);
        dot.set_valign(gtk4::Align::Start);
        ov.add_overlay(&dot);
        row.append(&ov);
    } else {
        row.append(&img);
    }

    let lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(label)));
    lbl.set_xalign(0.0);
    lbl.set_hexpand(true);
    lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    row.append(&lbl);

    btn.set_child(Some(&row));
    btn.connect_clicked(move |_| on_click());
    btn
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
