//! Native GTK4 Search Window (`CrossPaste Search`) and 7 Paste Cards for Linux.
//!
//! Reproduces Kotlin Desktop's bottom-docked horizontal Search Window (`DesktopAppSize.kt`,
//! `SideSearchWindowContent.kt`, `SideSearchInputView.kt`, `SidePasteboardContentView.kt`,
//! `SearchWindowKeys.kt`) and all 7 Paste Card types + `LOADING` shimmer/progress state 1:1,
//! while remaining safe across X11, GNOME Wayland, and KDE Plasma Wayland.

mod actions;
mod bootstrap;
pub mod card_strip;
mod events;
pub mod horizontal_scrollbar;
mod lifecycle;
pub mod paste_card;
mod perf_scenario;
mod render;
pub mod top_bar;

use std::cell::{Cell, RefCell};
use std::collections::{HashSet, VecDeque};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crosspaste_ui_core::{
    DEFAULT_HISTORY_LIMIT, LayoutDirection, LocaleSnapshot, NotificationMessageType,
    PasteCardViewModel, PasteEditOutcome, PasteKind, PasteTagViewModel, PasteWriteMode,
    PluginItemViewModel, PluginRunResult, RichTextDocument, SettingsPatch, SettingsSnapshot,
    ShortcutAction, ShortcutPasteKind, ShortcutsSnapshot, TextArg, ThemeMode, ThemePalette,
    UiError, UiNotification, UpdateCheckEvaluation, load_search_window_startup_prefs,
    resolve_theme_palette, translate_for_locale,
};
use gtk4::gdk;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use tracing::{debug, info, warn};

use crate::controllers::app_shell::{AppShellCoordinator, AppStoreWakeups};
use crate::controllers::launch::LaunchOptions;
use crate::controllers::lifecycle::HostLifecycleState;
use crate::controllers::paste_action::{
    PasteActionController, PasteDispatchResult, PasteExecutionPlan, ShortcutPastePlan,
};
use crate::controllers::session::{DesktopEnvironment, DisplayServer, SessionCapabilities};
use crate::layout_metrics::{
    MonitorGeometry, SearchWindowMetrics, WindowBounds, select_active_monitor,
};
use crate::platform::kde_shortcuts::KdeGlobalShortcutsService;
use crate::platform::network_monitor::LinuxNetworkWakeMonitor;
use crate::platform::ocr::{OcrFailure, extract_text_from_images};
use crate::platform::portal_settings::{self, PortalColorSchemeHandle};
use crate::platform::sound::{SoundEffect, play_sound_if_enabled};
use crate::platform::wayland_layer_shell;
use crate::platform::wayland_portal::RemoteDesktopPortalKeyboard;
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
use crate::stores::history::{HistoryStore, LoadMoreAction, TailFetchRequest, TailFetchResult};
use crate::stores::update_check_store::{
    ManualProxyResolution, PERIODIC_UPDATE_CHECK_INTERVAL, STARTUP_UPDATE_CHECK_DELAY,
    UpdateCheckMode, check_latest_release, resolve_manual_proxy_url,
};
use crate::ui::bubble_editor::{BubbleEditorAnchor, BubbleEditorCallbacks, BubbleEditorWindow};
use crate::ui::color_picker::open_color_picker_dialog;
use crate::ui::detail_dialog::{PasteDetailCallbacks, PasteDetailInput, open_paste_detail_dialog};
use crate::ui::icons;
use crate::ui::main_window::{CrossPasteWebUrl, MainWindowRoute, MainWindowTrigger};
use crate::ui::main_window::{MainWindowCallbacks, MainWindowController};
use crate::ui::media_cache::{MediaCache, MediaRequest, MediaResult, MediaWorker};
use crate::ui::paste_panel::{PastePanelCallbacks, PastePanelController};
use crate::ui::search::card_strip::{CardBuilderFn, CardStripCallbacks, HorizontalCardStrip};
use crate::ui::search::paste_card::{
    CardCallbacks, CardRenderContext, build_paste_card, cached_large_rtf_doc,
    clear_rich_text_doc_cache, insert_large_rtf_doc, parse_large_rtf_preview_off_thread,
    sanitize_for_gtk_label,
};
use crate::ui::search::top_bar::{SearchTopBar, TopBarCallbacks};
use crate::ui::theme_css::build_search_window_css;
use crate::ui::tray;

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
    present_search_window: bool,
    open_main_window: bool,
    allow_first_launch_main_window: bool,
    deferred_action: Option<ShortcutAction>,
}

fn plan_cold_start_trigger(
    trigger_action: Option<ShortcutAction>,
    explicit_minimize: bool,
) -> ColdStartTriggerPlan {
    match trigger_action {
        Some(ShortcutAction::ShowMain) => ColdStartTriggerPlan {
            present_search_window: false,
            open_main_window: true,
            allow_first_launch_main_window: false,
            deferred_action: None,
        },
        Some(ShortcutAction::HideWindow) => ColdStartTriggerPlan {
            present_search_window: false,
            open_main_window: false,
            allow_first_launch_main_window: false,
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
            present_search_window: false,
            open_main_window: false,
            allow_first_launch_main_window: false,
            deferred_action: Some(action),
        },
        Some(ShortcutAction::ShowSearch) => ColdStartTriggerPlan {
            present_search_window: !explicit_minimize,
            open_main_window: false,
            allow_first_launch_main_window: false,
            deferred_action: None,
        },
        Some(ShortcutAction::Paste) | None => ColdStartTriggerPlan {
            present_search_window: false,
            open_main_window: false,
            allow_first_launch_main_window: !explicit_minimize,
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
    LargeRtfPreviewLoaded {
        generation: u64,
        paste_id: i64,
        size_bytes: i64,
        doc: Option<RichTextDocument>,
    },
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
    FileNotFound,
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

fn drain_crossmouse_promo_mailbox_on_main_thread() {
    ACTIVE_SHELL.with(|slot| {
        if let Some(shell) = slot.borrow().as_ref().cloned() {
            shell.drain_crossmouse_promo_mailbox();
        }
    });
}

fn drain_official_plugins_mailbox_on_main_thread() {
    ACTIVE_SHELL.with(|slot| {
        if let Some(shell) = slot.borrow().as_ref().cloned() {
            shell.drain_official_plugins_mailbox();
        }
    });
}

fn drain_account_mailbox_on_main_thread() {
    ACTIVE_SHELL.with(|slot| {
        if let Some(shell) = slot.borrow().as_ref().cloned() {
            shell.drain_account_mailbox();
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

    let mut app_flags =
        gio::ApplicationFlags::HANDLES_COMMAND_LINE | gio::ApplicationFlags::SEND_ENVIRONMENT;
    if perf_scenario::is_enabled() {
        // Allow isolated benchmark runs (`CROSSPASTE_USER_DATA_DIR` + `CROSSPASTE_PERF_SCENARIO`)
        // to coexist with an already-running desktop session without D-Bus application_id conflicts.
        app_flags |= gio::ApplicationFlags::NON_UNIQUE;
    }
    let app = gtk4::Application::builder()
        .application_id(APPLICATION_ID)
        .flags(app_flags)
        .build();

    let capabilities = Rc::new(capabilities);
    let shell_coordinator = AppShellCoordinator::new();
    let hold_guard: Rc<RefCell<Option<gio::ApplicationHoldGuard>>> = Rc::new(RefCell::new(None));

    let caps_for_cmd = capabilities.clone();
    let coordinator_for_cmd = shell_coordinator.clone();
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
            return glib::ExitCode::SUCCESS;
        }

        if let Some(display) = gdk::Display::default() {
            icons::register_bundled_icons(&display);
        }

        let plan = plan_cold_start_trigger(options.trigger_action, options.start_minimized);
        let shell = ShellController::new(
            app,
            (*caps_for_cmd).clone(),
            coordinator_for_cmd.clone(),
            hold_for_cmd.clone(),
            plan.allow_first_launch_main_window,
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

        if plan.present_search_window {
            shell.present();
        } else {
            if hold_for_cmd.borrow().is_none() {
                *hold_for_cmd.borrow_mut() = Some(app.hold());
            }
            info!(
                session = %caps_for_cmd.short_badge(),
                minimized = options.start_minimized,
                "Started in background; service host running without an open search window"
            );
            if plan.open_main_window {
                shell.open_main_window(
                    MainWindowRoute::Devices,
                    MainWindowTrigger::User,
                    activation_token,
                );
            }
        }

        shell.start_host();
        glib::ExitCode::SUCCESS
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

    let coordinator_for_shutdown = shell_coordinator.clone();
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
        coordinator_for_shutdown.shutdown_synchronously();
    });

    app.run_with_args(raw_args)
}

struct ShellController {
    app: gtk4::Application,
    window: gtk4::ApplicationWindow,
    css_provider: gtk4::CssProvider,
    top_bar: Rc<SearchTopBar>,
    card_strip: Rc<HorizontalCardStrip>,
    modal_barrier: gtk4::Box,
    toast_stack: gtk4::Box,
    persistent_toast_count: Rc<Cell<usize>>,
    detail_dialog: RefCell<Option<(u64, gtk4::Window)>>,
    bubble_editor: RefCell<Option<Rc<BubbleEditorWindow>>>,
    capabilities: SessionCapabilities,
    shell_coordinator: Arc<AppShellCoordinator>,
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
    large_rtf_in_flight: RefCell<HashSet<(i64, i64)>>,
    large_rtf_generation: Cell<u64>,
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
    allow_first_launch_main_window: bool,
    main_window: RefCell<Option<Rc<MainWindowController>>>,
    perf_scenario: RefCell<Option<perf_scenario::PerfScenarioState>>,
    height_preview_override: Cell<Option<u32>>,
    first_launch_completed: Cell<bool>,
    update_startup_source: RefCell<Option<glib::SourceId>>,
    update_periodic_source: RefCell<Option<glib::SourceId>>,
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
mod tests;
