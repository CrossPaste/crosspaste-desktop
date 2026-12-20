//! Scoped Win32 COM initialization guard.

use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows::Win32::System::Com::{COINIT, CoInitializeEx, CoUninitialize};

/// Ensures COM is initialized on the current thread for the guard's lifetime.
///
/// If the thread already initialized COM with a different apartment model
/// (`RPC_E_CHANGED_MODE`), the guard succeeds without calling `CoUninitialize` on drop so the
/// existing owner's apartment stays intact.
pub(crate) struct ComGuard {
    should_uninit: bool,
}

impl ComGuard {
    pub(crate) fn init(coinit: COINIT) -> Option<Self> {
        // SAFETY: `CoInitializeEx` has no pointer preconditions and balances with `CoUninitialize`
        // only when it returns a success HRESULT (`S_OK` or `S_FALSE`).
        let hr = unsafe { CoInitializeEx(None, coinit) };
        if hr.is_ok() {
            Some(Self {
                should_uninit: true,
            })
        } else if hr == RPC_E_CHANGED_MODE {
            Some(Self {
                should_uninit: false,
            })
        } else {
            None
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            // SAFETY: Paired with a successful `CoInitializeEx` on this thread.
            unsafe { CoUninitialize() };
        }
    }
}
