//! Windows MSIX `Windows.ApplicationModel.StartupTask` integration for packaged Store builds.

use std::io;

use windows::ApplicationModel::{StartupTask, StartupTaskState};
use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};
use windows::core::HSTRING;

/// Observed state of a packaged MSIX `StartupTask`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartupTaskStateKind {
    Enabled,
    EnabledByPolicy,
    DisabledByUser,
    DisabledByPolicy,
    Disabled,
}

impl StartupTaskStateKind {
    pub fn is_enabled(self) -> bool {
        matches!(self, Self::Enabled | Self::EnabledByPolicy)
    }
}

struct WinRtInitGuard;

impl Drop for WinRtInitGuard {
    fn drop(&mut self) {
        // SAFETY: Paired with a successful `RoInitialize` call on the same thread.
        unsafe { RoUninitialize() };
    }
}

/// Runs `op` on a WinRT multi-threaded apartment thread so blocking `IAsyncOperation::join`
/// never deadlocks an STA UI thread and always has WinRT initialized.
fn with_winrt_mta<T, F>(op: F) -> io::Result<T>
where
    T: Send + 'static,
    F: FnOnce() -> windows::core::Result<T> + Send + 'static,
{
    // SAFETY: `RoInitialize` is safe to call on any thread; paired with `RoUninitialize` via
    // `WinRtInitGuard` only when initialization succeeds.
    match unsafe { RoInitialize(RO_INIT_MULTITHREADED) } {
        Ok(()) => {
            let _guard = WinRtInitGuard;
            op().map_err(winrt_err_to_io)
        }
        Err(err) if err.code() == RPC_E_CHANGED_MODE => {
            // The caller thread is already initialized as STA; hop to a short-lived MTA thread so
            // synchronous `.join()` cannot stall an STA message pump.
            std::thread::spawn(move || {
                // SAFETY: Fresh worker thread with no prior apartment state.
                unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.map_err(winrt_err_to_io)?;
                let _guard = WinRtInitGuard;
                op().map_err(winrt_err_to_io)
            })
            .join()
            .map_err(|_| io::Error::other("WinRT StartupTask worker thread panicked"))?
        }
        Err(err) => Err(winrt_err_to_io(err)),
    }
}

fn winrt_err_to_io(err: windows::core::Error) -> io::Error {
    io::Error::other(err.to_string())
}

fn map_state(state: StartupTaskState) -> StartupTaskStateKind {
    match state {
        StartupTaskState::Enabled => StartupTaskStateKind::Enabled,
        StartupTaskState::EnabledByPolicy => StartupTaskStateKind::EnabledByPolicy,
        StartupTaskState::DisabledByUser => StartupTaskStateKind::DisabledByUser,
        StartupTaskState::DisabledByPolicy => StartupTaskStateKind::DisabledByPolicy,
        _ => StartupTaskStateKind::Disabled,
    }
}

/// Returns the current OS state of the packaged MSIX `StartupTask` identified by `task_id`.
pub fn query_startup_task_state(task_id: &str) -> io::Result<StartupTaskStateKind> {
    let task_id = task_id.to_owned();
    with_winrt_mta(move || {
        let task = StartupTask::GetAsync(&HSTRING::from(task_id))?.join()?;
        Ok(map_state(task.State()?))
    })
}

/// Returns whether the packaged MSIX `StartupTask` identified by `task_id` is currently enabled.
pub fn is_startup_task_enabled(task_id: &str) -> io::Result<bool> {
    query_startup_task_state(task_id).map(StartupTaskStateKind::is_enabled)
}

/// Attempts to enable the packaged MSIX `StartupTask` identified by `task_id`, returning the
/// resulting OS state (including `DisabledByUser` / `DisabledByPolicy` when the OS refuses).
pub fn enable_startup_task(task_id: &str) -> io::Result<StartupTaskStateKind> {
    let task_id = task_id.to_owned();
    with_winrt_mta(move || {
        let task = StartupTask::GetAsync(&HSTRING::from(task_id))?.join()?;
        let current = task.State()?;
        let final_state = if current == StartupTaskState::Disabled {
            task.RequestEnableAsync()?.join()?
        } else {
            current
        };
        Ok(map_state(final_state))
    })
}

/// Attempts to disable the packaged MSIX `StartupTask` identified by `task_id`, returning the
/// resulting OS state (including `EnabledByPolicy` when Group Policy forbids disabling).
pub fn disable_startup_task(task_id: &str) -> io::Result<StartupTaskStateKind> {
    let task_id = task_id.to_owned();
    with_winrt_mta(move || {
        let task = StartupTask::GetAsync(&HSTRING::from(task_id))?.join()?;
        let current = task.State()?;
        if current == StartupTaskState::Enabled {
            task.Disable()?;
            Ok(map_state(task.State()?))
        } else {
            Ok(map_state(current))
        }
    })
}
