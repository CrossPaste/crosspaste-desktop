//! Single-instance lock (`app.lock`), ported from Kotlin `DesktopAppLaunch` (`AppLock`).
//!
//! Uses an OS advisory file lock (`std::fs::File::try_lock`) on `<user_dir>/app.lock`.
//! Acquired before loading the device key pair or opening SQLite so a second instance
//! never triggers a Keychain prompt or disturbs the running instance's files.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};

pub const LOCK_FILE_NAME: &str = "app.lock";

/// Outcome of attempting to acquire the single-instance lock (Kotlin `AppLockState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppLockState {
    pub acquired_lock: bool,
    pub first_launch: bool,
}

/// Process-wide single-instance lock backed by `<user_dir>/app.lock`.
pub struct AppLock {
    lock_path: PathBuf,
    file: Option<File>,
    reset_lock: bool,
}

impl AppLock {
    pub fn new(user_dir: &Path) -> Self {
        Self {
            lock_path: user_dir.join(LOCK_FILE_NAME),
            file: None,
            reset_lock: false,
        }
    }

    #[allow(dead_code)]
    pub fn lock_path(&self) -> &Path {
        &self.lock_path
    }

    /// Tries to acquire an exclusive lock on `app.lock` without blocking.
    ///
    /// `first_launch` is `true` only when this call created `app.lock` and acquired the lock.
    /// When `acquired_lock` is `false`, `first_launch` is always `false` (unlike Kotlin, which
    /// reports `!appLock.exists()` from before the open attempt).
    pub fn acquire_lock(&mut self) -> AppLockState {
        if self.file.is_some() {
            tracing::error!("Another instance of the application is already running.");
            return AppLockState {
                acquired_lock: false,
                first_launch: false,
            };
        }

        let (file, first_launch) = match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&self.lock_path)
        {
            Ok(file) => (file, true),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                match OpenOptions::new()
                    .create(true)
                    .write(true)
                    .truncate(false)
                    .open(&self.lock_path)
                {
                    Ok(file) => (file, false),
                    Err(error) => {
                        tracing::error!(
                            path = %self.lock_path.display(),
                            %error,
                            "Failed to create and lock file"
                        );
                        return AppLockState {
                            acquired_lock: false,
                            first_launch: false,
                        };
                    }
                }
            }
            Err(error) => {
                tracing::error!(
                    path = %self.lock_path.display(),
                    %error,
                    "Failed to create and lock file"
                );
                return AppLockState {
                    acquired_lock: false,
                    first_launch: false,
                };
            }
        };

        match file.try_lock() {
            Ok(()) => {
                self.file = Some(file);
                tracing::info!(
                    path = %self.lock_path.display(),
                    first_launch,
                    "Application lock acquired."
                );
                AppLockState {
                    acquired_lock: true,
                    first_launch,
                }
            }
            Err(TryLockError::WouldBlock) => {
                tracing::error!(
                    path = %self.lock_path.display(),
                    "Another instance of the application is already running."
                );
                AppLockState {
                    acquired_lock: false,
                    first_launch: false,
                }
            }
            Err(TryLockError::Error(error)) => {
                tracing::error!(
                    path = %self.lock_path.display(),
                    %error,
                    "Failed to create and lock file"
                );
                AppLockState {
                    acquired_lock: false,
                    first_launch: false,
                }
            }
        }
    }

    /// Releases the lock if held. If [`Self::reset_first_launch_flag`] was set, removes
    /// `app.lock` after closing the file handle so the next launch sees `first_launch == true`.
    pub fn release_lock(&mut self) {
        let Some(file) = self.file.take() else {
            return;
        };
        if let Err(error) = file.unlock() {
            tracing::error!(
                path = %self.lock_path.display(),
                %error,
                "Failed to release lock"
            );
        }
        // Close the handle before removing the file (required on Windows).
        drop(file);

        if self.reset_lock {
            self.reset_lock = false;
            match fs::remove_file(&self.lock_path) {
                Ok(()) => tracing::info!("Application lock released and reset."),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    tracing::info!("Application lock released and reset.");
                }
                Err(error) => {
                    tracing::error!(
                        path = %self.lock_path.display(),
                        %error,
                        "Failed to reset lock file"
                    );
                }
            }
        } else {
            tracing::info!("Application lock released.");
        }
    }

    /// Marks `app.lock` for deletion when [`Self::release_lock`] runs (Kotlin `resetFirstLaunchFlag`).
    ///
    /// Note: deleting after `unlock` + `drop` (required on Windows, matching Kotlin) leaves a
    /// brief window where another process could lock the old inode before unlink. Currently unused
    /// until UI onboarding needs it.
    #[allow(dead_code)]
    pub fn reset_first_launch_flag(&mut self) {
        self.reset_lock = true;
    }
}

impl Drop for AppLock {
    fn drop(&mut self) {
        self.release_lock();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Port of Kotlin `AppLockTest.testSingleInstanceLock`.
    #[test]
    fn single_instance_lock_rejects_second_holder() {
        let dir = tempfile::tempdir().unwrap();
        let mut first = AppLock::new(dir.path());
        let first_state = first.acquire_lock();
        assert_eq!(
            first_state,
            AppLockState {
                acquired_lock: true,
                first_launch: true,
            }
        );

        let mut second = AppLock::new(dir.path());
        let second_state = second.acquire_lock();
        assert_eq!(
            second_state,
            AppLockState {
                acquired_lock: false,
                first_launch: false,
            }
        );

        // Re-acquiring on the same holder must also fail without dropping the held lock.
        let duplicate = first.acquire_lock();
        assert_eq!(
            duplicate,
            AppLockState {
                acquired_lock: false,
                first_launch: false,
            }
        );
        assert!(!second.acquire_lock().acquired_lock);

        first.release_lock();
    }

    /// Port of Kotlin `AppLockTest.testLockRelease`.
    #[test]
    fn lock_can_be_reacquired_after_release() {
        let dir = tempfile::tempdir().unwrap();
        let mut lock = AppLock::new(dir.path());
        assert_eq!(
            lock.acquire_lock(),
            AppLockState {
                acquired_lock: true,
                first_launch: true,
            }
        );
        lock.release_lock();

        let mut next = AppLock::new(dir.path());
        assert_eq!(
            next.acquire_lock(),
            AppLockState {
                acquired_lock: true,
                first_launch: false,
            }
        );
        next.release_lock();
    }

    #[test]
    fn reset_first_launch_flag_deletes_lock_file_on_release() {
        let dir = tempfile::tempdir().unwrap();
        let mut lock = AppLock::new(dir.path());
        assert!(lock.acquire_lock().acquired_lock);
        assert!(lock.lock_path().exists());

        lock.reset_first_launch_flag();
        lock.release_lock();
        assert!(!lock.lock_path().exists());

        let mut next = AppLock::new(dir.path());
        assert_eq!(
            next.acquire_lock(),
            AppLockState {
                acquired_lock: true,
                first_launch: true,
            }
        );
    }

    #[test]
    fn dropping_lock_releases_it_for_the_next_instance() {
        let dir = tempfile::tempdir().unwrap();
        {
            let mut first = AppLock::new(dir.path());
            assert!(first.acquire_lock().acquired_lock);
        }

        let mut second = AppLock::new(dir.path());
        assert_eq!(
            second.acquire_lock(),
            AppLockState {
                acquired_lock: true,
                first_launch: false,
            }
        );
    }
}
