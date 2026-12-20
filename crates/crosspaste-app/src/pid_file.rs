//! PID file service (`crosspaste.pid`), ported from Kotlin `DesktopPidFileService`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::persist::OneFilePersist;

/// Same filename and location (`user_dir`) as Kotlin `DesktopPidFileService.PID_FILE_NAME`.
pub const PID_FILE_NAME: &str = "crosspaste.pid";

/// Reads `<user_dir>/crosspaste.pid` if present and non-empty (Kotlin `CrossPaste.readRunningPid`).
pub fn read_running_pid(user_dir: &Path) -> Option<String> {
    let text = fs::read_to_string(user_dir.join(PID_FILE_NAME)).ok()?;
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

pub struct DesktopPidFileService {
    path: PathBuf,
    written: bool,
}

impl DesktopPidFileService {
    pub fn new(user_dir: &Path) -> Self {
        Self {
            path: user_dir.join(PID_FILE_NAME),
            written: false,
        }
    }

    #[allow(dead_code)]
    pub fn pid_file_path(&self) -> &Path {
        &self.path
    }

    pub fn start(&mut self) -> io::Result<()> {
        let pid = std::process::id().to_string();
        OneFilePersist::new(self.path.clone()).save_bytes(pid.as_bytes())?;
        self.written = true;
        tracing::info!(path = %self.path.display(), %pid, "PID file written");
        Ok(())
    }

    /// Removes `crosspaste.pid` only when this service wrote it, so a second instance or a
    /// failed startup that never wrote the file never removes another instance's PID file.
    pub fn stop(&mut self) {
        if !self.written {
            return;
        }
        self.written = false;
        match fs::remove_file(&self.path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                tracing::warn!(
                    path = %self.path.display(),
                    %error,
                    "Failed to remove PID file"
                );
            }
        }
    }
}

impl Drop for DesktopPidFileService {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_current_pid_and_deletes_on_stop() {
        let dir = tempfile::tempdir().unwrap();
        let mut service = DesktopPidFileService::new(dir.path());

        service.start().unwrap();
        assert_eq!(
            fs::read_to_string(service.pid_file_path()).unwrap(),
            std::process::id().to_string()
        );

        service.stop();
        assert!(!service.pid_file_path().exists());
    }

    #[test]
    fn stop_without_start_does_not_delete_existing_pid_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(PID_FILE_NAME);
        fs::write(&path, "99999").unwrap();

        {
            let mut service = DesktopPidFileService::new(dir.path());
            service.stop();
        }

        assert_eq!(fs::read_to_string(&path).unwrap(), "99999");
    }

    #[test]
    fn drop_removes_written_pid_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(PID_FILE_NAME);
        {
            let mut service = DesktopPidFileService::new(dir.path());
            service.start().unwrap();
            assert!(path.exists());
        }
        assert!(!path.exists());
    }

    #[test]
    fn read_running_pid_handles_missing_blank_and_valid_files() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read_running_pid(dir.path()), None);

        let path = dir.path().join(PID_FILE_NAME);
        fs::write(&path, "   \n").unwrap();
        assert_eq!(read_running_pid(dir.path()), None);

        fs::write(&path, " 4242 \n").unwrap();
        assert_eq!(read_running_pid(dir.path()), Some("4242".into()));
    }
}
