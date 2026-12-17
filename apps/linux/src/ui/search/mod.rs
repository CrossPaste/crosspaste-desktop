//! Native GTK4 Search Window (`CrossPaste Search`) and 7 Paste Cards for Linux.
//!
//! Reproduces Kotlin Desktop's bottom-docked horizontal Search Window (`DesktopAppSize.kt`,
//! `SideSearchWindowContent.kt`, `SideSearchInputView.kt`, `SidePasteboardContentView.kt`,
//! `SearchWindowKeys.kt`) and all 7 Paste Card types + `LOADING` shimmer/progress state 1:1,
//! while remaining safe across X11, GNOME Wayland, and KDE Plasma Wayland.

mod actions;
pub mod card_strip;
pub mod horizontal_scrollbar;
pub mod paste_card;
pub mod top_bar;

use std::cell::{Cell, RefCell};
use std::collections::{HashSet, VecDeque};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crosspaste_ui_core::{
    AppHost, DEFAULT_HISTORY_LIMIT, DEFAULT_NOTIFICATION_DURATION_MS, LayoutDirection,
    LocaleSnapshot, NotificationMessageType, PasteCardViewModel, PasteEditOutcome, PasteKind,
    PasteTagViewModel, PasteWriteMode, PluginItemViewModel, PluginRunResult, SettingsPatch,
    SettingsSnapshot, ShortcutAction, ShortcutPasteKind, ShortcutsSnapshot, TextArg, ThemeMode,
    ThemePalette, UiError, UiNotification, UpdateCheckEvaluation, load_search_window_startup_prefs,
    resolve_theme_palette, translate_for_locale,
};
use gtk4::gdk;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use tracing::{debug, info, warn};

use crate::controllers::launch::LaunchOptions;
use crate::controllers::lifecycle::{AppLifecycleController, HostLifecycleState};
use crate::controllers::paste_action::{
    PasteActionController, PasteDispatchResult, PasteExecutionPlan, ShortcutPastePlan,
};
use crate::controllers::session::{DesktopEnvironment, DisplayServer, SessionCapabilities};
use crate::layout_metrics::{
    MonitorGeometry, SearchWindowMetrics, WindowBounds, select_active_monitor,
};
use crate::main_window_model::{CrossPasteWebUrl, MainWindowRoute, MainWindowTrigger};
use crate::platform::kde_shortcuts::KdeGlobalShortcutsService;
use crate::platform::network_monitor::LinuxNetworkWakeMonitor;
use crate::platform::ocr::{OcrFailure, extract_text_from_images};
use crate::platform::portal_settings::{self, PortalColorSchemeHandle};
use crate::platform::sound::{SoundEffect, play_sound_if_enabled};
use crate::platform::wayland_layer_shell;
use crate::platform::wayland_portal::{RemoteDesktopPortalKeyboard, RestoreTokenStore};
use crate::platform::wayland_shortcuts::{
    WaylandGlobalShortcutsListener, WaylandShortcutBackend, WaylandShortcutsSnapshot,
};
use crate::platform::x11_hotkeys::{
    GlobalHotkeyTrigger, HotkeySuppression, X11_KEYCODE_CTRL_L, X11HotkeyService,
    ctrl_release_keycodes, extract_paste_shortcut,
};
use crate::platform::x11_window::{self, X11AppWindow};
use crate::search_keys::{
    FocusZone, KeyPhase, LogicalKey, SearchKeyState, SearchKeyStroke, SearchWindowKeyAction,
    resolve_search_window_key,
};
use crate::source_icon_cropper::side_card_request_size;
use crate::stores::AppStores;
use crate::stores::bubble_editor_store::{BubbleEditorStore, BubbleSaveCompletion};
use crate::stores::history_store::{
    HistoryStore, LoadMoreAction, TailFetchRequest, TailFetchResult, execute_tail_fetch,
};
use crate::stores::update_check_store::{
    PERIODIC_UPDATE_CHECK_INTERVAL, STARTUP_UPDATE_CHECK_DELAY, UpdateCheckMode,
    build_manual_proxy_url, check_latest_release,
};
use crate::ui::bubble_editor::{BubbleEditorAnchor, BubbleEditorCallbacks, BubbleEditorWindow};
use crate::ui::color_picker::open_color_picker_dialog;
use crate::ui::detail_dialog::{PasteDetailCallbacks, PasteDetailInput, open_paste_detail_dialog};
use crate::ui::icons;
use crate::ui::main_window::{MainWindowCallbacks, MainWindowController};
use crate::ui::media_cache::{MediaCache, MediaRequest, MediaResult, MediaWorker};
use crate::ui::memory::reclaim_idle_memory;
use crate::ui::paste_panel::{PastePanelCallbacks, PastePanelController};
use crate::ui::search::card_strip::{CardBuilderFn, CardStripCallbacks, HorizontalCardStrip};
use crate::ui::search::paste_card::{
    CardCallbacks, CardRenderContext, build_paste_card, clear_rich_text_doc_cache,
    sanitize_for_gtk_label,
};
use crate::ui::search::top_bar::{SearchTopBar, TopBarCallbacks};
use crate::ui::theme_css::build_search_window_css;
use crate::ui::tray;

struct LifecycleRestoreTokenStore(Arc<AppLifecycleController<AppHost>>);

impl RestoreTokenStore for LifecycleRestoreTokenStore {
    fn load(&self) -> String {
        self.0
            .active_host()
            .and_then(|host| host.current_settings().ok())
            .map(|s| s.linux_remote_desktop_restore_token)
            .unwrap_or_default()
    }

    fn save(&self, token: String) {
        if let Some(host) = self.0.active_host()
            && let Err(err) = host.update_settings(SettingsPatch {
                linux_remote_desktop_restore_token: Some(token),
                ..Default::default()
            })
        {
            warn!("Failed to persist linuxRemoteDesktopRestoreToken: {err}");
        }
    }
}

const APPLICATION_ID: &str = "com.crosspaste.desktop";
const CUT_UNDO_DELAY_MS: i64 = 60_000;
/// Grace period after presenting the Search Window before an unresolved startup focus loss
/// can dismiss it (matches Kotlin `SearchWindow.kt` `1000 ms`, cleared early as soon as the
/// Search Window actually receives focus).
const SEARCH_FOCUS_STARTUP_GRACE_MS: u64 = 1_000;
/// Window after a focus-loss auto-hide during which a tray left-click `ToggleWindow` is treated
/// as completing the dismiss click rather than immediately reopening the Search Window (matches
/// Windows `TrayDeactivateSuppressWindowMs = 350`).
const TRAY_TOGGLE_SUPPRESS_AFTER_BLUR_MS: u64 = 350;

/// Snapshot of Search Window state evaluated when deciding whether focus loss should auto-hide
/// the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SearchFocusLossContext {
    session_matches: bool,
    window_visible: bool,
    window_is_active: bool,
    ignore_focus_loss: bool,
    is_height_preview: bool,
    keep_alive_when_hidden: bool,
    has_detail_dialog: bool,
    has_bubble_editor: bool,
    has_open_popover: bool,
    is_card_drag_active: bool,
    is_tag_drag_active: bool,
}

fn should_dismiss_search_window_on_focus_loss(ctx: SearchFocusLossContext) -> bool {
    ctx.session_matches
        && ctx.window_visible
        && !ctx.window_is_active
        && !ctx.ignore_focus_loss
        && !ctx.is_height_preview
        && ctx.keep_alive_when_hidden
        && !ctx.has_detail_dialog
        && !ctx.has_bubble_editor
        && !ctx.has_open_popover
        && !ctx.is_card_drag_active
        && !ctx.is_tag_drag_active
}

fn action_requires_host_ready(action: ShortcutAction) -> bool {
    matches!(
        action,
        ShortcutAction::ShowPastePanel
            | ShortcutAction::PastePlainText
            | ShortcutAction::PastePrimaryType
            | ShortcutAction::PasteLocalLast
            | ShortcutAction::PasteRemoteLast
            | ShortcutAction::TogglePasteboardMonitoring
            | ShortcutAction::ToggleEncrypt
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ColdStartTriggerPlan {
    start_minimized: bool,
    open_main_window: bool,
    deferred_action: Option<ShortcutAction>,
}

fn plan_cold_start_trigger(
    trigger_action: Option<ShortcutAction>,
    explicit_minimize: bool,
) -> ColdStartTriggerPlan {
    match trigger_action {
        Some(ShortcutAction::ShowMain) => ColdStartTriggerPlan {
            start_minimized: true,
            open_main_window: true,
            deferred_action: None,
        },
        Some(ShortcutAction::HideWindow) => ColdStartTriggerPlan {
            start_minimized: true,
            open_main_window: false,
            deferred_action: None,
        },
        Some(
            action @ (ShortcutAction::ShowPastePanel
            | ShortcutAction::PastePlainText
            | ShortcutAction::PastePrimaryType
            | ShortcutAction::PasteLocalLast
            | ShortcutAction::PasteRemoteLast
            | ShortcutAction::TogglePasteboardMonitoring
            | ShortcutAction::ToggleEncrypt),
        ) => ColdStartTriggerPlan {
            start_minimized: true,
            open_main_window: false,
            deferred_action: Some(action),
        },
        Some(ShortcutAction::ShowSearch | ShortcutAction::Paste) | None => ColdStartTriggerPlan {
            start_minimized: explicit_minimize,
            open_main_window: false,
            deferred_action: None,
        },
    }
}

fn should_suppress_tray_toggle_after_focus_loss(
    last_focus_loss_hide_at: Option<Instant>,
    now: Instant,
) -> bool {
    last_focus_loss_hide_at.is_some_and(|hidden_at| {
        now.saturating_duration_since(hidden_at)
            <= Duration::from_millis(TRAY_TOGGLE_SUPPRESS_AFTER_BLUR_MS)
    })
}

struct OcrOutcome {
    written_to_clipboard: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShortcutSettingToggle {
    PastePanelButton,
    PasteboardMonitoring,
    EncryptSync,
}

enum UiEvent {
    Lifecycle(HostLifecycleState),
    TailFetched {
        request_id: u64,
        generation: u64,
        result: Result<TailFetchResult, UiError>,
    },
    PasteFinished(PasteDispatchResult),
    Media(MediaResult),
    LocalNotification(UiNotification),
    TagsLoaded(Vec<PasteTagViewModel>),
    CutScheduled {
        paste_id: i64,
        result: Result<(), UiError>,
    },
    CutCancelled {
        result: Result<(), UiError>,
    },
    EditSaved {
        dialog_id: u64,
        result: Result<PasteEditOutcome, UiError>,
    },
    SimpleError(String),
    OpenExternal(String),
    Tray(tray::TrayAction),
    UpdateCheckFinished(Result<Option<UpdateCheckEvaluation>, String>),
    GlobalHotkey(GlobalHotkeyTrigger),
    HotkeyConflicts(HashSet<ShortcutAction>),
    KdeShortcutsBackendReady(bool),
    KdeKeymapChanged,
    SettingToggleFinished {
        toggle: ShortcutSettingToggle,
        result: Result<(Box<SettingsSnapshot>, bool), UiError>,
    },
    WaylandShortcutsState(WaylandShortcutsSnapshot),
    HideSearchForAutoPaste,
    OcrFinished(Result<Option<OcrOutcome>, OcrFailure>),
    PluginFinished(Result<PluginRunResult, UiError>),
    SystemDarkChanged(Option<bool>),
}

struct EventBridge {
    queue: Mutex<VecDeque<UiEvent>>,
}

impl EventBridge {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            queue: Mutex::new(VecDeque::new()),
        })
    }

    fn post(&self, event: UiEvent) {
        self.queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push_back(event);
        glib::MainContext::default().invoke(drain_ui_events_on_main_thread);
    }

    fn drain(&self) -> Vec<UiEvent> {
        let mut guard = self
            .queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.drain(..).collect()
    }
}

thread_local! {
    static ACTIVE_SHELL: RefCell<Option<Rc<ShellController>>> = const { RefCell::new(None) };
}

fn drain_ui_events_on_main_thread() {
    ACTIVE_SHELL.with(|slot| {
        if let Some(shell) = slot.borrow().as_ref().cloned() {
            shell.drain_events();
        }
    });
}

fn drain_history_mailbox_on_main_thread() {
    ACTIVE_SHELL.with(|slot| {
        if let Some(shell) = slot.borrow().as_ref().cloned() {
            shell.drain_history_mailbox();
        }
    });
}

fn drain_sync_progress_mailbox_on_main_thread() {
    ACTIVE_SHELL.with(|slot| {
        if let Some(shell) = slot.borrow().as_ref().cloned() {
            shell.drain_sync_progress_mailbox();
        }
    });
}

fn drain_settings_mailbox_on_main_thread() {
    ACTIVE_SHELL.with(|slot| {
        if let Some(shell) = slot.borrow().as_ref().cloned() {
            shell.drain_settings_mailbox();
        }
    });
}

fn drain_network_interfaces_mailbox_on_main_thread() {
    ACTIVE_SHELL.with(|slot| {
        if let Some(shell) = slot.borrow().as_ref().cloned() {
            shell.drain_network_interfaces_mailbox();
        }
    });
}

fn drain_locale_mailbox_on_main_thread() {
    ACTIVE_SHELL.with(|slot| {
        if let Some(shell) = slot.borrow().as_ref().cloned() {
            shell.drain_locale_mailbox();
        }
    });
}

fn drain_shortcuts_mailbox_on_main_thread() {
    ACTIVE_SHELL.with(|slot| {
        if let Some(shell) = slot.borrow().as_ref().cloned() {
            shell.drain_shortcuts_mailbox();
        }
    });
}

fn drain_plugins_mailbox_on_main_thread() {
    ACTIVE_SHELL.with(|slot| {
        if let Some(shell) = slot.borrow().as_ref().cloned() {
            shell.drain_plugins_mailbox();
        }
    });
}

fn drain_live_notifications_on_main_thread() {
    ACTIVE_SHELL.with(|slot| {
        if let Some(shell) = slot.borrow().as_ref().cloned() {
            shell.drain_live_notifications();
        }
    });
}

fn drain_saved_notifications_mailbox_on_main_thread() {
    ACTIVE_SHELL.with(|slot| {
        if let Some(shell) = slot.borrow().as_ref().cloned() {
            shell.drain_saved_notifications_mailbox();
        }
    });
}

fn drain_devices_mailbox_on_main_thread() {
    ACTIVE_SHELL.with(|slot| {
        if let Some(shell) = slot.borrow().as_ref().cloned() {
            shell.drain_devices_mailbox();
        }
    });
}

/// Runs the GTK4 application event loop.
///
/// Uses `HANDLES_COMMAND_LINE` with a unique application ID so launching the desktop entry while
/// an instance is running under `--minimize` reopens the existing window instead of exiting with
/// `AlreadyRunning`, while headless-vs-GUI single-instance contention remains enforced by
/// `crosspaste-app`'s `app.lock`.
pub fn run(raw_args: &[String], capabilities: SessionCapabilities) -> glib::ExitCode {
    // Initialize GTK before constructing `gtk4::Application` so secondary instances open the
    // default `GdkDisplay` prior to remote command-line forwarding; on GTK 4.8 this ensures
    // `gtk_application_add_platform_data` forwards legacy X11 `DESKTOP_STARTUP_ID` (which GDK
    // consumes from the environment during option parsing) to the primary instance.
    let _ = gtk4::init();

    let app = gtk4::Application::builder()
        .application_id(APPLICATION_ID)
        .flags(
            gio::ApplicationFlags::HANDLES_COMMAND_LINE | gio::ApplicationFlags::SEND_ENVIRONMENT,
        )
        .build();

    let capabilities = Rc::new(capabilities);
    let lifecycle = Arc::new(AppLifecycleController::<AppHost>::new());
    let hold_guard: Rc<RefCell<Option<gio::ApplicationHoldGuard>>> = Rc::new(RefCell::new(None));

    let caps_for_cmd = capabilities.clone();
    let lifecycle_for_cmd = lifecycle.clone();
    let hold_for_cmd = hold_guard.clone();
    app.connect_command_line(move |app, cmd_line| {
        let arg_strings: Vec<String> = cmd_line
            .arguments()
            .into_iter()
            .map(|os| os.to_string_lossy().into_owned())
            .collect();
        let options = LaunchOptions::parse(&arg_strings);

        let existing = ACTIVE_SHELL.with(|slot| slot.borrow().clone());
        if let Some(shell) = existing {
            let activation_token = extract_activation_token(cmd_line);
            if let Some(action) = options.trigger_action {
                shell.dispatch_or_queue_cli_trigger(GlobalHotkeyTrigger {
                    action,
                    watched_release_keycodes: Vec::new(),
                    activation_token,
                });
            } else if !options.start_minimized {
                shell.reopen_window_with_token(activation_token);
            } else {
                info!("CrossPaste is already running in the background");
            }
            return glib::ExitCode::SUCCESS.into();
        }

        if let Some(display) = gdk::Display::default() {
            icons::register_bundled_icons(&display);
        }

        let plan = plan_cold_start_trigger(options.trigger_action, options.start_minimized);
        let shell = ShellController::new(
            app,
            (*caps_for_cmd).clone(),
            lifecycle_for_cmd.clone(),
            hold_for_cmd.clone(),
            plan.start_minimized,
        );
        ACTIVE_SHELL.with(|slot| {
            *slot.borrow_mut() = Some(shell.clone());
        });

        let activation_token = extract_activation_token(cmd_line);
        if let Some(action) = plan.deferred_action {
            shell.dispatch_or_queue_cli_trigger(GlobalHotkeyTrigger {
                action,
                watched_release_keycodes: Vec::new(),
                activation_token: activation_token.clone(),
            });
        }

        if plan.start_minimized {
            *hold_for_cmd.borrow_mut() = Some(app.hold());
            info!(
                session = %caps_for_cmd.short_badge(),
                "Started minimized; service host running without an open search window"
            );
            if plan.open_main_window {
                shell.open_main_window(
                    MainWindowRoute::Devices,
                    MainWindowTrigger::User,
                    activation_token,
                );
            }
        } else {
            shell.present();
        }

        shell.start_host();
        glib::ExitCode::SUCCESS.into()
    });

    // Support direct D-Bus `org.freedesktop.Application.Activate` invocations (e.g. `gapplication launch`).
    app.connect_activate(|_| {
        let existing = ACTIVE_SHELL.with(|slot| slot.borrow().clone());
        if let Some(shell) = existing {
            shell.reopen_window_with_token(None);
        }
    });

    // Handle SIGTERM / SIGINT cleanly on the GLib main loop so desktop session logout, systemd,
    // and package verification trigger graceful host shutdown (releasing `app.lock` and removing
    // `crosspaste.pid`) instead of abrupt default signal termination.
    let mut signal_sources: Vec<Rc<RefCell<Option<glib::SourceId>>>> = Vec::new();
    for signum in [libc::SIGTERM, libc::SIGINT] {
        let app_for_sig = app.clone();
        let slot: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
        let slot_for_cb = slot.clone();
        let src = glib::unix_signal_add_local(signum, move || {
            info!(
                signal = signum,
                "Received termination signal; attempting clean CrossPaste shutdown"
            );
            let exited = ACTIVE_SHELL.with(|slot| {
                if let Some(shell) = slot.borrow().as_ref().cloned() {
                    shell.quit_application()
                } else {
                    app_for_sig.quit();
                    true
                }
            });
            if exited {
                slot_for_cb.borrow_mut().take();
                glib::ControlFlow::Break
            } else {
                // Keep the signal handler armed while storage migration is active so repeated
                // SIGTERM/SIGINT signals cannot terminate the process mid-copy.
                glib::ControlFlow::Continue
            }
        });
        *slot.borrow_mut() = Some(src);
        signal_sources.push(slot);
    }

    let lifecycle_for_shutdown = lifecycle.clone();
    let hold_for_shutdown = hold_guard.clone();
    app.connect_shutdown(move |_| {
        for slot in &signal_sources {
            if let Some(src) = slot.borrow_mut().take() {
                src.remove();
            }
        }
        ACTIVE_SHELL.with(|slot| {
            if let Some(shell) = slot.borrow_mut().take() {
                shell.shutdown_system_services();
                shell.shutdown_floating_windows();
                shell.shutdown_tray();
                shell.detach_all_subscriptions();
            }
        });
        hold_for_shutdown.borrow_mut().take();
        lifecycle_for_shutdown.shutdown_synchronously();
    });

    app.run_with_args(raw_args)
}

fn sync_composited_window_class(window: &gtk4::ApplicationWindow) -> bool {
    let display = WidgetExt::display(window);
    let supports_transparent = display.is_composited() && display.is_rgba();
    if supports_transparent {
        window.add_css_class("cp-search-window-composited");
    } else {
        window.remove_css_class("cp-search-window-composited");
    }
    supports_transparent
}

struct ShellController {
    app: gtk4::Application,
    window: gtk4::ApplicationWindow,
    css_provider: gtk4::CssProvider,
    top_bar: Rc<SearchTopBar>,
    card_strip: Rc<HorizontalCardStrip>,
    modal_barrier: gtk4::Box,
    toast_stack: gtk4::Box,
    detail_dialog: RefCell<Option<(u64, gtk4::Window)>>,
    bubble_editor: RefCell<Option<Rc<BubbleEditorWindow>>>,
    capabilities: SessionCapabilities,
    lifecycle: Arc<AppLifecycleController<AppHost>>,
    hold_guard: Rc<RefCell<Option<gio::ApplicationHoldGuard>>>,
    tray_handle: RefCell<Option<tray::TrayHandle>>,
    hotkey_service: RefCell<Option<Arc<X11HotkeyService>>>,
    kde_shortcuts: RefCell<Option<KdeGlobalShortcutsService>>,
    wayland_shortcuts: RefCell<Option<WaylandGlobalShortcutsListener>>,
    wayland_suppression: Option<Arc<HotkeySuppression>>,
    pending_cli_triggers: RefCell<VecDeque<GlobalHotkeyTrigger>>,
    pending_setting_toggles: RefCell<VecDeque<ShortcutSettingToggle>>,
    setting_toggle_in_flight: Cell<bool>,
    network_monitor: RefCell<Option<LinuxNetworkWakeMonitor>>,
    portal_color_scheme: RefCell<Option<PortalColorSchemeHandle>>,
    paste_panel: RefCell<Option<Rc<PastePanelController>>>,
    paste_controller: Arc<PasteActionController>,
    events: Arc<EventBridge>,
    media_worker: MediaWorker,
    media_cache: RefCell<MediaCache>,
    render_epoch: Cell<u64>,
    last_render_epoch: Cell<u64>,
    cached_search_geometry: Cell<Option<(WindowBounds, Option<i32>, i32)>>,

    // L2 GTK-free Domain Stores (app-scoped shared bundle + Search Window stores)
    stores: Rc<AppStores>,
    store: RefCell<HistoryStore>,
    bubble_editor_store: RefCell<BubbleEditorStore>,

    // Search Window view state
    tags: RefCell<Vec<PasteTagViewModel>>,
    prev_target_window: RefCell<Option<X11AppWindow>>,
    font_family: RefCell<String>,
    theme_mode: Cell<ThemeMode>,
    is_system_dark: Cell<bool>,
    portal_dark_override: Cell<Option<bool>>,
    palette: Cell<ThemePalette>,
    metrics: Cell<SearchWindowMetrics>,
    initial_enable_search_window_animation: bool,
    focused_zone: Cell<FocusZone>,
    ctrl_held: Cell<bool>,
    pending_cut_paste_id: Cell<Option<i64>>,
    cut_expire_source: RefCell<Option<glib::SourceId>>,
    window_visible: Rc<Cell<bool>>,
    focus_session_id: Cell<u64>,
    ignore_focus_loss: Cell<bool>,
    gained_focus_in_session: Cell<bool>,
    focus_loss_check_scheduled: Cell<bool>,
    focus_grace_source: RefCell<Option<glib::SourceId>>,
    last_focus_loss_hide_at: Cell<Option<Instant>>,
    shown_limited_capture_toast: Cell<bool>,
    start_minimized: bool,
    main_window: RefCell<Option<Rc<MainWindowController>>>,
    height_preview_override: Cell<Option<u32>>,
    first_launch_completed: Cell<bool>,
    update_startup_source: RefCell<Option<glib::SourceId>>,
    update_periodic_source: RefCell<Option<glib::SourceId>>,
}

impl ShellController {
    fn new(
        app: &gtk4::Application,
        capabilities: SessionCapabilities,
        lifecycle: Arc<AppLifecycleController<AppHost>>,
        hold_guard: Rc<RefCell<Option<gio::ApplicationHoldGuard>>>,
        start_minimized: bool,
    ) -> Rc<Self> {
        let is_system_dark = detect_gtk_dark_preference();
        let theme_mode = ThemeMode::System;
        let palette = resolve_theme_palette(theme_mode, is_system_dark);
        let startup_prefs = load_search_window_startup_prefs();
        let metrics = SearchWindowMetrics::from_height(startup_prefs.search_window_height);

        let css_provider = gtk4::CssProvider::new();
        css_provider.load_from_data(&build_search_window_css(&palette, metrics, ""));
        if let Some(display) = gdk::Display::default() {
            gtk4::style_context_add_provider_for_display(
                &display,
                &css_provider,
                gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }

        let mon = active_monitor_geometry(capabilities.display_server);
        let bounds = metrics.bottom_docked_bounds(mon.x, mon.y, mon.width, mon.height);

        let window = gtk4::ApplicationWindow::builder()
            .application(app)
            .title("CrossPaste Search")
            .icon_name(APPLICATION_ID)
            .default_width(bounds.width)
            .default_height(bounds.height)
            .decorated(false)
            .resizable(false)
            .build();
        window.add_css_class("cp-search-window");
        sync_composited_window_class(&window);
        let layer_shell_active = wayland_layer_shell::configure_bottom_docked_search_window(
            &window,
            capabilities.display_server,
        );
        if capabilities.display_server == DisplayServer::Wayland {
            info!(
                layer_shell_active,
                protocol_version = wayland_layer_shell::protocol_version(),
                "Configured Wayland Search Window surface"
            );
        }

        // Outer Overlay hosts [Column(TopBar, CardStrip)] + NotificationHost toast stack.
        let window_overlay = gtk4::Overlay::new();
        window_overlay.add_css_class("cp-search-root");
        window_overlay.set_hexpand(true);
        window_overlay.set_vexpand(true);

        let content_col = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        content_col.set_hexpand(true);
        content_col.set_vexpand(true);

        let toast_stack = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        toast_stack.set_halign(gtk4::Align::Center);
        toast_stack.set_valign(gtk4::Align::Start);
        toast_stack.set_margin_top(12);
        toast_stack.set_can_target(false);

        let events = EventBridge::new();
        let events_for_media = events.clone();
        let media_worker = MediaWorker::spawn(move |res| {
            events_for_media.post(UiEvent::Media(res));
        });

        let events_for_tray = events.clone();
        let tray_handle = tray::spawn_tray(
            tray::TrayLabels::default(),
            Arc::new(move |action| {
                events_for_tray.post(UiEvent::Tray(action));
            }),
        );
        if tray_handle.is_some() && hold_guard.borrow().is_none() {
            *hold_guard.borrow_mut() = Some(app.hold());
        }

        // Deferred self-reference slot for child widget callbacks.
        let shell_weak: Rc<RefCell<Option<std::rc::Weak<Self>>>> = Rc::new(RefCell::new(None));

        let translate_fn: Rc<dyn Fn(&str) -> String> = {
            let w = shell_weak.clone();
            Rc::new(move |key: &str| {
                if let Some(shell) = w.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                    shell.translate(key)
                } else {
                    translate_for_locale("en", key, &[])
                }
            })
        };

        let top_bar_callbacks = TopBarCallbacks {
            on_quick_paste: {
                let w = shell_weak.clone();
                Rc::new(move || {
                    if let Some(shell) = w.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                        shell.trigger_paste_selected(PasteWriteMode::Default);
                    }
                })
            },
            on_tutorial_click: {
                let w = shell_weak.clone();
                Rc::new(move || {
                    if let Some(shell) = w.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                        let locale = shell.stores.locale.borrow().locale_code().to_owned();
                        shell.open_external_target(&CrossPasteWebUrl::tutorial_url(&locale));
                        shell.top_bar.set_tutorial_visible(false);
                        if let Some(host) = shell.lifecycle.active_host() {
                            let _ = host.update_settings(SettingsPatch {
                                show_tutorial: Some(false),
                                ..Default::default()
                            });
                        }
                    }
                })
            },
            on_search_changed: {
                let w = shell_weak.clone();
                Rc::new(move |text| {
                    if let Some(shell) = w.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                        shell.store.borrow_mut().set_pending_search_text(text);
                    }
                })
            },
            on_search_committed: {
                let w = shell_weak.clone();
                Rc::new(move |text| {
                    if let Some(shell) = w.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                        shell.card_strip.clear_scroll_anchor();
                        shell.store.borrow_mut().set_search_text(text);
                        shell.card_strip.scroll_to_start();
                        shell.refresh_empty_state();
                    }
                })
            },
            on_search_activate: {
                let w = shell_weak.clone();
                Rc::new(move || {
                    if let Some(shell) = w.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                        shell.trigger_paste_selected(PasteWriteMode::Default);
                    }
                })
            },
            on_select_type: {
                let w = shell_weak.clone();
                Rc::new(move |kind| {
                    if let Some(shell) = w.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                        shell.card_strip.clear_scroll_anchor();
                        shell.store.borrow_mut().set_kind_filter(kind);
                        shell.card_strip.scroll_to_start();
                        shell.refresh_empty_state();
                    }
                })
            },
            on_toggle_tag: {
                let w = shell_weak.clone();
                Rc::new(move |tag_id| {
                    if let Some(shell) = w.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                        shell.card_strip.clear_scroll_anchor();
                        shell.store.borrow_mut().toggle_tag_filter(tag_id);
                        let active = shell.store.borrow().tag_filter();
                        let tags = shell.tags.borrow().clone();
                        shell.top_bar.set_tags(tags, active);
                        shell.card_strip.scroll_to_start();
                        shell.refresh_empty_state();
                    }
                })
            },
            on_create_tag: {
                let w = shell_weak.clone();
                Rc::new(move |name, color| {
                    if let Some(shell) = w.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                        shell.spawn_create_tag(name, color);
                    }
                })
            },
            on_rename_tag: {
                let w = shell_weak.clone();
                Rc::new(move |tag_id, name| {
                    if let Some(shell) = w.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                        shell.spawn_rename_tag(tag_id, name);
                    }
                })
            },
            on_update_tag_color: {
                let w = shell_weak.clone();
                Rc::new(move |tag_id, color| {
                    if let Some(shell) = w.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                        shell.spawn_update_tag_color(tag_id, color);
                    }
                })
            },
            on_delete_tag: {
                let w = shell_weak.clone();
                Rc::new(move |tag_id| {
                    if let Some(shell) = w.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                        shell.spawn_delete_tag(tag_id);
                    }
                })
            },
            on_reorder_tags: {
                let w = shell_weak.clone();
                Rc::new(move |ordered_ids| {
                    if let Some(shell) = w.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                        shell.spawn_reorder_tags(ordered_ids);
                    }
                })
            },
            on_cancel_cut: {
                let w = shell_weak.clone();
                Rc::new(move || {
                    if let Some(shell) = w.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                        shell.trigger_cancel_cut();
                    }
                })
            },
            on_open_settings: {
                let w = shell_weak.clone();
                Rc::new(move || {
                    if let Some(shell) = w.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                        shell.open_main_window_from_search(MainWindowRoute::Settings);
                    }
                })
            },
            on_focus_zone_changed: {
                let w = shell_weak.clone();
                Rc::new(move |zone| {
                    if let Some(shell) = w.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                        shell.focused_zone.set(zone);
                    }
                })
            },
            on_popover_closed: {
                let w = shell_weak.clone();
                Rc::new(move || {
                    if let Some(shell) = w.borrow().as_ref().and_then(std::rc::Weak::upgrade)
                        && shell.window_visible.get()
                        && !shell.window.is_active()
                    {
                        shell.on_search_window_focus_lost();
                    }
                })
            },
            translate: translate_fn.clone(),
        };

        let top_bar = SearchTopBar::new(palette, top_bar_callbacks);
        top_bar.set_prev_app_name(None);

        let card_strip_callbacks = CardStripCallbacks {
            on_need_load_more: {
                let w = shell_weak.clone();
                Rc::new(move || {
                    if let Some(shell) = w.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                        shell.trigger_load_more();
                    }
                })
            },
            on_scrolled: {
                let w = shell_weak.clone();
                Rc::new(move || {
                    if let Some(shell) = w.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                        shell.reposition_bubble_editor_cached();
                    }
                })
            },
            on_viewport_range_changed: {
                let w = shell_weak.clone();
                Rc::new(move |start, end| {
                    if let Some(shell) = w.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                        shell.prefetch_media_for_range(start, end);
                    }
                })
            },
            on_clear_filters: {
                let w = shell_weak.clone();
                Rc::new(move || {
                    if let Some(shell) = w.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                        shell.clear_all_search_filters();
                    }
                })
            },
            on_popover_closed: {
                let w = shell_weak.clone();
                Rc::new(move || {
                    if let Some(shell) = w.borrow().as_ref().and_then(std::rc::Weak::upgrade)
                        && shell.window_visible.get()
                        && !shell.window.is_active()
                    {
                        shell.on_search_window_focus_lost();
                    }
                })
            },
            translate: translate_fn,
        };
        let card_strip = HorizontalCardStrip::new(metrics, card_strip_callbacks);

        // Modal click barrier over the Search Window while the Bubble Editor is open:
        // clicking anywhere on the Search Window calls `request_attention()` on the bubble.
        let modal_barrier = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        modal_barrier.add_css_class("cp-modal-barrier");
        modal_barrier.set_hexpand(true);
        modal_barrier.set_vexpand(true);
        modal_barrier.set_visible(false);
        {
            let w = shell_weak.clone();
            let click = gtk4::GestureClick::new();
            click.set_button(0);
            click.connect_pressed(move |gesture, _, _, _| {
                gesture.set_state(gtk4::EventSequenceState::Claimed);
                if let Some(shell) = w.borrow().as_ref().and_then(std::rc::Weak::upgrade) {
                    shell.request_bubble_attention();
                }
            });
            modal_barrier.add_controller(click);
        }

        content_col.append(&top_bar.root);
        content_col.append(&card_strip.root);
        window_overlay.set_child(Some(&content_col));
        window_overlay.add_overlay(&modal_barrier);
        window_overlay.add_overlay(&toast_stack);
        window.set_child(Some(&window_overlay));

        let stores = Rc::new(AppStores::new("en"));
        let initial_shortcuts = stores.shortcuts.borrow().snapshot().clone();
        let events_for_hotkeys = events.clone();
        let events_for_conflicts = events.clone();
        let hotkey_service = if capabilities.display_server == DisplayServer::X11 {
            Some(X11HotkeyService::start(
                &initial_shortcuts,
                move |trigger| {
                    events_for_hotkeys.post(UiEvent::GlobalHotkey(trigger));
                },
                move |conflicts| {
                    events_for_conflicts.post(UiEvent::HotkeyConflicts(conflicts));
                },
            ))
        } else {
            None
        };
        let wayland_suppression = if capabilities.display_server == DisplayServer::Wayland {
            Some(Arc::new(HotkeySuppression::new()))
        } else {
            None
        };
        let paste_controller = match hotkey_service.as_ref() {
            Some(svc) => Arc::new(PasteActionController::with_suppression(svc.suppression())),
            None if capabilities.display_server == DisplayServer::Wayland => {
                let token_store = Arc::new(LifecycleRestoreTokenStore(lifecycle.clone()));
                let portal = RemoteDesktopPortalKeyboard::new(token_store).map(Arc::new);
                Arc::new(PasteActionController::with_portal_and_suppression(
                    portal,
                    wayland_suppression.clone(),
                ))
            }
            None => Arc::new(PasteActionController::new()),
        };

        let events_for_portal_dark = events.clone();
        let portal_color_scheme = PortalColorSchemeHandle::start(Box::new(move |is_dark| {
            events_for_portal_dark.post(UiEvent::SystemDarkChanged(is_dark));
        }));

        let controller = Rc::new(Self {
            app: app.clone(),
            window: window.clone(),
            css_provider,
            top_bar,
            card_strip,
            modal_barrier,
            toast_stack,
            detail_dialog: RefCell::new(None),
            bubble_editor: RefCell::new(None),
            capabilities,
            lifecycle,
            hold_guard,
            tray_handle: RefCell::new(tray_handle),
            hotkey_service: RefCell::new(hotkey_service),
            kde_shortcuts: RefCell::new(None),
            wayland_shortcuts: RefCell::new(None),
            wayland_suppression,
            pending_cli_triggers: RefCell::new(VecDeque::new()),
            pending_setting_toggles: RefCell::new(VecDeque::new()),
            setting_toggle_in_flight: Cell::new(false),
            network_monitor: RefCell::new(None),
            portal_color_scheme: RefCell::new(Some(portal_color_scheme)),
            paste_panel: RefCell::new(None),
            paste_controller,
            events,
            media_worker,
            media_cache: RefCell::new(MediaCache::default()),
            render_epoch: Cell::new(1),
            last_render_epoch: Cell::new(0),
            cached_search_geometry: Cell::new(None),
            stores,
            store: RefCell::new(HistoryStore::new(DEFAULT_HISTORY_LIMIT)),
            bubble_editor_store: RefCell::new(BubbleEditorStore::new()),
            tags: RefCell::new(Vec::new()),
            prev_target_window: RefCell::new(None),
            font_family: RefCell::new(String::new()),
            theme_mode: Cell::new(theme_mode),
            is_system_dark: Cell::new(is_system_dark),
            portal_dark_override: Cell::new(None),
            palette: Cell::new(palette),
            metrics: Cell::new(metrics),
            initial_enable_search_window_animation: startup_prefs.enable_search_window_animation,
            focused_zone: Cell::new(FocusZone::SearchInput),
            ctrl_held: Cell::new(false),
            pending_cut_paste_id: Cell::new(None),
            cut_expire_source: RefCell::new(None),
            window_visible: Rc::new(Cell::new(false)),
            focus_session_id: Cell::new(0),
            ignore_focus_loss: Cell::new(false),
            gained_focus_in_session: Cell::new(false),
            focus_loss_check_scheduled: Cell::new(false),
            focus_grace_source: RefCell::new(None),
            last_focus_loss_hide_at: Cell::new(None),
            shown_limited_capture_toast: Cell::new(false),
            start_minimized,
            main_window: RefCell::new(None),
            height_preview_override: Cell::new(None),
            first_launch_completed: Cell::new(false),
            update_startup_source: RefCell::new(None),
            update_periodic_source: RefCell::new(None),
        });

        *shell_weak.borrow_mut() = Some(Rc::downgrade(&controller));
        controller.card_strip.set_window_visible(false);
        controller.init_main_window();
        controller.init_paste_panel();
        controller.wire_window_controllers();
        controller
    }

    fn init_paste_panel(self: &Rc<Self>) {
        let shell_host = Rc::downgrade(self);
        let shell_route = Rc::downgrade(self);
        let shell_hide = Rc::downgrade(self);
        let shell_quit = Rc::downgrade(self);
        let shell_sc = Rc::downgrade(self);
        let shell_snd = Rc::downgrade(self);
        let shell_tr = Rc::downgrade(self);
        let shell_tr_arg = Rc::downgrade(self);

        let callbacks = PastePanelCallbacks {
            active_host: Rc::new(move || {
                shell_host.upgrade().and_then(|s| s.lifecycle.active_host())
            }),
            on_open_main_route: Rc::new(move |route| {
                if let Some(shell) = shell_route.upgrade() {
                    shell.open_main_window(route, MainWindowTrigger::User, None);
                }
            }),
            on_hide_button_setting: Rc::new(move || {
                if let Some(shell) = shell_hide.upgrade()
                    && let Some(host) = shell.lifecycle.active_host()
                {
                    let events = shell.events.clone();
                    std::thread::spawn(move || {
                        let patch = SettingsPatch {
                            show_paste_panel_button: Some(false),
                            ..Default::default()
                        };
                        if let Err(err) = host.update_settings(patch) {
                            events.post(UiEvent::SimpleError(format!(
                                "Failed to hide floating button: {err}"
                            )));
                        }
                    });
                }
            }),
            on_quit: Rc::new(move || {
                if let Some(shell) = shell_quit.upgrade() {
                    shell.quit_application();
                }
            }),
            get_paste_shortcut: Rc::new(move || {
                shell_sc
                    .upgrade()
                    .map(|s| extract_paste_shortcut(s.stores.shortcuts.borrow().snapshot()))
                    .unwrap_or_else(|| (vec![X11_KEYCODE_CTRL_L, 55], "Ctrl+V".to_owned()))
            }),
            on_play_sound: Rc::new(move |effect| {
                if let Some(shell) = shell_snd.upgrade() {
                    shell.play_sound(effect);
                }
            }),
            translate: Rc::new(move |key| {
                shell_tr
                    .upgrade()
                    .map(|s| s.translate(key))
                    .unwrap_or_else(|| translate_for_locale("en", key, &[]))
            }),
            translate_with_arg: Rc::new(move |key, arg, val| {
                shell_tr_arg
                    .upgrade()
                    .map(|s| s.translate_with_arg(key, arg, val))
                    .unwrap_or_else(|| translate_for_locale("en", key, &[TextArg::new(arg, val)]))
            }),
        };

        let panel = PastePanelController::new(
            &self.app,
            self.capabilities.display_server,
            self.palette.get(),
            self.paste_controller.clone(),
            callbacks,
        );
        *self.paste_panel.borrow_mut() = Some(panel);
    }

    fn init_main_window(self: &Rc<Self>) {
        let shell_quit = Rc::downgrade(self);
        let shell_hidden = Rc::downgrade(self);
        let shell_ext = Rc::downgrade(self);
        let shell_prev = Rc::downgrade(self);
        let shell_end = Rc::downgrade(self);
        let shell_upd = Rc::downgrade(self);
        let shell_pause = Rc::downgrade(self);
        let shell_cfg_ws = Rc::downgrade(self);

        let callbacks = MainWindowCallbacks {
            on_quit: Rc::new(move || {
                if let Some(shell) = shell_quit.upgrade() {
                    shell.quit_application();
                }
            }),
            on_hidden: Rc::new(move || {
                if let Some(shell) = shell_hidden.upgrade()
                    && shell.hold_guard.borrow().is_none()
                    && !shell.window.is_visible()
                    && !shell
                        .paste_panel
                        .borrow()
                        .as_ref()
                        .is_some_and(|pp| pp.is_any_window_visible())
                {
                    shell.quit_application();
                }
            }),
            on_open_external: Rc::new(move |target| {
                if let Some(shell) = shell_ext.upgrade() {
                    shell.open_external_target(target);
                }
            }),
            on_preview_search_height: Rc::new(move |height| {
                if let Some(shell) = shell_prev.upgrade() {
                    shell.preview_search_window_height(height);
                }
            }),
            on_end_preview_search_height: Rc::new(move || {
                if let Some(shell) = shell_end.upgrade() {
                    shell.end_preview_search_window_height();
                }
            }),
            on_check_for_updates: Rc::new(move || {
                if let Some(shell) = shell_upd.upgrade() {
                    shell.trigger_check_for_updates(UpdateCheckMode::Manual);
                }
            }),
            on_set_hotkeys_paused: Rc::new(move |paused| {
                if let Some(shell) = shell_pause.upgrade() {
                    if let Some(svc) = shell.hotkey_service.borrow().as_ref() {
                        svc.set_paused(paused);
                    }
                    if let Some(kde) = shell.kde_shortcuts.borrow().as_ref() {
                        kde.set_paused(paused);
                    }
                }
            }),
            on_configure_wayland_shortcuts: Rc::new(move || {
                shell_cfg_ws
                    .upgrade()
                    .and_then(|shell| {
                        shell
                            .wayland_shortcuts
                            .borrow()
                            .as_ref()
                            .map(WaylandGlobalShortcutsListener::configure_shortcuts)
                    })
                    .unwrap_or(false)
            }),
        };

        let mw = MainWindowController::new(
            &self.app,
            self.capabilities.display_server,
            self.lifecycle.clone(),
            self.stores.clone(),
            self.palette.get(),
            callbacks,
        );
        *self.main_window.borrow_mut() = Some(mw);
    }

    fn wire_window_controllers(self: &Rc<Self>) {
        // Preview (Capture) phase key router: runs before SearchEntry consumes arrows/Tab.
        {
            let shell = self.clone();
            let capture_key = gtk4::EventControllerKey::new();
            capture_key.set_propagation_phase(gtk4::PropagationPhase::Capture);
            capture_key.connect_key_pressed(move |_, key, keycode, modifiers| {
                shell.handle_key_event(KeyPhase::Preview, key, keycode, modifiers)
            });
            let shell_rel = self.clone();
            capture_key.connect_key_released(move |_, key, _, _| {
                if matches!(key, gdk::Key::Control_L | gdk::Key::Control_R) {
                    shell_rel.set_ctrl_held(false);
                }
            });
            self.window.add_controller(capture_key);
        }

        // Bubble phase key router: sees unconsumed Left/Right/Up/Enter/Ctrl+N/Ctrl+P.
        {
            let shell = self.clone();
            let bubble_key = gtk4::EventControllerKey::new();
            bubble_key.set_propagation_phase(gtk4::PropagationPhase::Bubble);
            bubble_key.connect_key_pressed(move |_, key, keycode, modifiers| {
                shell.handle_key_event(KeyPhase::Bubble, key, keycode, modifiers)
            });
            self.window.add_controller(bubble_key);
        }

        // System dark-theme change notification via GtkSettings (used whenever XDG portal has
        // no explicit dark/light preference).
        if let Some(gtk_settings) = gtk4::Settings::default() {
            let shell = self.clone();
            gtk_settings.connect_gtk_application_prefer_dark_theme_notify(move |_| {
                shell.refresh_system_dark_preference();
            });
            let shell_theme = self.clone();
            gtk_settings.connect_gtk_theme_name_notify(move |_| {
                shell_theme.refresh_system_dark_preference();
            });
        }

        // Dock to the active monitor bottom edge on X11 as soon as the window maps.
        {
            let shell = self.clone();
            self.window.connect_map(move |_| {
                shell.schedule_x11_bottom_dock();
            });
        }

        // Re-request HiDPI source icons whenever the window's monitor scale factor changes
        // while visible (e.g. moving between 1x/2x monitors, live display scale changes, or
        // initial Wayland surface enter on a HiDPI output).
        {
            let shell = self.clone();
            self.window.connect_scale_factor_notify(move |_| {
                shell.cached_search_geometry.set(None);
                if shell.window_visible.get() && !shell.store.borrow().items().is_empty() {
                    let total = shell.store.borrow().items().len();
                    let (start, end) = shell.card_strip.current_prefetch_range(total);
                    shell.prefetch_media_for_range(start, end);
                    shell.apply_cached_card_images_for_range(start, end);
                }
            });
        }

        // Auto-hide Search Window when keyboard/window focus leaves to another application or the
        // desktop (matches Kotlin `SearchWindow.kt`, macOS `FloatingPanelController.swift`, and
        // Windows `MainWindow.xaml.cs`).
        {
            let shell = self.clone();
            self.window.connect_is_active_notify(move |w| {
                let active = w.is_active();
                debug!(
                    active,
                    visible = shell.window_visible.get(),
                    "Search Window is-active changed"
                );
                if active {
                    shell.on_search_window_focus_gained();
                } else {
                    shell.set_ctrl_held(false);
                    shell.on_search_window_focus_lost();
                }
            });
        }

        // Window close request: detach live subscriptions, hide if tray/background-held or Main Window/Paste Panel is open, else quit.
        {
            let shell = self.clone();
            self.window.connect_close_request(move |_| {
                shell.set_window_visible(false);
                shell.reset_focus_session();
                shell.set_ctrl_held(false);
                shell.top_bar.close_popovers();
                shell.card_strip.close_context_menu();
                shell.close_detail_dialog();
                shell.teardown_hidden_search_state();
                let keep_alive = shell.should_keep_alive_when_search_hides();
                if keep_alive {
                    shell.window.set_visible(false);
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            });
        }
    }

    fn begin_focus_session(&self) -> u64 {
        if let Some(src) = self.focus_grace_source.borrow_mut().take() {
            src.remove();
        }
        let next_id = self.focus_session_id.get().wrapping_add(1).max(1);
        self.focus_session_id.set(next_id);
        self.ignore_focus_loss.set(true);
        self.gained_focus_in_session.set(false);
        self.focus_loss_check_scheduled.set(false);
        self.last_focus_loss_hide_at.set(None);
        next_id
    }

    fn reset_focus_session(&self) {
        if let Some(src) = self.focus_grace_source.borrow_mut().take() {
            src.remove();
        }
        let next_id = self.focus_session_id.get().wrapping_add(1).max(1);
        self.focus_session_id.set(next_id);
        self.ignore_focus_loss.set(false);
        self.gained_focus_in_session.set(false);
        self.focus_loss_check_scheduled.set(false);
        self.last_focus_loss_hide_at.set(None);
    }

    fn arm_focus_grace_timer(self: &Rc<Self>, session_id: u64) {
        if self.window.is_active() {
            self.on_search_window_focus_gained();
            return;
        }
        let shell_weak = Rc::downgrade(self);
        let src = glib::timeout_add_local_once(
            Duration::from_millis(SEARCH_FOCUS_STARTUP_GRACE_MS),
            move || {
                let Some(shell) = shell_weak.upgrade() else {
                    return;
                };
                if shell.focus_session_id.get() != session_id {
                    return;
                }
                shell.focus_grace_source.borrow_mut().take();
                shell.ignore_focus_loss.set(false);
                if shell.gained_focus_in_session.get() && !shell.window.is_active() {
                    shell.schedule_focus_loss_check(session_id);
                }
            },
        );
        *self.focus_grace_source.borrow_mut() = Some(src);
    }

    fn on_search_window_focus_gained(&self) {
        if !self.window_visible.get() || self.height_preview_override.get().is_some() {
            return;
        }
        self.gained_focus_in_session.set(true);
        self.ignore_focus_loss.set(false);
        if let Some(src) = self.focus_grace_source.borrow_mut().take() {
            src.remove();
        }
    }

    fn on_search_window_focus_lost(self: &Rc<Self>) {
        if !self.window_visible.get() || self.ignore_focus_loss.get() {
            return;
        }
        let session_id = self.focus_session_id.get();
        self.schedule_focus_loss_check(session_id);
    }

    fn schedule_focus_loss_check(self: &Rc<Self>, session_id: u64) {
        if self.focus_loss_check_scheduled.replace(true) {
            return;
        }
        let shell_weak = Rc::downgrade(self);
        // Defer one main-loop turn so queued GTK/GDK focus transitions (e.g. opening a child
        // dialog, popover, or transient WM focus bounce) settle before deciding to hide.
        glib::idle_add_local_once(move || {
            let Some(shell) = shell_weak.upgrade() else {
                return;
            };
            shell.focus_loss_check_scheduled.set(false);
            let ctx = SearchFocusLossContext {
                session_matches: shell.focus_session_id.get() == session_id,
                window_visible: shell.window_visible.get() && shell.window.is_visible(),
                window_is_active: shell.window.is_active(),
                ignore_focus_loss: shell.ignore_focus_loss.get(),
                is_height_preview: shell.height_preview_override.get().is_some(),
                keep_alive_when_hidden: shell.should_keep_alive_when_search_hides(),
                has_detail_dialog: shell.detail_dialog.borrow().is_some(),
                has_bubble_editor: shell.bubble_editor.borrow().is_some(),
                has_open_popover: shell.top_bar.has_open_popover()
                    || shell.card_strip.has_open_popover(),
                is_card_drag_active: shell.card_strip.is_drag_active(),
                is_tag_drag_active: shell.top_bar.is_tag_drag_active(),
            };
            let should_dismiss = should_dismiss_search_window_on_focus_loss(ctx);
            debug!(
                ?ctx,
                should_dismiss, "Evaluated Search Window focus-loss auto-hide"
            );
            if should_dismiss {
                shell.close_or_hide_window();
                shell.last_focus_loss_hide_at.set(Some(Instant::now()));
            }
        });
    }

    fn restore_focus_after_child_dialog_closed(self: &Rc<Self>) {
        let shell_weak = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            let Some(shell) = shell_weak.upgrade() else {
                return;
            };
            if !shell.window_visible.get()
                || !shell.window.is_visible()
                || shell.height_preview_override.get().is_some()
                || shell.detail_dialog.borrow().is_some()
                || shell.bubble_editor.borrow().is_some()
            {
                return;
            }
            if !shell.window.is_active() {
                let session_id = shell.begin_focus_session();
                shell.window.present();
                if shell.capabilities.display_server == DisplayServer::X11 {
                    x11_window::raise_x11_window("CrossPaste Search", std::process::id(), true);
                }
                shell.arm_focus_grace_timer(session_id);
            }
        });
    }

    fn set_window_visible(&self, visible: bool) {
        self.window_visible.set(visible);
        self.card_strip.set_window_visible(visible);
        if !visible && let Some(root) = self.window.child() {
            root.remove_css_class("cp-search-slide-in");
        }
    }

    fn present(self: &Rc<Self>) {
        let was_visible = self.window.is_visible();
        let supports_transparent = sync_composited_window_class(&self.window);
        self.capture_prev_target_window();
        self.apply_window_size();
        self.set_window_visible(true);
        if let Some(root) = self.window.child() {
            root.remove_css_class("cp-search-slide-in");
            let enable_animation = self
                .stores
                .settings
                .borrow()
                .snapshot()
                .map_or(self.initial_enable_search_window_animation, |s| {
                    s.enable_search_window_animation
                });
            let system_animations =
                gtk4::Settings::default().is_none_or(|s| s.is_gtk_enable_animations());
            if !was_visible && supports_transparent && enable_animation && system_animations {
                root.add_css_class("cp-search-slide-in");
            }
        }
        self.render_epoch
            .set(self.render_epoch.get().wrapping_add(1));
        let focus_session_id = self.begin_focus_session();
        self.set_ctrl_held(false);

        // Kotlin parity: on window open, clear search query, reset scroll to index 0, select index 0.
        self.top_bar.reset_composing();
        self.top_bar.set_search_text_silently("");
        self.top_bar.close_popovers();
        self.card_strip.close_context_menu();
        self.top_bar.cancel_tag_editing();
        self.store.borrow_mut().reset_for_window_open();
        self.card_strip.scroll_to_start();
        self.card_strip.reset_scrollbar_visibility();

        if wayland_layer_shell::is_layer_window(&self.window) {
            wayland_layer_shell::set_keyboard_mode(
                &self.window,
                wayland_layer_shell::interactive_keyboard_mode(),
            );
        }
        self.window.present();
        self.schedule_x11_bottom_dock();
        self.set_focus_zone(FocusZone::SearchInput, false);
        self.arm_focus_grace_timer(focus_session_id);

        if !self.capabilities.background_capture.is_available()
            && !self.shown_limited_capture_toast.replace(true)
        {
            self.show_toast(
                self.capabilities.background_capture.reason(),
                None,
                NotificationMessageType::Warning,
                5_000,
            );
        }

        // Refresh relative timestamps without republishing history.
        if !self.store.borrow().items().is_empty() {
            self.render_history();
        }
    }

    fn apply_window_size(&self) {
        self.cached_search_geometry.set(None);
        let mon = active_monitor_geometry(self.capabilities.display_server);
        let bounds = self
            .metrics
            .get()
            .bottom_docked_bounds(mon.x, mon.y, mon.width, mon.height);
        if wayland_layer_shell::is_layer_window(&self.window) {
            // Left+Right anchors let the compositor stretch width across the active output;
            // setting default_height + min height controls the vertical dock height cleanly.
            self.window.set_default_size(0, bounds.height);
            self.window.set_size_request(-1, bounds.height);
        } else {
            self.window.set_default_size(bounds.width, bounds.height);
            self.window
                .set_size_request(bounds.width.min(840), bounds.height);
        }
        self.schedule_x11_bottom_dock();
    }

    fn schedule_x11_bottom_dock(&self) {
        if self.capabilities.display_server != DisplayServer::X11 {
            return;
        }
        let mut mon = active_monitor_geometry(DisplayServer::X11);
        if let Some(workarea) = x11_window::query_x11_workarea() {
            mon = mon.intersect_x11_workarea(workarea);
        }
        let metrics = self.metrics.get();
        let pid = std::process::id();
        let dock_once = move |win_weak: &glib::WeakRef<gtk4::ApplicationWindow>| {
            let effective_min_h = win_weak
                .upgrade()
                .map(|w| {
                    let (min_h, nat_h, _, _) = w.measure(gtk4::Orientation::Vertical, -1);
                    let actual_h = w.height();
                    if actual_h > 0 && actual_h <= min_h.max(nat_h) {
                        min_h.max(actual_h)
                    } else {
                        min_h
                    }
                })
                .unwrap_or(0);
            let bounds = mon.bottom_docked_x11_bounds(metrics, effective_min_h);
            x11_window::dock_x11_window("CrossPaste Search", pid, bounds);
        };
        let win_idle = self.window.downgrade();
        let win_delay = self.window.downgrade();
        // Run once on idle after GTK submits map/resize, then once more after 30 ms to survive
        // reparenting window managers (e.g. Openbox/KWin) that reposition newly mapped windows.
        glib::idle_add_local_once(move || {
            dock_once(&win_idle);
        });
        glib::timeout_add_local_once(Duration::from_millis(30), move || {
            dock_once(&win_delay);
        });
    }

    fn next_dialog_id(&self) -> u64 {
        self.bubble_editor_store.borrow_mut().allocate_dialog_id()
    }

    /// Closes any tracked detail dialog, color picker, or Bubble Editor safely: releases `RefCell`
    /// borrows BEFORE calling `Window::close()`, since GTK synchronously emits `close-request`.
    fn close_detail_dialog(&self) -> bool {
        let prev_dlg = self.detail_dialog.borrow_mut().take();
        let prev_bubble = self.bubble_editor.borrow_mut().take();
        self.bubble_editor_store.borrow_mut().close();
        self.modal_barrier.set_visible(false);
        let mut closed_any = false;
        if let Some((_, dlg)) = prev_dlg {
            dlg.close();
            closed_any = true;
        }
        if let Some(bubble) = prev_bubble {
            bubble.close();
            closed_any = true;
        }
        closed_any
    }

    /// Closes the tracked detail/edit/color dialog or Bubble Editor only if it matches `dialog_id`.
    fn close_detail_dialog_if_id(&self, dialog_id: u64) {
        let to_close_dlg = {
            let mut slot = self.detail_dialog.borrow_mut();
            if slot
                .as_ref()
                .is_some_and(|(cur_id, _)| *cur_id == dialog_id)
            {
                slot.take().map(|(_, dlg)| dlg)
            } else {
                None
            }
        };
        if let Some(dlg) = to_close_dlg {
            dlg.close();
        }
        let to_close_bubble = {
            let mut slot = self.bubble_editor.borrow_mut();
            if slot.as_ref().is_some_and(|b| b.dialog_id == dialog_id) {
                slot.take()
            } else {
                None
            }
        };
        self.bubble_editor_store
            .borrow_mut()
            .close_if_matches(dialog_id);
        if let Some(bubble) = to_close_bubble {
            self.modal_barrier.set_visible(false);
            bubble.close();
        }
    }

    fn request_bubble_attention(&self) {
        if let Some(bubble) = self.bubble_editor.borrow().as_ref().cloned() {
            bubble.request_attention();
        }
    }

    fn reposition_bubble_editor(&self) {
        let Some(bubble) = self.bubble_editor.borrow().as_ref().cloned() else {
            return;
        };
        let geom = self.current_search_window_geometry();
        self.cached_search_geometry.set(Some(geom));
        let (search_bounds, usable_top, _) = geom;
        let item_center_x = self.card_strip.card_center_x_in_viewport(bubble.paste_id);
        bubble.update_anchor(search_bounds, item_center_x, usable_top);
    }

    /// Lightweight scroll-time bubble repositioning reusing the cached Search Window geometry so
    /// horizontal scrolling never executes synchronous X11 round-trips per scroll frame.
    fn reposition_bubble_editor_cached(&self) {
        let Some(bubble) = self.bubble_editor.borrow().as_ref().cloned() else {
            return;
        };
        let geom = self.cached_search_geometry.get().unwrap_or_else(|| {
            let fresh = self.current_search_window_geometry();
            self.cached_search_geometry.set(Some(fresh));
            fresh
        });
        let (search_bounds, usable_top, _) = geom;
        let item_center_x = self.card_strip.card_center_x_in_viewport(bubble.paste_id);
        bubble.update_anchor(search_bounds, item_center_x, usable_top);
    }

    fn current_search_window_geometry(&self) -> (WindowBounds, Option<i32>, i32) {
        let mon = self
            .window
            .surface()
            .and_then(|s| gdk::Display::default()?.monitor_at_surface(&s))
            .and_then(|m| {
                let g = m.geometry();
                (g.width() > 0 && g.height() > 0).then_some(MonitorGeometry {
                    x: g.x(),
                    y: g.y(),
                    width: g.width(),
                    height: g.height(),
                    scale_factor: m.scale_factor().max(1),
                })
            })
            .unwrap_or_else(|| active_monitor_geometry(self.capabilities.display_server));
        let scale = mon.scale_factor.max(1);
        let fallback = self
            .metrics
            .get()
            .bottom_docked_bounds(mon.x, mon.y, mon.width, mon.height);
        let bounds = if self.capabilities.display_server == DisplayServer::X11 {
            x11_window::query_x11_window_bounds("CrossPaste Search", std::process::id())
                .map(|phys| WindowBounds {
                    x: phys.x / scale,
                    y: phys.y / scale,
                    width: (phys.width / scale).max(1),
                    height: (phys.height / scale).max(1),
                })
                .unwrap_or(fallback)
        } else {
            fallback
        };
        (bounds, Some(mon.y), scale)
    }

    fn should_keep_alive_when_search_hides(&self) -> bool {
        self.hold_guard.borrow().is_some()
            || self
                .main_window
                .borrow()
                .as_ref()
                .is_some_and(|mw| mw.window.is_visible())
            || self
                .paste_panel
                .borrow()
                .as_ref()
                .is_some_and(|pp| pp.is_any_window_visible())
    }

    fn shutdown_system_services(&self) {
        if let Some(svc) = self.hotkey_service.borrow_mut().take() {
            svc.shutdown();
        }
        if let Some(mut kde) = self.kde_shortcuts.borrow_mut().take() {
            kde.stop();
        }
        if let Some(mut ws) = self.wayland_shortcuts.borrow_mut().take() {
            ws.stop();
        }
        self.paste_controller.close_portal();
        if let Some(mon) = self.network_monitor.borrow_mut().take() {
            mon.stop();
        }
        if let Some(mut portal_theme) = self.portal_color_scheme.borrow_mut().take() {
            portal_theme.shutdown();
        }
        if let Some(src) = self.update_startup_source.borrow_mut().take() {
            src.remove();
        }
        if let Some(src) = self.update_periodic_source.borrow_mut().take() {
            src.remove();
        }
        self.reset_focus_session();
    }

    fn capture_prev_target_window(&self) {
        if self.window.is_visible() {
            return;
        }
        let require_x_focus = self.capabilities.display_server == DisplayServer::Wayland;
        let active = x11_window::query_active_x11_window(require_x_focus, std::process::id());
        let app_name = active.as_ref().map(|w| w.class_name.clone());
        *self.prev_target_window.borrow_mut() = active;
        self.top_bar.set_prev_app_name(app_name.as_deref());
    }

    fn play_sound(&self, effect: SoundEffect) {
        let enabled = self
            .stores
            .settings
            .borrow()
            .snapshot()
            .is_some_and(|s| s.enable_sound_effect);
        play_sound_if_enabled(enabled, effect);
    }

    fn shutdown_floating_windows(&self) {
        self.close_detail_dialog();
        if let Some(panel) = self.paste_panel.borrow_mut().take() {
            panel.shutdown();
        }
    }

    fn reopen_window(self: &Rc<Self>) {
        self.present();
        if self.lifecycle.active_host().is_some() {
            if !self.store.borrow().is_attached() {
                self.attach_history();
            }
            self.spawn_refresh_tags();
        }
    }

    fn reopen_window_with_token(self: &Rc<Self>, activation_token: Option<String>) {
        if let Some(token) = activation_token {
            self.window.set_startup_id(&token);
        }
        self.reopen_window();
        if self.capabilities.display_server == DisplayServer::X11 {
            let pid = std::process::id();
            glib::idle_add_local_once(move || {
                x11_window::raise_x11_window("CrossPaste Search", pid, true);
            });
        }
    }

    fn toggle_window(self: &Rc<Self>, activation_token: Option<String>) {
        if self.window.is_visible() {
            self.close_or_hide_window_returning_focus(true);
        } else {
            self.reopen_window_with_token(activation_token);
        }
    }

    fn shutdown_tray(&self) {
        if let Some(handle) = self.tray_handle.borrow_mut().take() {
            handle.shutdown();
        }
    }

    fn teardown_hidden_search_state(&self) {
        self.media_worker.bump_generation();
        self.card_strip.clear_cards();
        self.store.borrow_mut().detach_and_clear();
        self.media_cache.borrow_mut().clear_transient();
        clear_rich_text_doc_cache();
        reclaim_idle_memory(self.lifecycle.active_host().as_deref());
    }

    fn close_or_hide_window(&self) {
        self.close_or_hide_window_returning_focus(false);
    }

    fn close_or_hide_window_returning_focus(&self, return_focus: bool) {
        let prev = self.prev_target_window.borrow().clone();
        self.set_window_visible(false);
        self.reset_focus_session();
        self.set_ctrl_held(false);
        self.top_bar.reset_composing();
        self.top_bar.close_popovers();
        self.card_strip.close_context_menu();
        self.close_detail_dialog();
        self.teardown_hidden_search_state();
        let keep_alive = self.should_keep_alive_when_search_hides();
        if wayland_layer_shell::is_layer_window(&self.window) {
            wayland_layer_shell::set_keyboard_mode(
                &self.window,
                wayland_layer_shell::KeyboardMode::None,
            );
        }
        if keep_alive {
            self.window.set_visible(false);
        } else {
            self.window.close();
        }
        if return_focus
            && let Some(target) = prev
            && self.capabilities.display_server == DisplayServer::X11
        {
            x11_window::return_focus_to_x11_window(target.window);
        }
    }

    fn open_main_window_from_search(&self, route: MainWindowRoute) {
        self.open_main_window(route, MainWindowTrigger::User, None);
        self.close_or_hide_window();
    }

    fn open_main_window(
        &self,
        route: MainWindowRoute,
        trigger: MainWindowTrigger,
        activation_token: Option<String>,
    ) {
        if let Some(mw) = self.main_window.borrow().as_ref().cloned() {
            mw.show_route(route, trigger, activation_token);
        }
    }

    fn build_tray_labels(&self) -> tray::TrayLabels {
        tray::TrayLabels {
            open_search_window: self.translate("open_search_window"),
            devices: self.translate("devices"),
            settings: self.translate("settings"),
            extension: self.translate("extension"),
            shortcut_keys: self.translate("shortcut_keys"),
            about: self.translate("about"),
            check_for_updates: self.translate("check_for_updates"),
            faq: self.translate("faq"),
            quit: self.translate("quit"),
        }
    }

    fn preview_search_window_height(self: &Rc<Self>, height: u32) {
        self.height_preview_override.set(Some(height));
        self.metrics.set(SearchWindowMetrics::from_height(height));
        // Only update Search Window sizing/CSS; never notify MainWindowController to re-render
        // AppearanceSettings while the user is actively dragging the height slider.
        self.reapply_theme_and_metrics_inner(false);
        if !self.window.is_visible() {
            self.set_window_visible(true);
            if self.lifecycle.active_host().is_some() && !self.store.borrow().is_attached() {
                self.attach_history();
            }
            if wayland_layer_shell::is_layer_window(&self.window) {
                // Keep slider focus in Settings while previewing Search Window height.
                wayland_layer_shell::set_keyboard_mode(
                    &self.window,
                    wayland_layer_shell::KeyboardMode::None,
                );
                self.window.set_visible(true);
            } else {
                self.window.present();
            }
            self.schedule_x11_bottom_dock();
        }
    }

    fn end_preview_search_window_height(self: &Rc<Self>) {
        if self.height_preview_override.take().is_some() {
            let saved_height = self
                .stores
                .settings
                .borrow()
                .snapshot()
                .map(|s| s.search_window_height);
            if let Some(h) = saved_height {
                self.metrics.set(SearchWindowMetrics::from_height(h));
                self.reapply_theme_and_metrics_inner(false);
            }
            self.close_or_hide_window();
        }
    }

    fn notify_visible_or_desktop(
        &self,
        desktop_id: &str,
        title: &str,
        message: Option<&str>,
        kind: NotificationMessageType,
        duration_ms: u64,
    ) {
        let search_visible = self.window.is_visible();
        let main_visible = self
            .main_window
            .borrow()
            .as_ref()
            .is_some_and(|mw| mw.window.is_visible());

        if search_visible {
            self.show_toast(title, message, kind, duration_ms);
        }
        if main_visible && let Some(mw) = self.main_window.borrow().as_ref() {
            mw.show_toast(title, message, kind, duration_ms);
        }
        if !search_visible && !main_visible {
            let notif = gio::Notification::new(title);
            if let Some(body) = message
                && !body.is_empty()
            {
                notif.set_body(Some(body));
            }
            notif.set_icon(&gio::ThemedIcon::new(APPLICATION_ID));
            let priority = match kind {
                NotificationMessageType::Error => gio::NotificationPriority::Urgent,
                NotificationMessageType::Warning => gio::NotificationPriority::High,
                _ => gio::NotificationPriority::Normal,
            };
            notif.set_priority(priority);
            self.app.send_notification(Some(desktop_id), &notif);
        }
    }

    fn start_periodic_update_checks(self: &Rc<Self>) {
        if self.update_periodic_source.borrow().is_some() {
            return;
        }
        let weak_startup = Rc::downgrade(self);
        let startup_src = glib::timeout_add_local_once(STARTUP_UPDATE_CHECK_DELAY, move || {
            if let Some(shell) = weak_startup.upgrade() {
                shell.update_startup_source.borrow_mut().take();
                shell.trigger_check_for_updates(UpdateCheckMode::Background);
            }
        });
        *self.update_startup_source.borrow_mut() = Some(startup_src);

        let weak_periodic = Rc::downgrade(self);
        let periodic_src = glib::timeout_add_local(PERIODIC_UPDATE_CHECK_INTERVAL, move || {
            let Some(shell) = weak_periodic.upgrade() else {
                return glib::ControlFlow::Break;
            };
            shell.trigger_check_for_updates(UpdateCheckMode::Background);
            glib::ControlFlow::Continue
        });
        *self.update_periodic_source.borrow_mut() = Some(periodic_src);
    }

    fn trigger_check_for_updates(&self, mode: UpdateCheckMode) {
        let should_spawn = self.stores.update_check.borrow_mut().begin_check(mode);
        if mode == UpdateCheckMode::Manual {
            let checking = self.translate("update_checking");
            if self.window.is_visible() {
                self.show_toast(&checking, None, NotificationMessageType::Info, 2_500);
            }
            if let Some(mw) = self.main_window.borrow().as_ref()
                && mw.window.is_visible()
            {
                mw.show_toast(&checking, None, NotificationMessageType::Info, 2_500);
            }
        }
        if !should_spawn {
            return;
        }

        let current_version = self
            .stores
            .settings
            .borrow()
            .snapshot()
            .map(|s| s.app_version.clone())
            .or_else(|| {
                self.lifecycle
                    .active_host()
                    .map(|h| h.app_version().to_owned())
            })
            .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned());

        let proxy_arg = self.stores.settings.borrow().snapshot().and_then(|s| {
            build_manual_proxy_url(
                s.use_manual_proxy,
                &s.proxy_type,
                &s.proxy_host,
                &s.proxy_port,
            )
        });

        let events = self.events.clone();
        std::thread::spawn(move || {
            let result = check_latest_release(&current_version, proxy_arg.as_deref());
            events.post(UiEvent::UpdateCheckFinished(result));
        });
    }

    fn refresh_system_dark_preference(self: &Rc<Self>) {
        let next = self
            .portal_dark_override
            .get()
            .unwrap_or_else(detect_gtk_dark_preference);
        if self.is_system_dark.replace(next) != next {
            self.reapply_theme_and_metrics();
        }
    }

    fn is_storage_migrating(&self) -> bool {
        self.stores.storage.borrow().is_migrating()
    }

    /// Initiates clean application shutdown, returning `false` when blocked by an in-progress
    /// storage migration so callers (such as Unix signal handlers) remain armed.
    fn quit_application(&self) -> bool {
        if self.is_storage_migrating() {
            let msg = self.translate("storage_migration_title");
            self.notify_visible_or_desktop(
                "storage-migration-guard",
                &msg,
                Some(&self.translate("loading")),
                NotificationMessageType::Warning,
                3_000,
            );
            return false;
        }
        self.set_window_visible(false);
        self.shutdown_system_services();
        self.shutdown_floating_windows();
        self.detach_all_subscriptions();
        self.hold_guard.borrow_mut().take();
        self.app.quit();
        true
    }

    fn start_host(&self) {
        let events = self.events.clone();
        self.lifecycle.start(move |state| {
            events.post(UiEvent::Lifecycle(state));
        });
    }

    fn detach_history(&self) {
        self.store.borrow_mut().detach();
    }

    fn detach_all_subscriptions(&self) {
        self.detach_history();
        self.store.borrow_mut().detach_sync_progress();
        if let Some(mw) = self.main_window.borrow().as_ref() {
            mw.detach_subscriptions();
        }
        self.stores.detach_all();
    }

    fn attach_host_subscriptions(&self) {
        let Some(host) = self.lifecycle.active_host() else {
            return;
        };

        // Seed changelog baseline & kick off initial saved notifications load (matches Kotlin `MainMenuView.kt`).
        let _ = host.seed_changelog_version_if_needed();
        let _ = host.load_saved_notifications();

        // Use `glib::idle_add_once` rather than `MainContext::invoke` for every store wakeup so
        // subscriptions that emit an initial snapshot synchronously on the GTK main thread (such
        // as `PluginsService::subscribe`) defer draining until after `attach` installs its mailbox
        // and releases the outer `RefCell` mutable borrow.
        let _ = self
            .stores
            .settings
            .borrow_mut()
            .attach_settings(host.as_ref(), || {
                glib::idle_add_once(drain_settings_mailbox_on_main_thread);
            });
        let _ = self
            .stores
            .settings
            .borrow_mut()
            .attach_network_interfaces(host.as_ref(), || {
                glib::idle_add_once(drain_network_interfaces_mailbox_on_main_thread);
            });
        let _ = self.stores.locale.borrow_mut().attach(host.as_ref(), || {
            glib::idle_add_once(drain_locale_mailbox_on_main_thread);
        });
        let _ = self
            .store
            .borrow_mut()
            .attach_sync_progress(host.as_ref(), || {
                glib::idle_add_once(drain_sync_progress_mailbox_on_main_thread);
            });
        let _ = self
            .stores
            .notifications
            .borrow_mut()
            .attach_live(host.as_ref(), || {
                glib::idle_add_once(drain_live_notifications_on_main_thread);
            });
        let _ = self
            .stores
            .notifications
            .borrow_mut()
            .attach_saved(host.as_ref(), || {
                glib::idle_add_once(drain_saved_notifications_mailbox_on_main_thread);
            });
        let _ = self
            .stores
            .shortcuts
            .borrow_mut()
            .attach(host.as_ref(), || {
                glib::idle_add_once(drain_shortcuts_mailbox_on_main_thread);
            });
        let _ = self.stores.plugins.borrow_mut().attach(host.as_ref(), || {
            glib::idle_add_once(drain_plugins_mailbox_on_main_thread);
        });
        let _ = self.stores.devices.borrow_mut().attach(host.as_ref(), || {
            glib::idle_add_once(drain_devices_mailbox_on_main_thread);
        });
        if self.capabilities.display_server == DisplayServer::Wayland
            && let Some(sup) = self.wayland_suppression.clone()
        {
            let snapshot = host
                .current_shortcuts()
                .unwrap_or_else(|_| self.stores.shortcuts.borrow().snapshot().clone());
            if self.capabilities.desktop_environment == DesktopEnvironment::KdePlasma
                && self.kde_shortcuts.borrow().is_none()
            {
                let events_for_trigger = self.events.clone();
                let events_for_conflicts = self.events.clone();
                let events_for_ready = self.events.clone();
                let events_for_keymap = self.events.clone();
                let kde = KdeGlobalShortcutsService::start(
                    &snapshot,
                    sup,
                    move |trigger| {
                        events_for_trigger.post(UiEvent::GlobalHotkey(trigger));
                    },
                    move |conflicts| {
                        events_for_conflicts.post(UiEvent::HotkeyConflicts(conflicts));
                    },
                    move |ready| {
                        events_for_ready.post(UiEvent::KdeShortcutsBackendReady(ready));
                    },
                    move || {
                        events_for_keymap.post(UiEvent::KdeKeymapChanged);
                    },
                );
                *self.kde_shortcuts.borrow_mut() = Some(kde);
            } else if self.wayland_shortcuts.borrow().is_none() {
                self.start_wayland_portal_shortcuts(snapshot, sup);
            }
        }
        if self.network_monitor.borrow().is_none() {
            let host_net = host.clone();
            let host_wake = host.clone();
            let mon = LinuxNetworkWakeMonitor::start(
                move || {
                    if let Err(err) = host_net.notify_network_changed() {
                        warn!("notify_network_changed failed: {err}");
                    }
                },
                move || {
                    if let Err(err) = host_wake.notify_system_wake() {
                        warn!("notify_system_wake failed: {err}");
                    }
                },
            );
            *self.network_monitor.borrow_mut() = Some(mon);
        }
        self.spawn_refresh_tags();
    }

    fn start_wayland_portal_shortcuts(
        &self,
        snapshot: ShortcutsSnapshot,
        sup: Arc<HotkeySuppression>,
    ) {
        let events_for_wayland = self.events.clone();
        let events_for_state = self.events.clone();
        let listener = WaylandGlobalShortcutsListener::start(
            snapshot,
            sup,
            move |trigger| {
                events_for_wayland.post(UiEvent::GlobalHotkey(trigger));
            },
            move |state| {
                events_for_state.post(UiEvent::WaylandShortcutsState(state));
            },
        );
        *self.wayland_shortcuts.borrow_mut() = Some(listener);
    }

    fn attach_history(&self) {
        let Some(host) = self.lifecycle.active_host() else {
            return;
        };
        let attach_result = self.store.borrow_mut().attach(host.as_ref(), || {
            glib::idle_add_once(drain_history_mailbox_on_main_thread);
        });
        if let Err(err) = attach_result {
            self.show_toast(
                &format!("History subscription error: {err}"),
                None,
                NotificationMessageType::Error,
                4_000,
            );
        }
        self.refresh_empty_state();
    }

    // ========================================================================
    // Event Drain & Lifecycle Handling
    // ========================================================================

    fn drain_events(self: &Rc<Self>) {
        for event in self.events.drain() {
            match event {
                UiEvent::Lifecycle(state) => self.handle_lifecycle_state(state),
                UiEvent::TailFetched {
                    request_id,
                    generation,
                    result,
                } => {
                    let (changed, follow_up) = {
                        let mut store = self.store.borrow_mut();
                        let changed = store.apply_tail_fetch(request_id, result, generation);
                        let follow_up = store.take_tail_fetch_request();
                        (changed, follow_up)
                    };
                    if let Some(req) = follow_up
                        && let Some(host) = self.lifecycle.active_host()
                    {
                        self.spawn_tail_fetch(host, req);
                    }
                    if changed {
                        self.render_history();
                    }
                }
                UiEvent::PasteFinished(result) => self.handle_paste_result(result),
                UiEvent::Media(media) => self.handle_media_result(media),
                UiEvent::LocalNotification(notif) => self.deliver_live_notification(notif),
                UiEvent::TagsLoaded(tags) => {
                    let active = self.store.borrow().tag_filter();
                    *self.tags.borrow_mut() = tags.clone();
                    self.top_bar.set_tags(tags, active);
                }
                UiEvent::CutScheduled { paste_id, result } => match result {
                    Ok(()) => {
                        self.activate_pending_cut(paste_id);
                        self.deliver_live_notification(UiNotification {
                            id: 0,
                            title: self.translate("copy_successful"),
                            message: None,
                            message_type: NotificationMessageType::Success,
                            duration_ms: Some(3_000),
                        });
                    }
                    Err(err) => self.deliver_live_notification(UiNotification {
                        id: 0,
                        title: self.translate("copy_failed"),
                        message: Some(err.to_string()),
                        message_type: NotificationMessageType::Error,
                        duration_ms: Some(3_500),
                    }),
                },
                UiEvent::CutCancelled { result } => {
                    self.clear_pending_cut();
                    if let Err(err) = result {
                        self.show_toast(
                            &format!("Cancel cut failed: {err}"),
                            None,
                            NotificationMessageType::Warning,
                            3_000,
                        );
                    }
                }
                UiEvent::EditSaved { dialog_id, result } => {
                    let is_active_bubble =
                        self.bubble_editor_store.borrow().active_dialog_id() == Some(dialog_id);
                    let completion = if is_active_bubble {
                        self.bubble_editor_store
                            .borrow_mut()
                            .complete_save(dialog_id, result)
                    } else {
                        BubbleEditorStore::classify_outcome(result)
                    };
                    match completion {
                        BubbleSaveCompletion::Stale => {}
                        BubbleSaveCompletion::Updated => {
                            self.close_detail_dialog_if_id(dialog_id);
                            self.show_toast(
                                &self.translate("save_successful"),
                                None,
                                NotificationMessageType::Success,
                                2_500,
                            );
                        }
                        BubbleSaveCompletion::Conflict => {
                            self.show_toast(
                                &self.translate("save_failed"),
                                Some("The clipboard item changed concurrently."),
                                NotificationMessageType::Warning,
                                3_500,
                            );
                        }
                        BubbleSaveCompletion::NotEditable => {
                            self.show_toast(
                                &self.translate("save_failed"),
                                Some("This item cannot be edited."),
                                NotificationMessageType::Warning,
                                3_000,
                            );
                        }
                        BubbleSaveCompletion::InvalidContent(reason) => {
                            self.show_toast(
                                &self.translate("save_failed"),
                                Some(&reason),
                                NotificationMessageType::Warning,
                                3_500,
                            );
                        }
                        BubbleSaveCompletion::Error(err) => {
                            self.show_toast(
                                &self.translate("save_failed"),
                                Some(&err),
                                NotificationMessageType::Error,
                                4_000,
                            );
                        }
                    }
                }
                UiEvent::SimpleError(msg) => {
                    self.show_toast(&msg, None, NotificationMessageType::Error, 4_000);
                }
                UiEvent::OpenExternal(target) => {
                    self.open_external_target(&target);
                }
                UiEvent::Tray(action) => match action {
                    tray::TrayAction::ToggleWindow { activation_token } => {
                        if !self.window.is_visible()
                            && should_suppress_tray_toggle_after_focus_loss(
                                self.last_focus_loss_hide_at.get(),
                                Instant::now(),
                            )
                        {
                            self.last_focus_loss_hide_at.set(None);
                        } else {
                            self.last_focus_loss_hide_at.set(None);
                            self.toggle_window(activation_token);
                        }
                    }
                    tray::TrayAction::OpenWindow { activation_token } => {
                        if let Some(token) = activation_token {
                            self.window.set_startup_id(&token);
                        }
                        self.reopen_window();
                    }
                    tray::TrayAction::OpenMainRoute {
                        route,
                        activation_token,
                    } => {
                        self.open_main_window(route, MainWindowTrigger::User, activation_token);
                    }
                    tray::TrayAction::CheckForUpdates => {
                        self.trigger_check_for_updates(UpdateCheckMode::Manual);
                    }
                    tray::TrayAction::OpenFaq => {
                        let url =
                            CrossPasteWebUrl::faq_url(self.stores.locale.borrow().locale_code());
                        self.open_external_target(&url);
                    }
                    tray::TrayAction::Quit => {
                        self.quit_application();
                    }
                },
                UiEvent::UpdateCheckFinished(result) => {
                    let done = self.stores.update_check.borrow_mut().complete_check(result);
                    match done.result {
                        Ok(Some(eval)) => {
                            if let Some(mw) = self.main_window.borrow().as_ref().cloned() {
                                mw.on_latest_update_changed();
                                if done.mode == UpdateCheckMode::Manual {
                                    if !mw.window.is_visible() {
                                        mw.show_route(
                                            MainWindowRoute::About,
                                            MainWindowTrigger::User,
                                            None,
                                        );
                                    }
                                    mw.show_update_dialog(eval);
                                }
                            }
                        }
                        Ok(None) => {
                            if let Some(mw) = self.main_window.borrow().as_ref().cloned() {
                                mw.on_latest_update_changed();
                            }
                            if done.mode == UpdateCheckMode::Manual {
                                let msg = self.translate("no_new_version_available");
                                self.notify_visible_or_desktop(
                                    "update-check",
                                    &msg,
                                    None,
                                    NotificationMessageType::Info,
                                    3_000,
                                );
                            }
                        }
                        Err(err) => {
                            if done.mode == UpdateCheckMode::Manual {
                                let title = self.translate("update_check_failed");
                                self.notify_visible_or_desktop(
                                    "update-check",
                                    &title,
                                    Some(&err),
                                    NotificationMessageType::Error,
                                    4_000,
                                );
                            } else {
                                warn!("Periodic background update check failed: {err}");
                            }
                        }
                    }
                }
                UiEvent::GlobalHotkey(trigger) => {
                    self.handle_global_hotkey(trigger);
                }
                UiEvent::HotkeyConflicts(conflicts) => {
                    self.stores
                        .shortcuts
                        .borrow_mut()
                        .set_hotkey_conflicts(conflicts.clone());
                    if !conflicts.is_empty() {
                        let names: Vec<String> = conflicts
                            .iter()
                            .map(|a| self.translate(a.as_key()))
                            .collect();
                        let title = self.translate("shortcut_keys");
                        let detail = format!(
                            "Could not register global shortcut(s) (already in use): {}",
                            names.join(", ")
                        );
                        self.notify_visible_or_desktop(
                            "hotkey-conflict",
                            &title,
                            Some(&detail),
                            NotificationMessageType::Warning,
                            4_500,
                        );
                    }
                    if let Some(mw) = self.main_window.borrow().as_ref().cloned() {
                        mw.on_hotkey_conflicts_updated();
                    }
                }
                UiEvent::KdeShortcutsBackendReady(ready) => {
                    if ready {
                        let state = WaylandShortcutsSnapshot {
                            backend: WaylandShortcutBackend::KdeKGlobalAccel,
                            ..Default::default()
                        };
                        self.stores
                            .shortcuts
                            .borrow_mut()
                            .set_wayland_shortcuts(state);
                        if let Some(mw) = self.main_window.borrow().as_ref().cloned() {
                            mw.on_wayland_shortcuts_updated();
                        }
                    } else {
                        if let Some(mut kde) = self.kde_shortcuts.borrow_mut().take() {
                            kde.stop();
                        }
                        if self.wayland_shortcuts.borrow().is_none()
                            && let Some(sup) = self.wayland_suppression.clone()
                        {
                            let snapshot = self.stores.shortcuts.borrow().snapshot().clone();
                            self.start_wayland_portal_shortcuts(snapshot, sup);
                        }
                    }
                }
                UiEvent::KdeKeymapChanged => {
                    if let Some(kde) = self.kde_shortcuts.borrow().as_ref() {
                        let snapshot = self.stores.shortcuts.borrow().snapshot().clone();
                        kde.update_shortcuts(&snapshot);
                    }
                }
                UiEvent::SettingToggleFinished { toggle, result } => {
                    self.setting_toggle_in_flight.set(false);
                    match result {
                        Ok((snapshot, next_enabled)) => {
                            if self
                                .stores
                                .settings
                                .borrow_mut()
                                .apply_settings_snapshot((*snapshot).clone())
                            {
                                self.apply_settings_to_shell(*snapshot);
                            }
                            match toggle {
                                ShortcutSettingToggle::PastePanelButton => {}
                                ShortcutSettingToggle::PasteboardMonitoring => {
                                    self.play_sound(if next_enabled {
                                        SoundEffect::EnablePasteboardListening
                                    } else {
                                        SoundEffect::DisablePasteboardListening
                                    });
                                    let title = self.translate("clipboard_monitoring");
                                    let status_label = if next_enabled {
                                        self.translate("available")
                                    } else {
                                        self.translate("unavailable")
                                    };
                                    self.notify_visible_or_desktop(
                                        "toggle-monitoring",
                                        &title,
                                        Some(&status_label),
                                        NotificationMessageType::Info,
                                        2_500,
                                    );
                                }
                                ShortcutSettingToggle::EncryptSync => {
                                    let title = self.translate("encrypted_sync");
                                    let status_label = if next_enabled {
                                        self.translate("available")
                                    } else {
                                        self.translate("unavailable")
                                    };
                                    self.notify_visible_or_desktop(
                                        "toggle-encrypt",
                                        &title,
                                        Some(&status_label),
                                        NotificationMessageType::Info,
                                        2_500,
                                    );
                                }
                            }
                        }
                        Err(err) => {
                            let prefix = match toggle {
                                ShortcutSettingToggle::PastePanelButton => {
                                    "Failed to toggle floating paste panel button"
                                }
                                ShortcutSettingToggle::PasteboardMonitoring => {
                                    "Failed to toggle clipboard monitoring"
                                }
                                ShortcutSettingToggle::EncryptSync => "Failed to toggle encryption",
                            };
                            self.show_toast(
                                &format!("{prefix}: {err}"),
                                None,
                                NotificationMessageType::Error,
                                4_000,
                            );
                        }
                    }
                    self.pump_next_setting_toggle();
                }
                UiEvent::WaylandShortcutsState(state) => {
                    self.stores
                        .shortcuts
                        .borrow_mut()
                        .set_wayland_shortcuts(state);
                    if let Some(mw) = self.main_window.borrow().as_ref().cloned() {
                        mw.on_wayland_shortcuts_updated();
                    }
                }
                UiEvent::HideSearchForAutoPaste => {
                    self.close_or_hide_window_returning_focus(false);
                }
                UiEvent::OcrFinished(result) => match result {
                    Ok(Some(outcome)) if outcome.written_to_clipboard => {
                        self.play_sound(SoundEffect::Success);
                        let title = self.translate("copy_successful");
                        self.notify_visible_or_desktop(
                            "ocr-extract",
                            &title,
                            None,
                            NotificationMessageType::Success,
                            2_500,
                        );
                    }
                    Ok(Some(_)) => {
                        let title = self.translate("save_successful");
                        self.notify_visible_or_desktop(
                            "ocr-extract",
                            &title,
                            Some("Extracted text was saved to history, but could not be written to the system clipboard."),
                            NotificationMessageType::Warning,
                            4_000,
                        );
                    }
                    Ok(None) => {
                        let title = self.translate("extract_text");
                        self.notify_visible_or_desktop(
                            "ocr-extract",
                            &title,
                            Some("No text recognized in the image."),
                            NotificationMessageType::Info,
                            3_000,
                        );
                    }
                    Err(OcrFailure::TesseractMissing) => {
                        self.play_sound(SoundEffect::Error);
                        self.open_main_window_from_search(MainWindowRoute::OcrSettings);
                        self.notify_visible_or_desktop(
                            "ocr-extract",
                            "Tesseract OCR is not installed",
                            Some("Install `tesseract-ocr` and language packs, then refresh OCR settings."),
                            NotificationMessageType::Warning,
                            5_000,
                        );
                    }
                    Err(OcrFailure::LanguagesNotReady) => {
                        self.play_sound(SoundEffect::Error);
                        let msg = self.translate("ocr_no_language_loaded");
                        self.open_main_window_from_search(MainWindowRoute::OcrSettings);
                        self.notify_visible_or_desktop(
                            "ocr-extract",
                            &msg,
                            None,
                            NotificationMessageType::Warning,
                            4_000,
                        );
                    }
                    Err(OcrFailure::ExecutionFailed(err)) => {
                        self.play_sound(SoundEffect::Error);
                        let title = self.translate("extract_text");
                        self.notify_visible_or_desktop(
                            "ocr-extract",
                            &title,
                            Some(&err),
                            NotificationMessageType::Error,
                            4_000,
                        );
                    }
                },
                UiEvent::PluginFinished(result) => match result {
                    Ok(run_res) => {
                        if let Some(url) = run_res.opened_url {
                            self.open_external_target(&url);
                        }
                    }
                    Err(err) => {
                        self.play_sound(SoundEffect::Error);
                        self.notify_visible_or_desktop(
                            "plugin-run",
                            &self.translate("plugins"),
                            Some(&err.to_string()),
                            NotificationMessageType::Error,
                            4_000,
                        );
                    }
                },
                UiEvent::SystemDarkChanged(pref) => {
                    self.portal_dark_override.set(pref);
                    self.refresh_system_dark_preference();
                }
            }
        }
    }

    fn drain_history_mailbox(self: &Rc<Self>) {
        let (changed, tail_fetch) = {
            let mut store = self.store.borrow_mut();
            let changed = store.drain_mailbox();
            let tail_fetch = store.take_tail_fetch_request();
            (changed, tail_fetch)
        };
        if let Some(req) = tail_fetch
            && let Some(host) = self.lifecycle.active_host()
        {
            self.spawn_tail_fetch(host, req);
        }
        if changed {
            self.render_history();
        }
    }

    fn drain_sync_progress_mailbox(&self) {
        let updated = self.store.borrow_mut().drain_sync_progress_mailbox();
        if updated {
            let store = self.store.borrow();
            self.card_strip
                .update_sync_progress(store.sync_progress_map());
        }
    }

    fn drain_settings_mailbox(self: &Rc<Self>) {
        let maybe_snapshot = self.stores.settings.borrow_mut().drain_settings_mailbox();
        if let Some(snapshot) = maybe_snapshot {
            self.apply_settings_to_shell(snapshot);
        }
    }

    fn drain_network_interfaces_mailbox(self: &Rc<Self>) {
        if self
            .stores
            .settings
            .borrow_mut()
            .drain_network_interfaces_mailbox()
            && let Some(mw) = self.main_window.borrow().as_ref().cloned()
        {
            mw.on_network_interfaces_updated();
        }
    }

    fn drain_locale_mailbox(self: &Rc<Self>) {
        let maybe_snapshot = self.stores.locale.borrow_mut().drain_mailbox();
        if let Some(snapshot) = maybe_snapshot {
            self.apply_locale_to_shell(snapshot);
        }
    }

    fn drain_shortcuts_mailbox(self: &Rc<Self>) {
        let maybe_snapshot = self.stores.shortcuts.borrow_mut().drain_mailbox();
        if let Some(snapshot) = maybe_snapshot {
            if let Some(svc) = self.hotkey_service.borrow().as_ref() {
                svc.update_shortcuts(&snapshot);
            }
            if let Some(kde) = self.kde_shortcuts.borrow().as_ref() {
                kde.update_shortcuts(&snapshot);
            }
            if let Some(mw) = self.main_window.borrow().as_ref().cloned() {
                mw.on_shortcuts_updated();
            }
            self.flush_pending_cli_trigger_if_ready();
        }
    }

    fn drain_plugins_mailbox(self: &Rc<Self>) {
        if self.stores.plugins.borrow_mut().drain_mailbox()
            && let Some(mw) = self.main_window.borrow().as_ref().cloned()
        {
            mw.on_plugins_updated();
        }
    }

    fn drain_live_notifications(&self) {
        loop {
            let next = self
                .stores
                .notifications
                .borrow()
                .pop_next_live_notification();
            let Some(notif) = next else {
                break;
            };
            self.deliver_live_notification(notif);
        }
    }

    fn deliver_live_notification(&self, notif: UiNotification) {
        if let Some(effect) = SoundEffect::from_notification(notif.message_type) {
            self.play_sound(effect);
        }
        let dur = notif
            .duration_ms
            .unwrap_or(DEFAULT_NOTIFICATION_DURATION_MS);
        self.notify_visible_or_desktop(
            "crosspaste-core-notification",
            &notif.title,
            notif.message.as_deref(),
            notif.message_type,
            dur,
        );
    }

    fn drain_saved_notifications_mailbox(self: &Rc<Self>) {
        if self.stores.notifications.borrow_mut().drain_saved_mailbox()
            && let Some(mw) = self.main_window.borrow().as_ref().cloned()
        {
            mw.on_saved_notifications_updated();
        }
    }

    fn drain_devices_mailbox(self: &Rc<Self>) {
        let maybe_outcome = self.stores.devices.borrow_mut().drain_mailbox();
        if let Some(outcome) = maybe_outcome
            && let Some(mw) = self.main_window.borrow().as_ref().cloned()
        {
            mw.on_devices_updated(outcome);
        }
    }

    fn handle_lifecycle_state(self: &Rc<Self>, state: HostLifecycleState) {
        match state {
            HostLifecycleState::Idle | HostLifecycleState::Starting => {}
            HostLifecycleState::Running { .. } => {
                self.attach_host_subscriptions();
                if let Some(handle) = self.tray_handle.borrow().as_ref() {
                    handle.update_labels(self.build_tray_labels());
                }
                // First-launch onboarding: open Main Window once on brand-new installs.
                let is_first_launch = self
                    .lifecycle
                    .active_host()
                    .is_some_and(|h| h.is_first_launch());
                if is_first_launch
                    && !self.first_launch_completed.replace(true)
                    && let Some(mw) = self.main_window.borrow().as_ref().cloned()
                {
                    mw.set_first_launch_completed(true);
                    if !self.start_minimized {
                        mw.show_route(MainWindowRoute::Devices, MainWindowTrigger::User, None);
                    }
                }
                if !self.start_minimized || self.window.is_visible() {
                    self.attach_history();
                }
                self.start_periodic_update_checks();
                self.flush_pending_cli_trigger_if_ready();
            }
            HostLifecycleState::AlreadyRunning { running_pid } => {
                let message = match running_pid {
                    Some(pid) => format!(
                        "Another CrossPaste instance is already running (pid {pid}). Exiting."
                    ),
                    None => "Another CrossPaste instance is already running. Exiting.".into(),
                };
                warn!("{message}");
                eprintln!("{message}");
                self.quit_application();
            }
            HostLifecycleState::Failed(message) => {
                warn!(error = %message, "CrossPaste host failed to start");
                eprintln!("CrossPaste failed to start: {message}");
                self.show_toast(
                    &format!("Startup failed: {message}"),
                    None,
                    NotificationMessageType::Error,
                    5_000,
                );
                if !self.window.is_visible() {
                    self.quit_application();
                }
            }
            HostLifecycleState::Stopped => {}
        }
    }

    fn apply_settings_to_shell(self: &Rc<Self>, snapshot: SettingsSnapshot) {
        let effective_height = self
            .height_preview_override
            .get()
            .unwrap_or(snapshot.search_window_height);
        let height_changed =
            SearchWindowMetrics::from_height(effective_height) != self.metrics.get();
        let theme_changed = snapshot.theme_mode != self.theme_mode.get();
        let font_changed = *self.font_family.borrow() != snapshot.font;

        self.theme_mode.set(snapshot.theme_mode);
        *self.font_family.borrow_mut() = snapshot.font.clone();
        self.metrics
            .set(SearchWindowMetrics::from_height(effective_height));

        let show_tutorial = snapshot.show_tutorial && self.first_launch_completed.get();
        self.top_bar.set_tutorial_visible(show_tutorial);

        let show_panel_button = snapshot.show_paste_panel_button;
        let panel_button_size = snapshot.paste_panel_button_size;
        if let Some(mw) = self.main_window.borrow().as_ref().cloned() {
            mw.on_settings_updated(&snapshot);
        }
        if let Some(pp) = self.paste_panel.borrow().as_ref().cloned() {
            pp.apply_settings(show_panel_button, panel_button_size);
        }

        if height_changed || theme_changed || font_changed {
            self.reapply_theme_and_metrics_inner(theme_changed);
        }
        self.flush_pending_cli_trigger_if_ready();
    }

    fn dispatch_or_queue_cli_trigger(self: &Rc<Self>, trigger: GlobalHotkeyTrigger) {
        if action_requires_host_ready(trigger.action)
            && (self.lifecycle.active_host().is_none()
                || !self.stores.settings.borrow().has_initial_settings()
                || !self.stores.shortcuts.borrow().has_initial_shortcuts())
        {
            self.pending_cli_triggers.borrow_mut().push_back(trigger);
            return;
        }
        self.handle_global_hotkey(trigger);
    }

    fn flush_pending_cli_trigger_if_ready(self: &Rc<Self>) {
        if self.lifecycle.active_host().is_none()
            || !self.stores.settings.borrow().has_initial_settings()
            || !self.stores.shortcuts.borrow().has_initial_shortcuts()
        {
            return;
        }
        let queued: Vec<GlobalHotkeyTrigger> =
            self.pending_cli_triggers.borrow_mut().drain(..).collect();
        for trigger in queued {
            self.handle_global_hotkey(trigger);
        }
    }

    fn reapply_theme_and_metrics(self: &Rc<Self>) {
        self.reapply_theme_and_metrics_inner(true);
    }

    fn reapply_theme_and_metrics_inner(self: &Rc<Self>, notify_main_window: bool) {
        let palette = resolve_theme_palette(self.theme_mode.get(), self.is_system_dark.get());
        let metrics = self.metrics.get();
        let font = self.font_family.borrow().clone();
        self.palette.set(palette);
        self.css_provider
            .load_from_data(&build_search_window_css(&palette, metrics, &font));
        self.top_bar.update_palette(palette);
        self.card_strip.update_metrics(metrics);
        if let Some(bubble) = self.bubble_editor.borrow().as_ref() {
            bubble.update_palette(palette);
        }
        if let Some(pp) = self.paste_panel.borrow().as_ref().cloned() {
            pp.update_theme(palette);
        }
        if notify_main_window && let Some(mw) = self.main_window.borrow().as_ref().cloned() {
            mw.on_theme_updated(palette);
        }
        self.apply_window_size();
        self.reposition_bubble_editor();
        self.render_epoch
            .set(self.render_epoch.get().wrapping_add(1));
        if !self.store.borrow().items().is_empty() {
            self.render_history();
        }
    }

    fn apply_locale_to_shell(self: &Rc<Self>, snapshot: LocaleSnapshot) {
        self.render_epoch
            .set(self.render_epoch.get().wrapping_add(1));
        let is_rtl = snapshot.layout_direction == LayoutDirection::RightToLeft;
        let dir = if is_rtl {
            gtk4::TextDirection::Rtl
        } else {
            gtk4::TextDirection::Ltr
        };
        gtk4::Widget::set_default_direction(dir);
        self.top_bar.refresh_translations();
        self.card_strip.refresh_translations();
        self.refresh_empty_state();
        if let Some(handle) = self.tray_handle.borrow().as_ref() {
            handle.update_labels(self.build_tray_labels());
        }
        if let Some(mw) = self.main_window.borrow().as_ref().cloned() {
            mw.on_locale_updated();
        }
        if let Some(pp) = self.paste_panel.borrow().as_ref().cloned() {
            pp.update_locale(is_rtl);
        }
        if !self.store.borrow().items().is_empty() {
            self.render_history();
        }
    }

    fn handle_media_result(self: &Rc<Self>, media: MediaResult) {
        if !self.window_visible.get() {
            return;
        }
        let palette = self.palette.get();
        match media {
            MediaResult::CardImage {
                path,
                target_w,
                target_h,
                decoded,
            } => {
                {
                    let mut cache = self.media_cache.borrow_mut();
                    cache.insert_decoded_image(path.clone(), target_w, target_h, decoded);
                }
                if self.window_visible.get() {
                    let metrics = self.metrics.get();
                    if self.matches_current_card_image_target(metrics, target_w, target_h) {
                        let cache_ref = self.media_cache.borrow();
                        if let Some(cached) = cache_ref.get_image_exact(&path, target_w, target_h) {
                            self.card_strip
                                .apply_card_image(&path, cached, &cache_ref, palette);
                        }
                    }
                }
            }
            MediaResult::SourceIcon {
                path,
                request_size_px,
                decoded,
            } => {
                {
                    let mut cache = self.media_cache.borrow_mut();
                    cache.insert_decoded_source_icon(path.clone(), request_size_px, decoded);
                }
                if self.window_visible.get() {
                    let cache_ref = self.media_cache.borrow();
                    if let Some(icon) = cache_ref.get_source_icon(&path, request_size_px) {
                        self.card_strip.apply_source_icon(&path, &icon, palette);
                    }
                }
            }
            MediaResult::FileMeta { paste_id, meta } => {
                let video_thumb = meta.video_thumb_path.clone();
                let needs_slow_video_thumb = meta.is_single_video && video_thumb.is_none();
                let metrics = self.metrics.get();
                let (vthumb_w, vthumb_h) = self.compact_card_image_target_px(metrics);
                {
                    let mut cache = self.media_cache.borrow_mut();
                    cache.insert_file_meta(paste_id, meta.clone());
                    if let Some(thumb_path) = video_thumb.as_ref()
                        && cache.mark_image_in_flight(thumb_path, vthumb_w, vthumb_h)
                    {
                        self.media_worker.request(MediaRequest::CardImage {
                            path: thumb_path.clone(),
                            target_w: vthumb_w,
                            target_h: vthumb_h,
                            allow_animation: false,
                        });
                    } else if needs_slow_video_thumb {
                        let primary_path = self
                            .store
                            .borrow()
                            .items()
                            .iter()
                            .find(|c| c.id == paste_id)
                            .and_then(|c| c.primary_file_path.clone());
                        if let Some(video_path) = primary_path
                            && cache.mark_video_thumb_in_flight(paste_id)
                        {
                            self.media_worker.request(MediaRequest::VideoThumb {
                                paste_id,
                                video_path,
                            });
                        }
                    }
                }
                if self.window_visible.get() {
                    let cache_ref = self.media_cache.borrow();
                    let cached_video_thumb = video_thumb
                        .as_deref()
                        .and_then(|p| cache_ref.get_image(p, vthumb_w, vthumb_h));
                    self.card_strip
                        .apply_file_meta(paste_id, &meta, cached_video_thumb, palette);
                }
            }
            MediaResult::VideoThumb {
                paste_id,
                video_thumb_path,
            } => {
                let metrics = self.metrics.get();
                let (vthumb_w, vthumb_h) = self.compact_card_image_target_px(metrics);
                {
                    let mut cache = self.media_cache.borrow_mut();
                    cache.insert_video_thumb(paste_id, video_thumb_path.clone());
                    if let Some(thumb_path) = video_thumb_path.as_ref()
                        && cache.mark_image_in_flight(thumb_path, vthumb_w, vthumb_h)
                    {
                        self.media_worker.request(MediaRequest::CardImage {
                            path: thumb_path.clone(),
                            target_w: vthumb_w,
                            target_h: vthumb_h,
                            allow_animation: false,
                        });
                    }
                }
                if self.window_visible.get() {
                    let cache_ref = self.media_cache.borrow();
                    if let Some(meta) = cache_ref.get_file_meta(paste_id) {
                        let cached_video_thumb = video_thumb_path
                            .as_deref()
                            .and_then(|p| cache_ref.get_image(p, vthumb_w, vthumb_h));
                        self.card_strip.apply_file_meta(
                            paste_id,
                            meta,
                            cached_video_thumb,
                            palette,
                        );
                    }
                }
            }
        }
    }

    fn card_image_target_px(&self, logical_w: i32, logical_h: i32) -> (u32, u32) {
        let scale = self.window.scale_factor().clamp(1, 3) as u32;
        (
            (logical_w.max(1) as u32).saturating_mul(scale),
            (logical_h.max(1) as u32).saturating_mul(scale),
        )
    }

    fn compact_card_image_target_px(&self, metrics: SearchWindowMetrics) -> (u32, u32) {
        self.card_image_target_px(
            metrics.card_size,
            (metrics.card_content_height - 60).max(64),
        )
    }

    fn card_image_target_for_kind(
        &self,
        metrics: SearchWindowMetrics,
        kind: PasteKind,
    ) -> (u32, u32) {
        if kind == PasteKind::Url {
            self.compact_card_image_target_px(metrics)
        } else {
            self.card_image_target_px(metrics.card_size, metrics.card_content_height)
        }
    }

    fn matches_current_card_image_target(
        &self,
        metrics: SearchWindowMetrics,
        target_w: u32,
        target_h: u32,
    ) -> bool {
        let full = self.card_image_target_px(metrics.card_size, metrics.card_content_height);
        let compact = self.compact_card_image_target_px(metrics);
        (target_w, target_h) == full || (target_w, target_h) == compact
    }

    /// Re-applies already-cached exact-target textures to visible cards after a display scale
    /// change (e.g. moving 2× → 1× → 2× where the 2× texture is already cached).
    fn apply_cached_card_images_for_range(&self, start: usize, end: usize) {
        let items = self.store.borrow().items().to_vec();
        if items.is_empty() {
            return;
        }
        let metrics = self.metrics.get();
        let palette = self.palette.get();
        let win_start = start.min(items.len());
        let win_end = end.min(items.len());
        let compact_target = self.compact_card_image_target_px(metrics);
        let cache_ref = self.media_cache.borrow();
        for item in &items[win_start..win_end] {
            if let Some(path) = item.thumbnail_path.as_deref() {
                let (target_w, target_h) = self.card_image_target_for_kind(metrics, item.kind);
                if let Some(cached) = cache_ref.get_image_exact(path, target_w, target_h) {
                    self.card_strip
                        .apply_card_image(path, cached, &cache_ref, palette);
                }
            }
            if item.kind == PasteKind::File
                && let Some(meta) = cache_ref.get_file_meta(item.id)
                && let Some(vthumb) = meta.video_thumb_path.as_deref()
                && let Some(cached) =
                    cache_ref.get_image_exact(vthumb, compact_target.0, compact_target.1)
            {
                self.card_strip
                    .apply_card_image(vthumb, cached, &cache_ref, palette);
            }
        }
    }

    fn source_icon_request_px(&self, metrics: SearchWindowMetrics) -> u32 {
        let scale_factor = self.window.scale_factor().max(1) as u32;
        side_card_request_size(
            (metrics.card_title_height.max(1) as u32).saturating_mul(scale_factor),
        )
    }

    /// Updates active media sets strictly for cards inside the expanded viewport window
    /// `[start, end)` so off-screen textures and surfaces are eligible for byte-budgeted LRU
    /// eviction, while queuing off-thread decodes for newly entering cards.
    fn prefetch_media_for_range(&self, start: usize, end: usize) {
        let items = self.store.borrow().items().to_vec();
        if items.is_empty() {
            let mut cache = self.media_cache.borrow_mut();
            cache.set_active_image_keys(HashSet::new());
            cache.set_active_source_icons(HashSet::new(), HashSet::new());
            return;
        }
        let metrics = self.metrics.get();
        let source_icon_request_px = self.source_icon_request_px(metrics);
        let compact_target = self.compact_card_image_target_px(metrics);
        let win_start = start.min(items.len());
        let win_end = end.min(items.len());
        let (mounted_start, mounted_end) = self.card_strip.mounted_range();
        let mounted_start = mounted_start.min(items.len());
        let mounted_end = mounted_end.min(items.len());

        let mut active_image_keys = HashSet::new();
        let mut active_source_icon_keys = HashSet::new();
        let mut active_source_icon_paths = HashSet::new();

        let mut cache = self.media_cache.borrow_mut();
        for (offset, item) in items[win_start..win_end].iter().enumerate() {
            let idx = win_start + offset;
            let is_mounted = idx >= mounted_start && idx < mounted_end;
            if let Some(path) = item.thumbnail_path.as_deref() {
                let (target_w, target_h) = self.card_image_target_for_kind(metrics, item.kind);
                if is_mounted {
                    active_image_keys.insert((path.to_owned(), target_w, target_h));
                }
                if cache.mark_image_in_flight(path, target_w, target_h) {
                    let allow_anim = item.kind == PasteKind::Image;
                    self.media_worker.request(MediaRequest::CardImage {
                        path: path.to_owned(),
                        target_w,
                        target_h,
                        allow_animation: allow_anim,
                    });
                }
            }
            if let Some(icon_path) = item.source_icon_path.as_deref() {
                active_source_icon_keys.insert((icon_path.to_owned(), source_icon_request_px));
                active_source_icon_paths.insert(icon_path.to_owned());
                if cache.mark_source_icon_in_flight(icon_path, source_icon_request_px) {
                    self.media_worker.request(MediaRequest::SourceIcon {
                        path: icon_path.to_owned(),
                        request_size_px: source_icon_request_px,
                    });
                }
            }
            if item.kind == PasteKind::File {
                if let Some(file_path) = item.primary_file_path.as_deref()
                    && cache.mark_file_meta_in_flight(item.id)
                {
                    self.media_worker.request(MediaRequest::FileMeta {
                        paste_id: item.id,
                        primary_path: file_path.to_owned(),
                        file_count: item.file_count.unwrap_or(1),
                    });
                }
                if let Some(meta) = cache.get_file_meta(item.id) {
                    if let Some(vthumb) = meta.video_thumb_path.as_deref() {
                        let vthumb_owned = vthumb.to_owned();
                        if is_mounted {
                            active_image_keys.insert((
                                vthumb_owned.clone(),
                                compact_target.0,
                                compact_target.1,
                            ));
                        }
                        if cache.mark_image_in_flight(
                            &vthumb_owned,
                            compact_target.0,
                            compact_target.1,
                        ) {
                            self.media_worker.request(MediaRequest::CardImage {
                                path: vthumb_owned,
                                target_w: compact_target.0,
                                target_h: compact_target.1,
                                allow_animation: false,
                            });
                        }
                    } else if meta.is_single_video
                        && let Some(file_path) = item.primary_file_path.as_deref()
                        && cache.mark_video_thumb_in_flight(item.id)
                    {
                        self.media_worker.request(MediaRequest::VideoThumb {
                            paste_id: item.id,
                            video_path: file_path.to_owned(),
                        });
                    }
                }
            }
        }
        cache.set_active_image_keys(active_image_keys);
        cache.set_active_source_icons(active_source_icon_keys, active_source_icon_paths);
    }

    // ========================================================================
    // Rendering Horizontal Card Strip
    // ========================================================================

    fn format_single_relative_time(&self, created_at_ms: i64) -> Option<String> {
        let timestamps = [created_at_ms];
        if let Some(host) = self.lifecycle.active_host() {
            host.format_relative_times(&timestamps)
                .into_iter()
                .next()
                .map(|rt| rt.label)
        } else {
            crosspaste_ui_core::format_relative_times_now(&timestamps)
                .into_iter()
                .next()
                .map(|rt| rt.label)
        }
    }

    fn build_virtual_card_builder(self: &Rc<Self>, card_callbacks: CardCallbacks) -> CardBuilderFn {
        let shell_weak = Rc::downgrade(self);
        Rc::new(move |index, card| {
            let Some(shell) = shell_weak.upgrade() else {
                let metrics = SearchWindowMetrics::default();
                let palette = crosspaste_ui_core::theme_palette(false);
                let ctx = CardRenderContext {
                    card,
                    index,
                    is_selected: false,
                    show_top9: false,
                    window_visible: Rc::new(Cell::new(false)),
                    metrics,
                    palette,
                    relative_time_text: None,
                    sync_progress: None,
                    cached_image: None,
                    cached_source_icon: None,
                    cached_file_meta: None,
                    cached_video_thumb: None,
                    callbacks: &card_callbacks,
                };
                return build_paste_card(&ctx);
            };
            let metrics = shell.metrics.get();
            let palette = shell.palette.get();
            let show_top9 = shell.ctrl_held.get();
            let source_icon_request_px = shell.source_icon_request_px(metrics);
            let relative_time = shell.format_single_relative_time(card.created_at_ms);

            let (is_selected, sync_progress) = {
                let store_ref = shell.store.borrow();
                (
                    store_ref.selected_ids().contains(&card.id),
                    store_ref.sync_progress_map().get(&card.id).copied(),
                )
            };
            let (card_img_w, card_img_h) = shell.card_image_target_for_kind(metrics, card.kind);
            let (vthumb_w, vthumb_h) = shell.compact_card_image_target_px(metrics);
            let cache_ref = shell.media_cache.borrow();
            let cached_image = card
                .thumbnail_path
                .as_deref()
                .and_then(|p| cache_ref.get_image(p, card_img_w, card_img_h));
            let cached_source_icon = card
                .source_icon_path
                .as_deref()
                .and_then(|p| cache_ref.get_source_icon(p, source_icon_request_px));
            let cached_file_meta = cache_ref.get_file_meta(card.id);
            let cached_video_thumb = cached_file_meta
                .and_then(|m| m.video_thumb_path.as_deref())
                .and_then(|p| cache_ref.get_image(p, vthumb_w, vthumb_h));
            let ctx = CardRenderContext {
                card,
                index,
                is_selected,
                show_top9,
                window_visible: shell.window_visible.clone(),
                metrics,
                palette,
                relative_time_text: relative_time.as_deref(),
                sync_progress,
                cached_image,
                cached_source_icon: cached_source_icon.as_ref(),
                cached_file_meta,
                cached_video_thumb,
                callbacks: &card_callbacks,
            };
            build_paste_card(&ctx)
        })
    }

    fn render_history(self: &Rc<Self>) {
        if !self.window_visible.get() {
            return;
        }
        let items = self.store.borrow().items().to_vec();
        let selected_ids = self.store.borrow().selected_ids().to_vec();
        let has_more = self.store.borrow().has_more();
        let show_top9 = self.ctrl_held.get();

        let can_append =
            self.render_epoch.get() == self.last_render_epoch.get() && !items.is_empty();
        let append_from = if can_append {
            self.card_strip.can_append_prefix(&items)
        } else {
            None
        };

        if append_from.is_none() {
            self.card_strip.capture_scroll_anchor_if_scrolled();
        }

        let (prefetch_start, prefetch_end) = self.card_strip.current_prefetch_range(items.len());
        self.prefetch_media_for_range(prefetch_start, prefetch_end);

        let card_callbacks = self.build_card_callbacks();
        let card_builder = self.build_virtual_card_builder(card_callbacks.clone());

        self.card_strip
            .set_trailing_loading(has_more && !items.is_empty());
        if let Some(existing_len) = append_from {
            let extra_items = items[existing_len..].to_vec();
            self.card_strip
                .append_virtual_items(extra_items, card_builder, card_callbacks);
            self.card_strip.sync_selection(&selected_ids, None);
            self.card_strip.set_top9_visible(show_top9);
        } else {
            self.last_render_epoch.set(self.render_epoch.get());
            self.card_strip
                .set_virtual_items(items, card_builder, card_callbacks);
        }
        self.refresh_empty_state();
    }

    fn build_card_callbacks(self: &Rc<Self>) -> CardCallbacks {
        let shell_press = self.clone();
        let shell_dbl = self.clone();
        let shell_copy = self.clone();
        let shell_cut = self.clone();
        let shell_edit = self.clone();
        let shell_open = self.clone();
        let shell_del = self.clone();
        let shell_ren = self.clone();
        let shell_edit_ended = self.clone();
        let shell_ptag = self.clone();
        let shell_sync = self.clone();
        let shell_ocr = self.clone();
        let shell_run_plugin = self.clone();
        let shell_gplugins = self.clone();
        let shell_gdetail = self.clone();
        let shell_gptags = self.clone();
        let shell_atags = self.clone();
        let shell_devs = self.clone();
        let shell_tr = self.clone();
        let shell_tra = self.clone();

        CardCallbacks {
            on_press: Rc::new(move |paste_id, shift| {
                // Move GTK focus onto the card strip so pressing Enter immediately pastes the
                // clicked card instead of remaining trapped inside the search entry.
                shell_press.set_focus_zone(FocusZone::PasteList, false);
                let changed = shell_press
                    .store
                    .borrow_mut()
                    .click_select_id(paste_id, shift);
                if changed {
                    let selected = shell_press.store.borrow().selected_ids().to_vec();
                    shell_press.card_strip.sync_selection(&selected, None);
                }
            }),
            on_double_tap: Rc::new(move |paste_id, shift| {
                if !shift {
                    let validated = shell_dbl.store.borrow().paste_id_for_action(paste_id);
                    if let Some(valid_id) = validated {
                        shell_dbl.store.borrow_mut().select_id(valid_id);
                        shell_dbl.trigger_paste_ids(vec![valid_id], PasteWriteMode::Default);
                    }
                }
            }),
            on_copy: Rc::new(move |paste_id| {
                if let Some(valid_id) = shell_copy.store.borrow().paste_id_for_action(paste_id) {
                    shell_copy.spawn_copy_only(valid_id);
                }
            }),
            on_cut: Rc::new(move |paste_id| {
                shell_cut.spawn_cut_paste(paste_id);
            }),
            on_edit: Rc::new(move |paste_id| {
                shell_edit.handle_edit_or_open(paste_id, true);
            }),
            on_open: Rc::new(move |paste_id| {
                shell_open.handle_edit_or_open(paste_id, false);
            }),
            on_extract_text: Rc::new(move |paste_id| {
                shell_ocr.spawn_extract_text(paste_id);
            }),
            on_run_plugin: Rc::new(move |directory_path, paste_id, action_id| {
                shell_run_plugin.spawn_run_plugin(directory_path, paste_id, action_id);
            }),
            on_delete: Rc::new(move |paste_id| {
                shell_del.spawn_delete_paste(paste_id);
            }),
            on_rename_title: Rc::new(move |paste_id, title| {
                shell_ren.spawn_update_paste_title(paste_id, title);
            }),
            on_title_edit_ended: Rc::new(move || {
                shell_edit_ended.card_strip.schedule_virtual_window_sync();
            }),
            on_toggle_paste_tag: Rc::new(move |paste_id, tag_id| {
                shell_ptag.spawn_toggle_paste_tag(paste_id, tag_id);
            }),
            on_sync_to_device: Rc::new(move |paste_id, device_id| {
                shell_sync.spawn_sync_paste_to_device(paste_id, device_id);
            }),
            get_paste_detail: Rc::new(move |paste_id| {
                shell_gdetail
                    .lifecycle
                    .active_host()
                    .and_then(|h| h.get_paste_detail(paste_id).ok())
            }),
            get_paste_tags: Rc::new(move |paste_id| {
                shell_gptags
                    .lifecycle
                    .active_host()
                    .and_then(|h| h.get_paste_tags(paste_id).ok())
                    .unwrap_or_default()
            }),
            get_all_tags: Rc::new(move || shell_atags.tags.borrow().clone()),
            get_connected_devices: Rc::new(move || {
                shell_devs
                    .lifecycle
                    .active_host()
                    .and_then(|h| h.list_connected_devices().ok())
                    .unwrap_or_default()
            }),
            get_runnable_plugins: Rc::new(move |kind| {
                shell_gplugins.runnable_plugins_for_kind(kind)
            }),
            translate: Rc::new(move |key| shell_tr.translate(key)),
            translate_arg: Rc::new(move |key, arg_name, arg_val| {
                shell_tra.translate_with_arg(key, arg_name, arg_val)
            }),
        }
    }

    fn refresh_empty_state(&self) {
        let store = self.store.borrow();
        let is_empty = store.items().is_empty();
        if !is_empty {
            self.card_strip.set_empty_state(false, "", false);
            return;
        }
        let has_active_filters = !store.search_text().trim().is_empty()
            || !store.pending_search_text().trim().is_empty()
            || store.kind_filter().is_some()
            || store.tag_filter().is_some();
        let (msg, show_clear) = if let Some(err) = store.error_message() {
            (err.to_owned(), false)
        } else if store.is_loading() {
            (self.translate("loading"), false)
        } else if has_active_filters {
            (self.translate("no_matching_items"), true)
        } else {
            (self.translate("no_pasteboard_activity_detected_yet"), false)
        };
        self.card_strip.set_empty_state(true, &msg, show_clear);
    }

    fn clear_all_search_filters(self: &Rc<Self>) {
        self.top_bar.reset_composing();
        self.top_bar.set_search_text_silently("");
        self.top_bar.set_active_kind(None);
        let tags = self.tags.borrow().clone();
        self.top_bar.set_tags(tags, None);
        self.card_strip.clear_scroll_anchor();
        {
            let mut store = self.store.borrow_mut();
            store.set_search_text(String::new());
            store.set_kind_filter(None);
            store.set_tag_filter(None);
        }
        self.card_strip.scroll_to_start();
        self.refresh_empty_state();
    }

    fn is_card_title_editing(&self) -> bool {
        // In GTK4, focusing a `GtkEntry` places keyboard focus on its internal `GtkText` child,
        // while `cp-card-title-entry` sits on the parent `GtkEntry`. Walk up the ancestor chain.
        let mut current = gtk4::prelude::GtkWindowExt::focus(&self.window);
        while let Some(widget) = current {
            if widget.has_css_class("cp-card-title-entry") {
                return true;
            }
            current = widget.parent();
        }
        false
    }
}

fn lookup_platform_data_string(data: Option<&glib::Variant>, key: &str) -> Option<String> {
    let dict = glib::VariantDict::new(data);
    dict.lookup::<String>(key)
        .ok()
        .flatten()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn extract_activation_token_from_sources(
    platform_data: Option<&glib::Variant>,
    env_xdg_activation_token: Option<&str>,
    env_desktop_startup_id: Option<&str>,
) -> Option<String> {
    // Prefer modern Wayland `XDG_ACTIVATION_TOKEN` / `activation-token` over legacy X11
    // `DESKTOP_STARTUP_ID` / `desktop-startup-id` so GTK 4.8's platform_data startup ID never
    // shadows a Wayland activation token delivered via `SEND_ENVIRONMENT`.
    lookup_platform_data_string(platform_data, "activation-token")
        .or_else(|| {
            env_xdg_activation_token
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })
        .or_else(|| lookup_platform_data_string(platform_data, "desktop-startup-id"))
        .or_else(|| {
            env_desktop_startup_id
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })
}

fn extract_activation_token(cmd_line: &gio::ApplicationCommandLine) -> Option<String> {
    let platform_data = cmd_line.platform_data();
    let env_xdg = cmd_line.getenv("XDG_ACTIVATION_TOKEN");
    let env_startup = cmd_line.getenv("DESKTOP_STARTUP_ID");
    extract_activation_token_from_sources(
        platform_data.as_ref(),
        env_xdg.as_deref(),
        env_startup.as_deref(),
    )
}

fn detect_gtk_dark_preference() -> bool {
    gtk4::Settings::default()
        .map(|s| {
            s.is_gtk_application_prefer_dark_theme()
                || s.gtk_theme_name()
                    .is_some_and(|n| n.to_ascii_lowercase().contains("dark"))
        })
        .unwrap_or(false)
}

fn active_monitor_geometry(display_server: DisplayServer) -> MonitorGeometry {
    let pointer = if display_server == DisplayServer::X11 {
        x11_window::query_x11_pointer_position()
    } else {
        None
    };

    let mut monitors_list = Vec::new();
    if let Some(display) = gdk::Display::default() {
        let monitors = display.monitors();
        for idx in 0..monitors.n_items() {
            if let Some(mon) = monitors
                .item(idx)
                .and_then(|obj| obj.downcast::<gdk::Monitor>().ok())
            {
                let g = mon.geometry();
                if g.width() <= 0 || g.height() <= 0 {
                    continue;
                }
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

    select_active_monitor(&monitors_list, pointer)
}

fn gdk_key_to_digit_1_9(key: gdk::Key) -> Option<u8> {
    match key {
        gdk::Key::_1 | gdk::Key::KP_1 => Some(1),
        gdk::Key::_2 | gdk::Key::KP_2 => Some(2),
        gdk::Key::_3 | gdk::Key::KP_3 => Some(3),
        gdk::Key::_4 | gdk::Key::KP_4 => Some(4),
        gdk::Key::_5 | gdk::Key::KP_5 => Some(5),
        gdk::Key::_6 | gdk::Key::KP_6 => Some(6),
        gdk::Key::_7 | gdk::Key::KP_7 => Some(7),
        gdk::Key::_8 | gdk::Key::KP_8 => Some(8),
        gdk::Key::_9 | gdk::Key::KP_9 => Some(9),
        _ => None,
    }
}

fn gdk_key_to_logical(key: gdk::Key) -> LogicalKey {
    if let Some(d) = gdk_key_to_digit_1_9(key) {
        return LogicalKey::Digit(d);
    }
    match key {
        gdk::Key::Tab | gdk::Key::ISO_Left_Tab => LogicalKey::Tab,
        gdk::Key::Up | gdk::Key::KP_Up => LogicalKey::Up,
        gdk::Key::Down | gdk::Key::KP_Down => LogicalKey::Down,
        gdk::Key::Left | gdk::Key::KP_Left => LogicalKey::Left,
        gdk::Key::Right | gdk::Key::KP_Right => LogicalKey::Right,
        gdk::Key::Return | gdk::Key::KP_Enter => LogicalKey::Enter,
        gdk::Key::space | gdk::Key::KP_Space => LogicalKey::Space,
        gdk::Key::Escape => LogicalKey::Escape,
        _ => key
            .to_unicode()
            .map(LogicalKey::Char)
            .unwrap_or(LogicalKey::Other),
    }
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;

    use super::*;

    #[test]
    fn sanitize_for_gtk_label_replaces_embedded_nuls_and_borrows_clean_text() {
        let clean = sanitize_for_gtk_label("hello world");
        assert!(matches!(clean, Cow::Borrowed("hello world")));

        let with_nul = sanitize_for_gtk_label("abc\0def\0");
        assert_eq!(with_nul.as_ref(), "abc\u{FFFD}def\u{FFFD}");
        assert!(!with_nul.contains('\0'));
    }

    #[test]
    fn sanitize_bounded_gtk_label_truncates_utf8_and_replaces_nuls() {
        use crate::ui::search::paste_card::sanitize_bounded_gtk_label;

        let clean = sanitize_bounded_gtk_label("hello", 10);
        assert!(matches!(clean, Cow::Borrowed("hello")));

        let exact = sanitize_bounded_gtk_label("你好世界", 4);
        assert!(matches!(exact, Cow::Borrowed("你好世界")));

        let trunc = sanitize_bounded_gtk_label("你好世界!", 4);
        assert_eq!(trunc.as_ref(), "你好世界…");

        let nul_and_trunc = sanitize_bounded_gtk_label("a\0b\0cdef", 4);
        assert_eq!(nul_and_trunc.as_ref(), "a\u{FFFD}b\u{FFFD}…");
        assert!(!nul_and_trunc.contains('\0'));

        let nul_within_limit = sanitize_bounded_gtk_label("a\0b", 10);
        assert_eq!(nul_within_limit.as_ref(), "a\u{FFFD}b");
    }

    #[test]
    #[ignore = "requires live GTK4 display (run under Xvfb)"]
    fn xvfb_gtk4_menus_css_and_submenus() {
        use crosspaste_ui_core::theme_palette;

        use crate::ui::search::paste_card::ContextMenuCoordinator;

        gtk4::init().expect("GTK4 should initialize under Xvfb");

        // 1. Validate light & dark CSS parse cleanly with zero GTK4 CSS errors.
        for is_dark in [false, true] {
            let css = build_search_window_css(
                &theme_palette(is_dark),
                SearchWindowMetrics::default(),
                "Inter",
            );
            let errors = Rc::new(RefCell::new(Vec::<String>::new()));
            let errors_cb = errors.clone();
            let provider = gtk4::CssProvider::new();
            provider.connect_parsing_error(move |_, section, err| {
                errors_cb
                    .borrow_mut()
                    .push(format!("{}: {}", section.to_str(), err.message()));
            });
            provider.load_from_data(&css);
            assert!(
                errors.borrow().is_empty(),
                "GTK4 CSS parse errors (is_dark={is_dark}): {:?}",
                errors.borrow()
            );
        }

        // 2. Validate cascading submenu coordinator transitions and idempotent teardown.
        let win = gtk4::Window::new();
        let root_box = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        win.set_child(Some(&root_box));

        let coord = Rc::new(ContextMenuCoordinator::new());
        let make_sub = |label: &str| {
            let trigger = gtk4::Button::with_label(label);
            let sub = gtk4::Popover::new();
            sub.set_has_arrow(false);
            sub.set_autohide(false);
            sub.set_parent(&trigger);
            root_box.append(&trigger);
            let idx = coord.register_submenu(trigger.clone(), sub.clone());
            (idx, trigger, sub)
        };

        let (idx_tags, tags_btn, tags_pop) = make_sub("Tags");
        let (idx_sync, sync_btn, sync_pop) = make_sub("Sync to");

        // Initial hover opens immediately when no submenu is active.
        coord.hover_enter_submenu(idx_tags);
        assert_eq!(coord.active_index.get(), Some(idx_tags));
        assert_eq!(coord.pending_target.get(), None);
        assert!(tags_btn.has_css_class("cp-submenu-open"));
        assert!(!sync_btn.has_css_class("cp-submenu-open"));

        // Diagonal hover across a sibling submenu row keeps Tags open during the grace window,
        // and entering the Tags submenu surface cancels the pending switch.
        coord.hover_leave_submenu(idx_tags);
        coord.hover_enter_submenu(idx_sync);
        assert_eq!(coord.active_index.get(), Some(idx_tags));
        assert_eq!(coord.pending_target.get(), Some(Some(idx_sync)));
        assert!(tags_btn.has_css_class("cp-submenu-open"));
        assert!(!sync_btn.has_css_class("cp-submenu-open"));

        coord.hover_leave_submenu(idx_sync);
        assert_eq!(coord.pending_target.get(), Some(None));
        coord.hover_enter_submenu_surface(idx_tags);
        assert_eq!(coord.active_index.get(), Some(idx_tags));
        assert_eq!(coord.pending_target.get(), None);

        // Hovering a non-submenu row also preserves the grace window rather than closing immediately.
        coord.hover_enter_non_submenu();
        assert_eq!(coord.active_index.get(), Some(idx_tags));
        assert_eq!(coord.pending_target.get(), Some(None));
        coord.hover_enter_submenu_surface(idx_tags);
        assert_eq!(coord.pending_target.get(), None);

        // Immediate open (click / keyboard / timer fire) switches directly.
        coord.open_submenu(idx_sync);
        assert_eq!(coord.active_index.get(), Some(idx_sync));
        assert!(!tags_btn.has_css_class("cp-submenu-open"));
        assert!(sync_btn.has_css_class("cp-submenu-open"));

        coord.close_active_submenu();
        assert_eq!(coord.active_index.get(), None);
        assert!(!sync_btn.has_css_class("cp-submenu-open"));

        coord.dispose();
        coord.dispose();
        assert!(tags_pop.parent().is_none());
        assert!(sync_pop.parent().is_none());

        // 3. Validate flush full-height cropped source icon canvas geometry inside GTK4 header.
        crate::ui::search::paste_card::assert_xvfb_source_icon_canvas_layout();

        // 4. Validate scaled, translucent, static clipboard card drag preview paintable.
        crate::ui::search::paste_card::assert_xvfb_card_drag_preview_paintable();

        // 5. Validate Search Window layout geometry: 64px top bar, exact card_size square cards,
        //    16px bottom padding, bottom-docked overlay scrollbar, and 48px ToStart bottom offset.
        crate::ui::search::card_strip::assert_xvfb_search_window_layout_and_scrollbar();

        // 6. Validate GTK4 focus-loss dismissal signals and popover guard on a live Xvfb display.
        assert_xvfb_search_window_focus_loss_and_popover_guard();

        // 7. Validate Main Window settings counter drafting/drop safety and in-place refreshes
        //    on the same GTK4 initialization thread.
        crate::ui::main_window::widgets::tests::assert_xvfb_setting_counter_control_behavior();
        crate::ui::main_window::tests::assert_xvfb_main_window_in_place_updates();

        // 8. Validate `glib::idle_add_once` defers synchronous initial-snapshot callbacks without
        //    re-entering `RefCell::borrow_mut()` on the GTK/GLib main thread.
        assert_xvfb_glib_idle_add_once_defers_sync_plugins_attach_drain();
    }

    fn assert_xvfb_search_window_focus_loss_and_popover_guard() {
        let pump = |ms: u64| {
            let ctx = glib::MainContext::default();
            let deadline = Instant::now() + Duration::from_millis(ms);
            while Instant::now() < deadline {
                while ctx.pending() {
                    ctx.iteration(false);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            while ctx.pending() {
                ctx.iteration(false);
            }
        };

        let search_win = gtk4::Window::builder()
            .title("CrossPaste Focus Test Search")
            .default_width(320)
            .default_height(160)
            .build();
        let anchor_btn = gtk4::Button::with_label("Filter");
        let popover = gtk4::Popover::new();
        popover.set_autohide(true);
        popover.set_parent(&anchor_btn);
        popover.set_child(Some(&gtk4::Label::new(Some("Option"))));
        search_win.set_child(Some(&anchor_btn));

        let ignore_focus_loss = Rc::new(Cell::new(true));
        let dismissed = Rc::new(Cell::new(false));
        {
            let ignore = ignore_focus_loss.clone();
            let dismissed_cb = dismissed.clone();
            let pop_weak = popover.downgrade();
            search_win.connect_is_active_notify(move |w| {
                if w.is_active() {
                    ignore.set(false);
                    return;
                }
                if ignore.get() {
                    return;
                }
                let w_weak = w.downgrade();
                let ignore_idle = ignore.clone();
                let dismissed_idle = dismissed_cb.clone();
                let pop_idle = pop_weak.clone();
                glib::idle_add_local_once(move || {
                    let Some(win) = w_weak.upgrade() else {
                        return;
                    };
                    let ctx = SearchFocusLossContext {
                        session_matches: true,
                        window_visible: win.is_visible(),
                        window_is_active: win.is_active(),
                        ignore_focus_loss: ignore_idle.get(),
                        is_height_preview: false,
                        keep_alive_when_hidden: true,
                        has_detail_dialog: false,
                        has_bubble_editor: false,
                        has_open_popover: pop_idle.upgrade().is_some_and(|p| p.is_visible()),
                        is_card_drag_active: false,
                        is_tag_drag_active: false,
                    };
                    if should_dismiss_search_window_on_focus_loss(ctx) {
                        dismissed_idle.set(true);
                        win.set_visible(false);
                    }
                });
            });
        }

        search_win.present();
        pump(150);

        // Opening a child popover inside the Search Window must never trigger focus-loss dismiss.
        popover.popup();
        pump(100);
        assert!(popover.is_visible(), "popover should be visible");
        assert!(
            !dismissed.get() && search_win.is_visible(),
            "opening a child popover must not dismiss the Search Window"
        );
        popover.popdown();
        pump(100);
        assert!(!popover.is_visible(), "popover should close cleanly");

        // Under bare Xvfb (without a WM), verify the external-window activation path if the
        // display granted initial activation; otherwise ensure the window stayed visible.
        if !ignore_focus_loss.get() {
            let other_win = gtk4::Window::builder()
                .title("External Browser")
                .default_width(320)
                .default_height(160)
                .build();
            other_win.present();
            pump(150);
            if !search_win.is_active() {
                assert!(
                    dismissed.get() && !search_win.is_visible(),
                    "losing active focus to another window must auto-hide the Search Window"
                );
            }
            other_win.close();
        }

        popover.unparent();
        search_win.close();
        pump(50);
    }

    #[test]
    fn extracts_activation_token_with_xdg_precedence_over_legacy_startup_id() {
        let dict = glib::VariantDict::new(None);
        dict.insert("desktop-startup-id", "startup-123");
        let variant = dict.end();
        assert_eq!(
            extract_activation_token_from_sources(Some(&variant), None, None),
            Some("startup-123".to_owned())
        );

        // Wayland `XDG_ACTIVATION_TOKEN` from SEND_ENVIRONMENT takes precedence over legacy
        // `desktop-startup-id` in platform_data.
        assert_eq!(
            extract_activation_token_from_sources(Some(&variant), Some("wl-env-789"), None),
            Some("wl-env-789".to_owned())
        );

        let dict2 = glib::VariantDict::new(None);
        dict2.insert("activation-token", "xdg-token-456");
        dict2.insert("desktop-startup-id", "fallback-789");
        let variant2 = dict2.end();
        assert_eq!(
            extract_activation_token_from_sources(Some(&variant2), Some("wl-env-789"), None),
            Some("xdg-token-456".to_owned())
        );

        assert_eq!(
            extract_activation_token_from_sources(None, None, Some("legacy-env-000")),
            Some("legacy-env-000".to_owned())
        );
        assert_eq!(
            extract_activation_token_from_sources(None, None, None),
            None
        );
    }

    #[test]
    fn focus_loss_dismiss_policy_enforces_all_guards() {
        let base = SearchFocusLossContext {
            session_matches: true,
            window_visible: true,
            window_is_active: false,
            ignore_focus_loss: false,
            is_height_preview: false,
            keep_alive_when_hidden: true,
            has_detail_dialog: false,
            has_bubble_editor: false,
            has_open_popover: false,
            is_card_drag_active: false,
            is_tag_drag_active: false,
        };
        assert!(should_dismiss_search_window_on_focus_loss(base));

        // Each guard independently suppresses auto-hide.
        assert!(!should_dismiss_search_window_on_focus_loss(
            SearchFocusLossContext {
                session_matches: false,
                ..base
            }
        ));
        assert!(!should_dismiss_search_window_on_focus_loss(
            SearchFocusLossContext {
                window_visible: false,
                ..base
            }
        ));
        assert!(!should_dismiss_search_window_on_focus_loss(
            SearchFocusLossContext {
                window_is_active: true,
                ..base
            }
        ));
        assert!(!should_dismiss_search_window_on_focus_loss(
            SearchFocusLossContext {
                ignore_focus_loss: true,
                ..base
            }
        ));
        assert!(!should_dismiss_search_window_on_focus_loss(
            SearchFocusLossContext {
                is_height_preview: true,
                ..base
            }
        ));
        assert!(!should_dismiss_search_window_on_focus_loss(
            SearchFocusLossContext {
                keep_alive_when_hidden: false,
                ..base
            }
        ));
        assert!(!should_dismiss_search_window_on_focus_loss(
            SearchFocusLossContext {
                has_detail_dialog: true,
                ..base
            }
        ));
        assert!(!should_dismiss_search_window_on_focus_loss(
            SearchFocusLossContext {
                has_bubble_editor: true,
                ..base
            }
        ));
        assert!(!should_dismiss_search_window_on_focus_loss(
            SearchFocusLossContext {
                has_open_popover: true,
                ..base
            }
        ));
        assert!(!should_dismiss_search_window_on_focus_loss(
            SearchFocusLossContext {
                is_card_drag_active: true,
                ..base
            }
        ));
        assert!(!should_dismiss_search_window_on_focus_loss(
            SearchFocusLossContext {
                is_tag_drag_active: true,
                ..base
            }
        ));
    }

    #[test]
    fn tray_toggle_suppression_prevents_immediate_reopen_after_blur_hide() {
        let hidden_at = Instant::now();
        assert!(!should_suppress_tray_toggle_after_focus_loss(
            None, hidden_at
        ));
        assert!(should_suppress_tray_toggle_after_focus_loss(
            Some(hidden_at),
            hidden_at + Duration::from_millis(50),
        ));
        assert!(should_suppress_tray_toggle_after_focus_loss(
            Some(hidden_at),
            hidden_at + Duration::from_millis(TRAY_TOGGLE_SUPPRESS_AFTER_BLUR_MS),
        ));
        assert!(!should_suppress_tray_toggle_after_focus_loss(
            Some(hidden_at),
            hidden_at + Duration::from_millis(TRAY_TOGGLE_SUPPRESS_AFTER_BLUR_MS + 1),
        ));
    }

    #[test]
    fn cold_start_trigger_plan_defers_host_dependent_actions_without_opening_search() {
        assert_eq!(
            plan_cold_start_trigger(Some(ShortcutAction::ToggleEncrypt), false),
            ColdStartTriggerPlan {
                start_minimized: true,
                open_main_window: false,
                deferred_action: Some(ShortcutAction::ToggleEncrypt),
            }
        );
        assert_eq!(
            plan_cold_start_trigger(Some(ShortcutAction::TogglePasteboardMonitoring), false),
            ColdStartTriggerPlan {
                start_minimized: true,
                open_main_window: false,
                deferred_action: Some(ShortcutAction::TogglePasteboardMonitoring),
            }
        );
        assert_eq!(
            plan_cold_start_trigger(Some(ShortcutAction::ShowPastePanel), false),
            ColdStartTriggerPlan {
                start_minimized: true,
                open_main_window: false,
                deferred_action: Some(ShortcutAction::ShowPastePanel),
            }
        );
        assert_eq!(
            plan_cold_start_trigger(Some(ShortcutAction::PastePlainText), false),
            ColdStartTriggerPlan {
                start_minimized: true,
                open_main_window: false,
                deferred_action: Some(ShortcutAction::PastePlainText),
            }
        );
        assert_eq!(
            plan_cold_start_trigger(Some(ShortcutAction::ShowMain), false),
            ColdStartTriggerPlan {
                start_minimized: true,
                open_main_window: true,
                deferred_action: None,
            }
        );
        assert_eq!(
            plan_cold_start_trigger(Some(ShortcutAction::HideWindow), false),
            ColdStartTriggerPlan {
                start_minimized: true,
                open_main_window: false,
                deferred_action: None,
            }
        );
        assert_eq!(
            plan_cold_start_trigger(Some(ShortcutAction::ShowSearch), false),
            ColdStartTriggerPlan {
                start_minimized: false,
                open_main_window: false,
                deferred_action: None,
            }
        );
    }

    fn assert_xvfb_glib_idle_add_once_defers_sync_plugins_attach_drain() {
        use crate::stores::CancelableSubscription;
        use crate::stores::plugins_store::{PluginsHost, PluginsStore};
        use crosspaste_ui_core::{PluginListSnapshot, PluginsListener};

        struct NoopSub;
        impl CancelableSubscription for NoopSub {
            fn cancel(&self) {}
        }

        struct SyncPluginsHost;
        impl PluginsHost for SyncPluginsHost {
            fn subscribe_plugins(
                &self,
                listener: Arc<dyn PluginsListener>,
            ) -> Result<Box<dyn CancelableSubscription>, UiError> {
                listener.on_plugins_changed(PluginListSnapshot {
                    revision: 1,
                    plugins_directory: "/tmp/glib-sync-plugins".to_owned(),
                    plugins: Vec::new(),
                });
                Ok(Box::new(NoopSub))
            }
        }

        thread_local! {
            static TEST_STORE: RefCell<Option<Rc<RefCell<PluginsStore>>>> =
                const { RefCell::new(None) };
        }

        let store = Rc::new(RefCell::new(PluginsStore::new()));
        TEST_STORE.with(|slot| {
            *slot.borrow_mut() = Some(store.clone());
        });

        let ctx = glib::MainContext::default();

        // Must NOT re-enter `store.borrow_mut()` synchronously during `subscribe_plugins`.
        store
            .borrow_mut()
            .attach(&SyncPluginsHost, || {
                glib::idle_add_once(|| {
                    TEST_STORE.with(|slot| {
                        if let Some(s) = slot.borrow().as_ref().cloned() {
                            s.borrow_mut().drain_mailbox();
                        }
                    });
                });
            })
            .expect("attach should succeed");

        assert!(
            store.borrow().snapshot().is_none(),
            "drain must be deferred until after attach releases RefMut"
        );

        while ctx.pending() {
            ctx.iteration(false);
        }

        assert_eq!(
            store
                .borrow()
                .snapshot()
                .map(|s| s.plugins_directory.as_str()),
            Some("/tmp/glib-sync-plugins")
        );

        TEST_STORE.with(|slot| {
            slot.borrow_mut().take();
        });
    }
}
