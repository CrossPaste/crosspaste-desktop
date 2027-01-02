//! History subscription, tail pagination, async event draining, and X11/Wayland fullscreen
//! suppression polling (500 ms).

use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use crosspaste_ui_core::{FullscreenState, NotificationMessageType};
use gtk4::glib;

use crate::controllers::paste_action::PasteDispatchResult;
use crate::controllers::session::DisplayServer;
use crate::platform::sound::SoundEffect;
use crate::platform::x11_window;
use crate::stores::history::{LoadMoreAction, TailFetchRequest};
use crate::stores::paste_panel_store::{FULLSCREEN_POLL_INTERVAL_MS, button_size_px};

use super::{
    PanelAsyncEvent, PastePanelController, drain_paste_panel_events_on_main_thread,
    drain_paste_panel_history_on_main_thread,
};

impl PastePanelController {
    // ========================================================================
    // Fullscreen Suppression Polling (X11 + Wayland toplevel/IPC, 500 ms)
    // ========================================================================

    fn apply_fullscreen_state(&self, suppressed: bool) {
        let (changed, should_hide_overlays) = {
            let mut store = self.store.borrow_mut();
            if !suppressed {
                store.set_fullscreen_override_revealed(false);
            }
            let changed = store.fullscreen_suppressed() != suppressed;
            store.set_fullscreen_suppressed(suppressed);
            let hide = changed && suppressed && !store.fullscreen_override_revealed();
            (changed, hide)
        };
        if changed {
            if should_hide_overlays {
                self.hide_menu();
                self.hide_panel();
            }
            self.sync_button_visibility();
        }
    }

    pub(super) fn start_fullscreen_polling(self: &Rc<Self>) {
        if !matches!(
            self.display_server,
            DisplayServer::X11 | DisplayServer::Wayland
        ) || self.fullscreen_poll_source.borrow().is_some()
        {
            return;
        }
        if self.display_server == DisplayServer::Wayland
            && self.wayland_fullscreen_unsupported.get()
        {
            return;
        }
        let weak = Rc::downgrade(self);
        let src = glib::timeout_add_local(
            Duration::from_millis(FULLSCREEN_POLL_INTERVAL_MS),
            move || {
                let Some(ctrl) = weak.upgrade() else {
                    return glib::ControlFlow::Break;
                };
                if !ctrl.store.borrow().button_enabled() {
                    ctrl.fullscreen_poll_source.borrow_mut().take();
                    return glib::ControlFlow::Break;
                }
                match ctrl.display_server {
                    DisplayServer::X11 => {
                        let size = button_size_px(ctrl.store.borrow().button_size());
                        let logical = ctrl.resolve_button_bounds(size);
                        let phys = logical.scaled(ctrl.scale_factor_for_bounds(logical));
                        let suppressed =
                            x11_window::is_x11_fullscreen_over(phys, std::process::id());
                        ctrl.apply_fullscreen_state(suppressed);
                    }
                    DisplayServer::Wayland => {
                        if ctrl.wayland_fullscreen_unsupported.get() {
                            ctrl.fullscreen_poll_source.borrow_mut().take();
                            return glib::ControlFlow::Break;
                        }
                        if ctrl.fullscreen_check_in_flight.swap(true, Ordering::AcqRel) {
                            return glib::ControlFlow::Continue;
                        }
                        if !ctrl.callbacks.shell.is_host_running() {
                            ctrl.fullscreen_check_in_flight
                                .store(false, Ordering::Release);
                            return glib::ControlFlow::Continue;
                        }
                        let shell = ctrl.callbacks.shell.clone();
                        let queue = ctrl.queue.clone();
                        let in_flight = ctrl.fullscreen_check_in_flight.clone();
                        std::thread::spawn(move || {
                            let result = shell
                                .platform_fullscreen_state()
                                .unwrap_or(FullscreenState::Unsupported);
                            in_flight.store(false, Ordering::Release);
                            queue.push(PanelAsyncEvent::FullscreenChecked(result));
                            glib::MainContext::default()
                                .invoke(drain_paste_panel_events_on_main_thread);
                        });
                    }
                    DisplayServer::Unknown => {
                        ctrl.fullscreen_poll_source.borrow_mut().take();
                        return glib::ControlFlow::Break;
                    }
                }
                glib::ControlFlow::Continue
            },
        );
        *self.fullscreen_poll_source.borrow_mut() = Some(src);
    }

    pub(super) fn stop_fullscreen_polling(&self) {
        if let Some(src) = self.fullscreen_poll_source.borrow_mut().take() {
            src.remove();
        }
    }

    // ========================================================================
    // History Subscription, Pagination & Async Event Dispatch
    // ========================================================================

    pub(super) fn attach_history(&self) {
        self.detach_history();
        if !self.callbacks.shell.is_host_running() {
            return;
        }
        self.store.borrow_mut().reset_for_window_open();
        let _ = self
            .callbacks
            .shell
            .attach_paste_panel_store(&mut self.store.borrow_mut(), || {
                glib::idle_add_once(drain_paste_panel_history_on_main_thread);
            });
    }

    pub(super) fn detach_history(&self) {
        self.store.borrow_mut().detach();
    }

    pub(super) fn drain_history_mailbox(self: &Rc<Self>) {
        let (changed, tail_fetch) = {
            let mut store = self.store.borrow_mut();
            let changed = store.drain_mailbox();
            let tail_fetch = store.take_tail_fetch_request();
            (changed, tail_fetch)
        };
        if let Some(req) = tail_fetch
            && self.callbacks.shell.is_host_running()
        {
            self.spawn_tail_fetch(req);
        }
        if changed && self.store.borrow().panel_open() {
            self.render_panel_rows();
        }
    }

    pub(super) fn maybe_load_more(&self) {
        if !self.callbacks.shell.is_host_running() {
            return;
        }
        match self.store.borrow_mut().request_load_more() {
            LoadMoreAction::None
            | LoadMoreAction::SubscriptionExpanded
            | LoadMoreAction::QueuedForNextTailFetch => {}
            LoadMoreAction::FetchTail(req) => {
                self.spawn_tail_fetch(req);
            }
        }
    }

    fn spawn_tail_fetch(&self, req: TailFetchRequest) {
        let shell = self.callbacks.shell.clone();
        let queue = self.queue.clone();
        std::thread::Builder::new()
            .name("crosspaste-panel-tail".into())
            .spawn(move || {
                let result = shell.execute_tail_fetch(&req);
                queue.push(PanelAsyncEvent::TailFetched {
                    request_id: req.request_id,
                    generation: req.generation,
                    result,
                });
                glib::MainContext::default().invoke(drain_paste_panel_events_on_main_thread);
            })
            .ok();
    }

    pub(super) fn drain_async_events(self: &Rc<Self>) {
        for event in self.queue.drain() {
            match event {
                PanelAsyncEvent::TailFetched {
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
                        && self.callbacks.shell.is_host_running()
                    {
                        self.spawn_tail_fetch(req);
                    }
                    if changed && self.store.borrow().panel_open() {
                        self.render_panel_rows();
                    }
                }
                PanelAsyncEvent::PasteFinished(result) => match result {
                    PasteDispatchResult::AutoPasted { .. }
                    | PasteDispatchResult::PartialAutoPastedFocusChanged { .. }
                    | PasteDispatchResult::NoTargetPaste => {}
                    PasteDispatchResult::CopiedManualPasteRequired { shortcut_label, .. } => {
                        let hint = (self.callbacks.translate_with_arg)(
                            "paste_manually_required",
                            "shortcut",
                            &shortcut_label,
                        );
                        self.show_panel_toast(
                            &(self.callbacks.translate)("copy_successful"),
                            Some(&hint),
                            NotificationMessageType::Info,
                            2_200,
                        );
                    }
                    PasteDispatchResult::PasteboardUnavailable { message }
                    | PasteDispatchResult::Failed { message } => {
                        (self.callbacks.on_play_sound)(SoundEffect::Error);
                        self.show_panel_toast(
                            &message,
                            None,
                            NotificationMessageType::Warning,
                            3_000,
                        );
                    }
                },
                PanelAsyncEvent::FullscreenChecked(FullscreenState::Active) => {
                    if self.store.borrow().button_enabled() {
                        self.apply_fullscreen_state(true);
                    }
                }
                PanelAsyncEvent::FullscreenChecked(FullscreenState::Inactive) => {
                    if self.store.borrow().button_enabled() {
                        self.apply_fullscreen_state(false);
                    }
                }
                PanelAsyncEvent::FullscreenChecked(FullscreenState::TransientError) => {
                    // Keep polling so temporary compositor IPC glitches recover automatically.
                }
                PanelAsyncEvent::FullscreenChecked(FullscreenState::Unsupported) => {
                    self.wayland_fullscreen_unsupported.set(true);
                    self.stop_fullscreen_polling();
                    self.apply_fullscreen_state(false);
                }
            }
        }
    }
}
