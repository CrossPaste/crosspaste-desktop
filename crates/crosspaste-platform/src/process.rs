//! Operating system process-group signaling and process liveness helpers.

/// Sends `SIGKILL` to the Unix process group `pgid == pid` created via `process_group(0)`.
#[cfg(unix)]
pub fn kill_process_group(pid: u32) {
    if let Ok(pgid) = i32::try_from(pid)
        && pgid > 0
    {
        // SAFETY: Caller passes the PID of a child process spawned in its own process group.
        unsafe {
            libc::kill(-pgid, libc::SIGKILL);
        }
    }
}

/// Checks whether a Windows process identified by `pid` is still active (`STILL_ACTIVE`).
#[cfg(windows)]
pub fn is_process_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    // SAFETY: Standard Win32 query on the target PID; handle is always closed before returning.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return false;
        }
        let mut exit_code: u32 = 0;
        let ok = GetExitCodeProcess(handle, &mut exit_code);
        CloseHandle(handle);
        ok != 0 && exit_code == STILL_ACTIVE as u32
    }
}

/// Force-terminates a Windows process identified by `pid` (best-effort cleanup).
#[cfg(windows)]
pub fn force_terminate_process(pid: u32) {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};

    // SAFETY: Standard Win32 termination on the target PID; handle is always closed before returning.
    unsafe {
        let handle = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if !handle.is_null() {
            TerminateProcess(handle, 1);
            CloseHandle(handle);
        }
    }
}

/// RAII wrapper around a Windows Job Object configured with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`.
///
/// Assigning a spawned service plugin process to this job ensures the OS kernel terminates the
/// entire plugin process tree if the host exits or crashes unexpectedly.
#[cfg(windows)]
pub struct ChildJobObject {
    handle: std::sync::Mutex<isize>,
}

#[cfg(windows)]
impl ChildJobObject {
    pub fn assign_pid(pid: u32) -> std::io::Result<Self> {
        use std::ffi::c_void;
        use std::mem::size_of;
        use std::ptr::null;

        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        };
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
        };

        // SAFETY: Win32 handles are checked for null, error returns close every opened handle,
        // and the owned job handle is stored as an integer inside a Mutex and closed on Drop.
        unsafe {
            let job = CreateJobObjectW(null(), null());
            if job.is_null() {
                return Err(std::io::Error::last_os_error());
            }

            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let configured = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast::<c_void>(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if configured == 0 {
                let err = std::io::Error::last_os_error();
                CloseHandle(job);
                return Err(err);
            }

            let process = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
            if process.is_null() {
                let err = std::io::Error::last_os_error();
                CloseHandle(job);
                return Err(err);
            }

            let assigned = AssignProcessToJobObject(job, process);
            let assign_err = if assigned == 0 {
                Some(std::io::Error::last_os_error())
            } else {
                None
            };
            CloseHandle(process);

            if let Some(err) = assign_err {
                CloseHandle(job);
                return Err(err);
            }

            Ok(Self {
                handle: std::sync::Mutex::new(job as isize),
            })
        }
    }

    pub fn terminate(&self) {
        use windows_sys::Win32::Foundation::HANDLE;
        use windows_sys::Win32::System::JobObjects::TerminateJobObject;

        let guard = self
            .handle
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if *guard != 0 {
            // SAFETY: `guard` keeps the live job handle from being closed while held.
            unsafe {
                TerminateJobObject(*guard as HANDLE, 1);
            }
        }
    }
}

#[cfg(windows)]
impl Drop for ChildJobObject {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};

        let mut guard = self
            .handle
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let raw = *guard;
        *guard = 0;
        if raw != 0 {
            // SAFETY: `raw` is closed exactly once when `ChildJobObject` is dropped.
            unsafe {
                CloseHandle(raw as HANDLE);
            }
        }
    }
}
