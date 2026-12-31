//! 1:1 GTK4 port of Kotlin `PastePanelButtonWindow.kt`, `PastePanelWindow.kt`,
//! `PastePanelMenuWindow.kt`, `PastePanelButtonContent.kt`, and `PastePanelContent.kt`.
//!
//! Provides:
//! - Floating circular edge button (`48×48` or `36×36`, CrossPaste brand gradient + white glyph,
//!   800 ms Linux hover hold, cross-display dragging, 500 ms X11 fullscreen auto-suppression)
//! - Separate focus-dismissed Linux context menu window (`Show Main`, `Settings`, `Shortcut Keys`,
//!   `Hide Paste Panel Button`, `Quit`)
//! - Floating `300×420` opaque square Quick Paste Panel (`44 px` rows, source/type icon,
//!   live `subscribe_history` + tail pagination, 500 ms repeat-press guard, 1000 ms lingering
//!   scrollbar, embedded toast overlay).

mod button;
mod events;
mod geometry;
mod menu;
mod panel;
mod rows;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use crosspaste_ui_core::{FullscreenState, PastePanelButtonSize, ThemePalette, UiError};
use gtk4::gdk;
use gtk4::glib;
use gtk4::prelude::*;

use crate::controllers::app_shell::AppShellCoordinator;
use crate::controllers::paste_action::{PasteActionController, PasteDispatchResult};
use crate::controllers::session::DisplayServer;
use crate::layout_metrics::WindowBounds;
use crate::platform::sound::SoundEffect;
use crate::stores::history::TailFetchResult;
use crate::stores::paste_panel_store::PastePanelStore;
use crate::ui::main_window::MainWindowRoute;

/// Maximum source-app icon textures cached for Quick Paste Panel rows (48×48 downscaled).
const MAX_PASTE_PANEL_ICON_CACHE: usize = 64;
/// Target decode dimension (2× Retina for 24×24 panel row icons).
const PASTE_PANEL_ICON_DECODE_PX: i32 = 48;

enum PanelAsyncEvent {
    TailFetched {
        request_id: u64,
        generation: u64,
        result: Result<TailFetchResult, UiError>,
    },
    PasteFinished(PasteDispatchResult),
    FullscreenChecked(FullscreenState),
}

struct PanelEventQueue {
    events: Mutex<VecDeque<PanelAsyncEvent>>,
}

impl PanelEventQueue {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            events: Mutex::new(VecDeque::new()),
        })
    }

    fn push(&self, event: PanelAsyncEvent) {
        self.events
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push_back(event);
    }

    fn drain(&self) -> Vec<PanelAsyncEvent> {
        self.events
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .drain(..)
            .collect()
    }
}

pub type TranslateWithArgFn = Rc<dyn Fn(&str, &str, &str) -> String>;
pub type PasteShortcutProviderFn = Rc<dyn Fn() -> (Vec<u8>, String)>;

/// Callbacks connecting the Floating Paste Panel subsystem back to [`ShellController`].
#[derive(Clone)]
pub struct PastePanelCallbacks {
    pub shell: Arc<AppShellCoordinator>,
    pub on_open_main_route: Rc<dyn Fn(MainWindowRoute)>,
    pub on_hide_button_setting: Rc<dyn Fn()>,
    pub on_quit: Rc<dyn Fn()>,
    pub get_paste_shortcut: PasteShortcutProviderFn,
    pub on_play_sound: Rc<dyn Fn(SoundEffect)>,
    pub translate: Rc<dyn Fn(&str) -> String>,
    pub translate_with_arg: TranslateWithArgFn,
}

thread_local! {
    static ACTIVE_PASTE_PANEL: RefCell<Option<Rc<PastePanelController>>> = const { RefCell::new(None) };
}

fn drain_paste_panel_events_on_main_thread() {
    ACTIVE_PASTE_PANEL.with(|slot| {
        if let Some(ctrl) = slot.borrow().as_ref().cloned() {
            ctrl.drain_async_events();
        }
    });
}

fn drain_paste_panel_history_on_main_thread() {
    ACTIVE_PASTE_PANEL.with(|slot| {
        if let Some(ctrl) = slot.borrow().as_ref().cloned() {
            ctrl.drain_history_mailbox();
        }
    });
}

/// Coordinates the Floating Edge Button, Quick Paste Panel, and Linux Context Menu Window.
pub struct PastePanelController {
    app: gtk4::Application,
    display_server: DisplayServer,
    callbacks: PastePanelCallbacks,
    paste_controller: Arc<PasteActionController>,

    // View theme & text direction
    palette: Cell<ThemePalette>,
    rtl: Cell<bool>,

    // Floating windows (created lazily when enabled)
    button_window: RefCell<Option<gtk4::Window>>,
    button_glyph: RefCell<Option<gtk4::Image>>,
    button_canvas: RefCell<Option<gtk4::DrawingArea>>,
    button_bounds: Cell<Option<WindowBounds>>,
    button_hovered: Cell<bool>,
    hover_reset_source: RefCell<Option<glib::SourceId>>,

    panel_window: RefCell<Option<gtk4::Window>>,
    panel_scrolled: RefCell<Option<gtk4::ScrolledWindow>>,
    panel_list_box: RefCell<Option<gtk4::Box>>,
    panel_empty_label: RefCell<Option<gtk4::Label>>,
    panel_toast_stack: RefCell<Option<gtk4::Box>>,
    scrollbar_linger_source: RefCell<Option<glib::SourceId>>,

    menu_window: RefCell<Option<gtk4::Window>>,

    // L2 GTK-free presentation store (live history, repeat guard, visibility & fullscreen state)
    store: RefCell<PastePanelStore>,
    queue: Arc<PanelEventQueue>,
    highlighted_id: Cell<Option<i64>>,
    rendered_rows: RefCell<Vec<(i64, gtk4::Button)>>,
    source_icon_cache: RefCell<HashMap<String, Option<gdk::Texture>>>,
    source_icon_order: RefCell<VecDeque<String>>,

    // Fullscreen suppression polling timer (X11 `_NET_WM_STATE_FULLSCREEN` + Wayland toplevel/IPC, 500 ms)
    fullscreen_poll_source: RefCell<Option<glib::SourceId>>,
    fullscreen_check_in_flight: Arc<AtomicBool>,
    wayland_fullscreen_unsupported: Cell<bool>,
}

impl PastePanelController {
    pub fn new(
        app: &gtk4::Application,
        display_server: DisplayServer,
        palette: ThemePalette,
        paste_controller: Arc<PasteActionController>,
        callbacks: PastePanelCallbacks,
    ) -> Rc<Self> {
        let ctrl = Rc::new(Self {
            app: app.clone(),
            display_server,
            callbacks,
            paste_controller,
            palette: Cell::new(palette),
            rtl: Cell::new(false),
            button_window: RefCell::new(None),
            button_glyph: RefCell::new(None),
            button_canvas: RefCell::new(None),
            button_bounds: Cell::new(None),
            button_hovered: Cell::new(false),
            hover_reset_source: RefCell::new(None),
            panel_window: RefCell::new(None),
            panel_scrolled: RefCell::new(None),
            panel_list_box: RefCell::new(None),
            panel_empty_label: RefCell::new(None),
            panel_toast_stack: RefCell::new(None),
            scrollbar_linger_source: RefCell::new(None),
            menu_window: RefCell::new(None),
            store: RefCell::new(PastePanelStore::new()),
            queue: PanelEventQueue::new(),
            highlighted_id: Cell::new(None),
            rendered_rows: RefCell::new(Vec::new()),
            source_icon_cache: RefCell::new(HashMap::new()),
            source_icon_order: RefCell::new(VecDeque::new()),
            fullscreen_poll_source: RefCell::new(None),
            fullscreen_check_in_flight: Arc::new(AtomicBool::new(false)),
            wayland_fullscreen_unsupported: Cell::new(false),
        });

        // Watch monitor topology changes so unplugging an external display resets off-screen
        // floating button coordinates back onto an active monitor.
        if let Some(display) = gdk::Display::default() {
            let monitors = display.monitors();
            let weak = Rc::downgrade(&ctrl);
            monitors.connect_items_changed(move |_, _, _, _| {
                if let Some(c) = weak.upgrade() {
                    c.handle_monitors_changed();
                }
            });
        }

        ACTIVE_PASTE_PANEL.with(|slot| {
            *slot.borrow_mut() = Some(ctrl.clone());
        });

        ctrl
    }

    /// Synchronizes floating button visibility and size with `SettingsSnapshot`.
    pub fn apply_settings(self: &Rc<Self>, show_button: bool, size: PastePanelButtonSize) {
        let (size_changed, enabled_changed) = {
            let mut store = self.store.borrow_mut();
            let size_changed = store.button_size() != size;
            let enabled_changed = store.button_enabled() != show_button;
            store.set_button_size(size);
            store.set_button_enabled(show_button);
            if !show_button {
                store.set_fullscreen_suppressed(false);
                store.set_fullscreen_override_revealed(false);
            }
            (size_changed, enabled_changed)
        };

        if !show_button {
            self.stop_fullscreen_polling();
            self.hide_menu();
            self.hide_panel();
            if let Some(btn) = self.button_window.borrow().as_ref() {
                btn.set_visible(false);
            }
            return;
        }

        self.ensure_button_window();
        if size_changed {
            self.resize_button(size);
        }
        if enabled_changed {
            self.ensure_button_bounds_on_display();
            self.start_fullscreen_polling();
        }
        self.sync_button_visibility();
    }

    /// If the floating button is enabled but currently hidden because a fullscreen app covers its
    /// display, temporarily reveals it above the fullscreen app and returns `true` (matches Kotlin
    /// `DesktopShortKeysAction.switchPastePanelButton` → `revealPastePanelButton()`).
    pub fn reveal_if_fullscreen_suppressed(&self) -> bool {
        let revealed = {
            let mut store = self.store.borrow_mut();
            if store.button_enabled()
                && store.fullscreen_suppressed()
                && !store.fullscreen_override_revealed()
            {
                store.set_fullscreen_override_revealed(true);
                true
            } else {
                false
            }
        };
        if revealed {
            self.sync_button_visibility();
            return true;
        }
        false
    }

    /// Toggles the Quick Paste Panel open/closed (used by button click).
    pub fn toggle_panel(self: &Rc<Self>) {
        if self.store.borrow().panel_open() {
            self.hide_panel();
        } else {
            self.show_panel();
        }
    }

    /// Hides the Quick Paste Panel (and button context menu) if open; returns `true` if anything
    /// was closed. Used by the global `HideWindow` shortcut.
    pub fn hide_panel_if_open(&self) -> bool {
        let was_open = self.store.borrow().panel_open();
        self.hide_menu();
        self.hide_panel();
        was_open
    }

    /// Updates theme colors and re-renders visible rows.
    pub fn update_theme(self: &Rc<Self>, palette: ThemePalette) {
        self.palette.set(palette);
        if self.store.borrow().panel_open() {
            self.render_panel_rows();
        }
    }

    /// Updates locale strings and text direction across the panel and button.
    pub fn update_locale(self: &Rc<Self>, is_rtl: bool) {
        self.rtl.set(is_rtl);
        let dir = if is_rtl {
            gtk4::TextDirection::Rtl
        } else {
            gtk4::TextDirection::Ltr
        };
        if let Some(panel) = self.panel_window.borrow().as_ref() {
            panel.set_direction(dir);
        }
        if let Some(lbl) = self.panel_empty_label.borrow().as_ref() {
            lbl.set_text(&(self.callbacks.translate)(
                "no_pasteboard_activity_detected_yet",
            ));
        }
        if let Some(btn) = self.button_window.borrow().as_ref() {
            btn.set_tooltip_text(Some(&(self.callbacks.translate)("paste_panel")));
        }
        if self.store.borrow().panel_open() {
            self.render_panel_rows();
        }
    }

    /// Returns `true` when the floating button or panel is currently visible (used for keep-alive).
    pub fn is_any_window_visible(&self) -> bool {
        self.button_window
            .borrow()
            .as_ref()
            .is_some_and(|w| w.is_visible())
            || self
                .panel_window
                .borrow()
                .as_ref()
                .is_some_and(|w| w.is_visible())
    }

    /// Cancels timers, detaches subscriptions, and destroys all floating windows on shutdown.
    pub fn shutdown(&self) {
        {
            let mut store = self.store.borrow_mut();
            store.set_button_enabled(false);
            store.set_panel_open(false);
        }
        self.stop_fullscreen_polling();
        if let Some(src) = self.hover_reset_source.borrow_mut().take() {
            src.remove();
        }
        if let Some(src) = self.scrollbar_linger_source.borrow_mut().take() {
            src.remove();
        }
        self.detach_history();
        self.hide_menu();
        // Release `RefMut` guards BEFORE calling `Window::close()`, because GTK synchronously
        // dispatches `close-request` handlers that may borrow these slots.
        let panel = self.panel_window.borrow_mut().take();
        if let Some(w) = panel {
            w.close();
        }
        let btn = self.button_window.borrow_mut().take();
        if let Some(w) = btn {
            w.close();
        }
        ACTIVE_PASTE_PANEL.with(|slot| {
            slot.borrow_mut().take();
        });
    }
}
