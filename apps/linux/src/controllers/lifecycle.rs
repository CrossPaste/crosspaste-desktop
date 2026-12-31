//! Off-UI-thread lifecycle controller for [`crosspaste_ui_core::AppHost`].
//!
//! Starts `AppHost` on a dedicated worker thread so the GTK main loop never blocks during
//! bootstrap, handles `AlreadyRunning` and fatal startup errors cleanly, and guarantees
//! synchronous shutdown on quit — including waiting for any in-flight startup to finish and
//! clean up — so `app.lock` and services always shut down cleanly before process exit.

use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use crosspaste_ui_core::{AppHost, SyncStatus, UiError};
use tracing::{error, info, warn};

/// High-level host lifecycle state presented to the GTK shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostLifecycleState {
    Idle,
    Starting,
    Running {
        sync_status: SyncStatus,
        app_instance_id: String,
    },
    AlreadyRunning {
        running_pid: Option<String>,
    },
    Failed(String),
    Stopped,
}

/// Minimal host trait so [`AppLifecycleController`] can be unit-tested without touching disk.
pub trait LifecycleHost: Send + Sync + 'static {
    fn sync_status(&self) -> SyncStatus;
    fn app_instance_id(&self) -> String;
    fn is_running(&self) -> bool;
    fn shutdown(&self);
}

impl LifecycleHost for AppHost {
    fn sync_status(&self) -> SyncStatus {
        AppHost::sync_status(self)
    }

    fn app_instance_id(&self) -> String {
        AppHost::app_instance_id(self).to_owned()
    }

    fn is_running(&self) -> bool {
        AppHost::is_running(self)
    }

    fn shutdown(&self) {
        AppHost::shutdown(self);
    }
}

struct ControllerState<H> {
    host: Option<Arc<H>>,
    start_thread: Option<JoinHandle<()>>,
    is_starting: bool,
    did_shutdown: bool,
}

/// Coordinates startup and shutdown of the CrossPaste service host.
pub struct AppLifecycleController<H: LifecycleHost = AppHost> {
    state: Arc<Mutex<ControllerState<H>>>,
}

impl<H: LifecycleHost> Default for AppLifecycleController<H> {
    fn default() -> Self {
        Self::new()
    }
}

impl<H: LifecycleHost> AppLifecycleController<H> {
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(ControllerState {
                host: None,
                start_thread: None,
                is_starting: false,
                did_shutdown: false,
            })),
        }
    }

    pub fn active_host(&self) -> Option<Arc<H>> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .host
            .clone()
    }

    pub fn is_host_running(&self) -> bool {
        self.active_host().is_some_and(|host| host.is_running())
    }

    /// Shuts down and discards any existing (including already-stopped) host instance and starts a
    /// fresh host on a background worker thread, unless the controller has already been permanently
    /// shut down for application exit. Used to recover cleanly after a failed storage migration
    /// stopped the previous `AppHost`.
    pub fn restart_with<F, C>(&self, host_factory: F, on_state: C)
    where
        F: FnOnce() -> Result<Arc<H>, UiError> + Send + 'static,
        C: Fn(HostLifecycleState) + Send + Sync + 'static,
    {
        let (old_host, old_thread) = {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if guard.did_shutdown || guard.is_starting {
                return;
            }
            (guard.host.take(), guard.start_thread.take())
        };

        if let Some(host) = old_host {
            host.shutdown();
        }
        if let Some(handle) = old_thread
            && handle.thread().id() != std::thread::current().id()
        {
            let _ = handle.join();
        }

        self.start_with(host_factory, on_state);
    }

    /// Starts the host on a background thread and reports state transitions via `on_state`.
    ///
    /// If [`Self::shutdown_synchronously`] is called while startup is still in flight, the newly
    /// started host is immediately shut down and discarded, and `shutdown_synchronously` waits for
    /// this worker to complete before returning.
    pub fn start_with<F, C>(&self, host_factory: F, on_state: C)
    where
        F: FnOnce() -> Result<Arc<H>, UiError> + Send + 'static,
        C: Fn(HostLifecycleState) + Send + Sync + 'static,
    {
        {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if guard.did_shutdown || guard.is_starting || guard.host.is_some() {
                return;
            }
            guard.is_starting = true;
        }

        on_state(HostLifecycleState::Starting);

        let state = self.state.clone();
        let handle = std::thread::Builder::new()
            .name("crosspaste-host-start".into())
            .spawn(move || match host_factory() {
                Ok(started) => {
                    let sync_status = started.sync_status();
                    let app_instance_id = started.app_instance_id();
                    let should_discard = {
                        let mut guard = state
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        guard.is_starting = false;
                        if guard.did_shutdown {
                            true
                        } else {
                            guard.host = Some(started.clone());
                            false
                        }
                    };

                    if should_discard {
                        info!(
                            "Discarding newly started host because shutdown was already requested"
                        );
                        started.shutdown();
                        on_state(HostLifecycleState::Stopped);
                    } else {
                        info!(
                            app_instance_id = %app_instance_id,
                            ?sync_status,
                            "Linux host lifecycle transitioned to Running"
                        );
                        on_state(HostLifecycleState::Running {
                            sync_status,
                            app_instance_id,
                        });
                    }
                }
                Err(UiError::AlreadyRunning { running_pid }) => {
                    warn!(
                        ?running_pid,
                        "Another CrossPaste instance is already running"
                    );
                    state
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .is_starting = false;
                    on_state(HostLifecycleState::AlreadyRunning { running_pid });
                }
                Err(err) => {
                    error!(error = %err, "Linux host startup failed");
                    state
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .is_starting = false;
                    on_state(HostLifecycleState::Failed(err.to_string()));
                }
            })
            .expect("failed to spawn CrossPaste host startup thread");

        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.start_thread = Some(handle);
    }

    /// Synchronously shuts down the active host (and waits for any in-flight startup worker to
    /// finish and clean up) so services and `app.lock` are always released before exit.
    /// Safe to call more than once.
    pub fn shutdown_synchronously(&self) {
        let (host_to_stop, start_thread) = {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.did_shutdown = true;
            (guard.host.take(), guard.start_thread.take())
        };

        if let Some(host) = host_to_stop {
            host.shutdown();
        }

        if let Some(handle) = start_thread
            && handle.thread().id() != std::thread::current().id()
        {
            let _ = handle.join();
        }

        // In case the startup worker stored a host right before seeing `did_shutdown`.
        let leftover = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .host
            .take();
        if let Some(host) = leftover {
            host.shutdown();
        }
    }
}

impl AppLifecycleController<AppHost> {
    pub fn start<C>(&self, on_state: C)
    where
        C: Fn(HostLifecycleState) + Send + Sync + 'static,
    {
        self.start_with(|| AppHost::start().map(Arc::new), on_state);
    }

    pub fn restart<C>(&self, on_state: C)
    where
        C: Fn(HostLifecycleState) + Send + Sync + 'static,
    {
        self.restart_with(|| AppHost::start().map(Arc::new), on_state);
    }
}

impl<H: LifecycleHost> Drop for AppLifecycleController<H> {
    fn drop(&mut self) {
        self.shutdown_synchronously();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Condvar, Mutex};
    use std::time::{Duration, Instant};

    use super::*;

    struct FakeHost {
        sync_status: SyncStatus,
        instance_id: String,
        shutdown_called: AtomicBool,
    }

    impl LifecycleHost for FakeHost {
        fn sync_status(&self) -> SyncStatus {
            self.sync_status.clone()
        }

        fn app_instance_id(&self) -> String {
            self.instance_id.clone()
        }

        fn is_running(&self) -> bool {
            !self.shutdown_called.load(Ordering::SeqCst)
        }

        fn shutdown(&self) {
            self.shutdown_called.store(true, Ordering::SeqCst);
        }
    }

    fn wait_for_states(
        states: &Arc<(Mutex<Vec<HostLifecycleState>>, Condvar)>,
        predicate: impl Fn(&[HostLifecycleState]) -> bool,
    ) -> Vec<HostLifecycleState> {
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut guard = states.0.lock().unwrap();
        while !predicate(&guard) {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "timed out waiting for states: {guard:?}"
            );
            guard = states.1.wait_timeout(guard, remaining).unwrap().0;
        }
        guard.clone()
    }

    #[test]
    fn transitions_to_running_and_shuts_down_cleanly() {
        let controller = AppLifecycleController::<FakeHost>::new();
        let host = Arc::new(FakeHost {
            sync_status: SyncStatus::Running { port: 23333 },
            instance_id: "linux-test".into(),
            shutdown_called: AtomicBool::new(false),
        });
        let states = Arc::new((Mutex::new(Vec::new()), Condvar::new()));
        let states_cb = states.clone();
        let host_clone = host.clone();

        controller.start_with(
            move || Ok(host_clone),
            move |state| {
                let mut guard = states_cb.0.lock().unwrap();
                guard.push(state);
                states_cb.1.notify_all();
            },
        );

        let recorded = wait_for_states(&states, |s| {
            matches!(s.last(), Some(HostLifecycleState::Running { .. }))
        });
        assert_eq!(recorded[0], HostLifecycleState::Starting);
        assert!(controller.active_host().is_some());

        controller.shutdown_synchronously();
        assert!(controller.active_host().is_none());
        assert!(host.shutdown_called.load(Ordering::SeqCst));
    }

    #[test]
    fn reports_already_running_error() {
        let controller = AppLifecycleController::<FakeHost>::new();
        let states = Arc::new((Mutex::new(Vec::new()), Condvar::new()));
        let states_cb = states.clone();

        controller.start_with(
            || {
                Err(UiError::AlreadyRunning {
                    running_pid: Some("4242".into()),
                })
            },
            move |state| {
                let mut guard = states_cb.0.lock().unwrap();
                guard.push(state);
                states_cb.1.notify_all();
            },
        );

        let recorded = wait_for_states(&states, |s| {
            matches!(s.last(), Some(HostLifecycleState::AlreadyRunning { .. }))
        });
        assert_eq!(
            recorded.last(),
            Some(&HostLifecycleState::AlreadyRunning {
                running_pid: Some("4242".into())
            })
        );
    }

    #[test]
    fn shutdown_waits_for_in_flight_startup_and_cleans_up_host() {
        let controller = Arc::new(AppLifecycleController::<FakeHost>::new());
        let started_gate = Arc::new((Mutex::new(false), Condvar::new()));
        let release_gate = Arc::new((Mutex::new(false), Condvar::new()));
        let host = Arc::new(FakeHost {
            sync_status: SyncStatus::Unavailable {
                reason: "port busy".into(),
            },
            instance_id: "linux-test".into(),
            shutdown_called: AtomicBool::new(false),
        });
        let states = Arc::new((Mutex::new(Vec::new()), Condvar::new()));

        let started_cb = started_gate.clone();
        let release_cb = release_gate.clone();
        let host_clone = host.clone();
        let states_cb = states.clone();

        controller.start_with(
            move || {
                {
                    let mut guard = started_cb.0.lock().unwrap();
                    *guard = true;
                    started_cb.1.notify_all();
                }
                let mut rel = release_cb.0.lock().unwrap();
                while !*rel {
                    rel = release_cb.1.wait(rel).unwrap();
                }
                Ok(host_clone)
            },
            move |state| {
                let mut guard = states_cb.0.lock().unwrap();
                guard.push(state);
                states_cb.1.notify_all();
            },
        );

        {
            let mut guard = started_gate.0.lock().unwrap();
            while !*guard {
                guard = started_gate.1.wait(guard).unwrap();
            }
        }

        // Start shutdown on another thread and confirm it blocks until startup completes cleanup.
        let shutdown_done = Arc::new(AtomicBool::new(false));
        let controller_for_shutdown = controller.clone();
        let shutdown_done_cb = shutdown_done.clone();
        let shutdown_thread = std::thread::spawn(move || {
            controller_for_shutdown.shutdown_synchronously();
            shutdown_done_cb.store(true, Ordering::SeqCst);
        });

        std::thread::sleep(Duration::from_millis(40));
        assert!(
            !shutdown_done.load(Ordering::SeqCst),
            "shutdown_synchronously must wait for in-flight startup cleanup"
        );

        {
            let mut rel = release_gate.0.lock().unwrap();
            *rel = true;
            release_gate.1.notify_all();
        }

        shutdown_thread.join().unwrap();
        assert!(shutdown_done.load(Ordering::SeqCst));
        assert!(host.shutdown_called.load(Ordering::SeqCst));
        assert!(controller.active_host().is_none());

        let recorded = wait_for_states(&states, |s| {
            matches!(s.last(), Some(HostLifecycleState::Stopped))
        });
        assert_eq!(recorded.last(), Some(&HostLifecycleState::Stopped));
    }

    #[test]
    fn restart_replaces_stopped_host_with_fresh_running_instance() {
        let controller = AppLifecycleController::<FakeHost>::new();
        let first = Arc::new(FakeHost {
            sync_status: SyncStatus::Running { port: 23333 },
            instance_id: "host-1".into(),
            shutdown_called: AtomicBool::new(false),
        });
        let second = Arc::new(FakeHost {
            sync_status: SyncStatus::Running { port: 23334 },
            instance_id: "host-2".into(),
            shutdown_called: AtomicBool::new(false),
        });
        let states = Arc::new((Mutex::new(Vec::new()), Condvar::new()));

        let s1 = states.clone();
        let f1 = first.clone();
        controller.start_with(
            move || Ok(f1),
            move |state| {
                let mut guard = s1.0.lock().unwrap();
                guard.push(state);
                s1.1.notify_all();
            },
        );
        wait_for_states(&states, |s| {
            matches!(
                s.last(),
                Some(HostLifecycleState::Running { app_instance_id, .. }) if app_instance_id == "host-1"
            )
        });
        assert!(controller.is_host_running());

        // Simulate failed storage migration leaving the active host stopped internally.
        first.shutdown();
        assert!(!controller.is_host_running());

        let s2 = states.clone();
        let f2 = second.clone();
        controller.restart_with(
            move || Ok(f2),
            move |state| {
                let mut guard = s2.0.lock().unwrap();
                guard.push(state);
                s2.1.notify_all();
            },
        );
        wait_for_states(&states, |s| {
            matches!(
                s.last(),
                Some(HostLifecycleState::Running { app_instance_id, .. }) if app_instance_id == "host-2"
            )
        });
        assert!(controller.is_host_running());
        assert_eq!(
            controller.active_host().unwrap().app_instance_id(),
            "host-2"
        );
        controller.shutdown_synchronously();
        assert!(second.shutdown_called.load(Ordering::SeqCst));
    }
}
