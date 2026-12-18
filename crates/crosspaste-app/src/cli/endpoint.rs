//! Discovery record (`cli-endpoint.json` / `cli-endpoint.dev.json`) for the local CLI server
//! (1:1 port of Kotlin `CliEndpointFile.kt`).

use std::fs;
use std::io;
#[cfg(not(windows))]
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tracing::warn;

use super::api::{CLI_DEV_ENDPOINT_FILE_NAME, CLI_ENDPOINT_FILE_NAME};

/// Discovery record written atomically by the running app once its CLI socket is ready and
/// deleted on shutdown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliEndpoint {
    pub pid: i64,
    pub socket_path: String,
    pub api_version: i32,
    pub app_instance_id: String,
    /// Per-instance bearer secret required when serving over loopback TCP (Windows).
    /// Omitted on Unix domain sockets where filesystem permissions enforce user isolation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_token: Option<String>,
}

/// Resolves the secondary `cli-endpoint.dev.json` pointer path for development (debug) builds
/// running against the repository's `.dev-data` directory, or `None` in release builds / isolated
/// test directories.
pub fn dev_cli_endpoint_pointer_path(primary_user_dir: &Path) -> Option<PathBuf> {
    if !cfg!(debug_assertions) || cfg!(test) {
        return None;
    }
    if crate::paths::user_data_dir_override().is_some() {
        return None;
    }
    if primary_user_dir != crate::paths::default_dev_data_dir() {
        return None;
    }
    let installed_dir = crate::paths::installed_default_user_dir().ok()?;
    if installed_dir == primary_user_dir {
        return None;
    }
    Some(installed_dir.join(CLI_DEV_ENDPOINT_FILE_NAME))
}

#[derive(Debug, Clone)]
pub struct CliEndpointFile {
    path: PathBuf,
    dev_pointer_path: Option<PathBuf>,
}

impl CliEndpointFile {
    pub fn new(user_dir: &Path, dev_pointer_path: Option<PathBuf>) -> Self {
        Self {
            path: user_dir.join(CLI_ENDPOINT_FILE_NAME),
            dev_pointer_path,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn dev_pointer_path(&self) -> Option<&Path> {
        self.dev_pointer_path.as_deref()
    }

    pub fn write(&self, endpoint: &CliEndpoint) -> io::Result<()> {
        write_atomically(&self.path, endpoint)?;
        if let Some(pointer) = &self.dev_pointer_path {
            if let Some(parent) = pointer.parent()
                && let Err(error) = fs::create_dir_all(parent)
            {
                warn!(%error, path = %pointer.display(), "Failed to create dir for dev CLI endpoint pointer");
                return Ok(());
            }
            if let Err(error) = write_atomically(pointer, endpoint) {
                warn!(%error, path = %pointer.display(), "Failed to write dev CLI endpoint pointer");
            }
        }
        Ok(())
    }

    pub fn delete(&self) {
        delete_quietly(&self.path);
        if let Some(pointer) = &self.dev_pointer_path {
            delete_quietly(pointer);
        }
    }
}

#[cfg(not(windows))]
fn write_atomically(path: &Path, endpoint: &CliEndpoint) -> io::Result<()> {
    let parent = path.parent().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "endpoint path has no parent")
    })?;
    fs::create_dir_all(parent)?;
    let encoded = serde_json::to_string_pretty(endpoint)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;

    let mut temp = tempfile::Builder::new()
        .prefix(CLI_ENDPOINT_FILE_NAME)
        .suffix(".tmp")
        .tempfile_in(parent)?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        temp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
    }

    temp.write_all(encoded.as_bytes())?;
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(windows)]
fn write_atomically(path: &Path, endpoint: &CliEndpoint) -> io::Result<()> {
    let parent = path.parent().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "endpoint path has no parent")
    })?;
    let encoded = serde_json::to_string_pretty(endpoint)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let tmp_path = parent.join(format!(
        "{CLI_ENDPOINT_FILE_NAME}.{}.{}.tmp",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    crosspaste_platform::os_fs::write_owner_only_atomic(path, &tmp_path, encoded.as_bytes())
}

fn delete_quietly(path: &Path) {
    if let Err(error) = fs::remove_file(path)
        && error.kind() != io::ErrorKind::NotFound
    {
        warn!(%error, path = %path.display(), "Failed to delete CLI endpoint file");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_and_deletes_primary_and_dev_pointer_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let primary_dir = dir.path().join("primary");
        let dev_pointer = dir
            .path()
            .join("installed")
            .join(CLI_DEV_ENDPOINT_FILE_NAME);
        let file = CliEndpointFile::new(&primary_dir, Some(dev_pointer.clone()));

        let endpoint = CliEndpoint {
            pid: 4242,
            socket_path: "/tmp/crosspaste-test/cli.sock".into(),
            api_version: 3,
            app_instance_id: "inst-1".into(),
            auth_token: None,
        };

        file.write(&endpoint).unwrap();
        let primary_read: CliEndpoint =
            serde_json::from_str(&fs::read_to_string(file.path()).unwrap()).unwrap();
        let dev_read: CliEndpoint =
            serde_json::from_str(&fs::read_to_string(&dev_pointer).unwrap()).unwrap();
        assert_eq!(primary_read, endpoint);
        assert_eq!(dev_read, endpoint);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(file.path()).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        file.delete();
        assert!(!file.path().exists());
        assert!(!dev_pointer.exists());
    }

    #[test]
    fn auth_token_omitted_when_none_and_serialized_when_present() {
        let unix_ep = CliEndpoint {
            pid: 123,
            socket_path: "/tmp/cli.sock".into(),
            api_version: 3,
            app_instance_id: "inst-unix".into(),
            auth_token: None,
        };
        let unix_json = serde_json::to_string(&unix_ep).unwrap();
        assert!(
            !unix_json.contains("authToken"),
            "Unix endpoint JSON must omit authToken for Kotlin wire compatibility: {unix_json}"
        );
        assert_eq!(
            serde_json::from_str::<CliEndpoint>(&unix_json).unwrap(),
            unix_ep
        );

        let tcp_ep = CliEndpoint {
            pid: 456,
            socket_path: "tcp://127.0.0.1:45678".into(),
            api_version: 3,
            app_instance_id: "inst-win".into(),
            auth_token: Some("deadbeef".into()),
        };
        let tcp_json = serde_json::to_string(&tcp_ep).unwrap();
        assert!(tcp_json.contains("\"authToken\":\"deadbeef\""));
        assert_eq!(
            serde_json::from_str::<CliEndpoint>(&tcp_json).unwrap(),
            tcp_ep
        );
    }
}
