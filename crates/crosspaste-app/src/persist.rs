//! Port of `OneFilePersist`: one JSON file, written atomically, moved aside when corrupt.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde::de::DeserializeOwned;

/// Why a read produced no value.
#[derive(Debug)]
pub enum ReadError {
    /// The file could not be read. May be transient; never treat it as corruption.
    Io(io::Error),
    /// The file was read but does not decode. Kotlin: `SerializationException`.
    Corrupt(serde_json::Error),
}

pub struct OneFilePersist {
    path: PathBuf,
}

impl OneFilePersist {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn exists(&self) -> bool {
        self.path.exists()
    }

    /// `Ok(None)` when the file does not exist.
    pub fn read<T: DeserializeOwned>(&self) -> Result<Option<T>, ReadError> {
        if !self.exists() {
            return Ok(None);
        }
        let bytes = fs::read(&self.path).map_err(|e| ReadError::Io(self.context(e, "read")))?;
        // okio `readUtf8` replaces malformed bytes instead of failing.
        let text = String::from_utf8_lossy(&bytes);
        serde_json::from_str(&text)
            .map(Some)
            .map_err(ReadError::Corrupt)
    }

    pub fn save<T: Serialize>(&self, value: &T) -> io::Result<()> {
        let json = serde_json::to_vec(value).map_err(io::Error::other)?;
        self.save_bytes(&json)
    }

    /// Writes to a same-directory temp file, then renames it into place, so a crash or a
    /// full disk never leaves a truncated file at the target path.
    pub fn save_bytes(&self, bytes: &[u8]) -> io::Result<()> {
        self.write_atomically(bytes, false)
    }

    /// Like [`Self::save_bytes`], but on Unix the file is readable by its owner only (0600)
    /// from the moment it is created.
    pub fn save_private_bytes(&self, bytes: &[u8]) -> io::Result<()> {
        self.write_atomically(bytes, true)
    }

    fn write_atomically(&self, bytes: &[u8], private: bool) -> io::Result<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(|e| self.context(e, "create the parent of"))?;
        }
        let temp = self.sibling(&format!(".{:x}.tmp", temp_suffix()));
        let result = write_new(&temp, bytes, private).and_then(|()| fs::rename(&temp, &self.path));
        if result.is_err() {
            let _ = fs::remove_file(&temp);
        }
        result.map_err(|e| self.context(e, "write"))
    }

    /// Moves the file aside to `<name>.corrupt`, replacing an older backup.
    /// Returns the backup path, or `None` when there was no file.
    pub fn quarantine(&self) -> io::Result<Option<PathBuf>> {
        if !self.exists() {
            return Ok(None);
        }
        let target = self.sibling(".corrupt");
        fs::rename(&self.path, &target).map_err(|e| self.context(e, "quarantine"))?;
        Ok(Some(target))
    }

    /// Keeps the error kind, adds which file failed.
    fn context(&self, e: io::Error, action: &str) -> io::Error {
        io::Error::new(
            e.kind(),
            format!("failed to {action} {}: {e}", self.path.display()),
        )
    }

    fn sibling(&self, suffix: &str) -> PathBuf {
        let mut name = self.path.clone().into_os_string();
        name.push(suffix);
        PathBuf::from(name)
    }
}

fn write_new(path: &Path, bytes: &[u8], private: bool) -> io::Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    if private {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    #[cfg(not(unix))]
    let _ = private;
    options.open(path)?.write_all(bytes)
}

/// Unique enough to keep concurrent writers of the same path off each other's temp file.
fn temp_suffix() -> u128 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    nanos ^ (u128::from(std::process::id()) << 96)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct Payload {
        value: String,
    }

    fn payload(value: &str) -> Payload {
        Payload {
            value: value.to_string(),
        }
    }

    fn entries(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn save_writes_content_readable_by_read() {
        let dir = tempfile::tempdir().unwrap();
        let persist = OneFilePersist::new(dir.path().join("payload.json"));
        persist.save(&payload("hello")).unwrap();
        assert_eq!(persist.read::<Payload>().unwrap(), Some(payload("hello")));
        assert_eq!(
            fs::read_to_string(persist.path()).unwrap(),
            r#"{"value":"hello"}"#
        );
    }

    #[test]
    fn save_leaves_no_temp_file_behind() {
        let dir = tempfile::tempdir().unwrap();
        let persist = OneFilePersist::new(dir.path().join("payload.json"));
        persist.save(&payload("a")).unwrap();
        persist.save(&payload("b")).unwrap();
        assert_eq!(entries(dir.path()), ["payload.json"]);
    }

    #[test]
    fn save_creates_missing_parent_directories() {
        let dir = tempfile::tempdir().unwrap();
        let persist = OneFilePersist::new(dir.path().join("a/b/payload.json"));
        persist.save(&payload("x")).unwrap();
        assert_eq!(persist.read::<Payload>().unwrap(), Some(payload("x")));
    }

    #[test]
    fn exists_reflects_file_presence() {
        let dir = tempfile::tempdir().unwrap();
        let persist = OneFilePersist::new(dir.path().join("payload.json"));
        assert!(!persist.exists());
        persist.save(&payload("x")).unwrap();
        assert!(persist.exists());
    }

    #[test]
    fn read_missing_file_is_none() {
        let dir = tempfile::tempdir().unwrap();
        let persist = OneFilePersist::new(dir.path().join("payload.json"));
        assert!(matches!(persist.read::<Payload>(), Ok(None)));
    }

    #[test]
    fn read_invalid_json_is_corrupt() {
        let dir = tempfile::tempdir().unwrap();
        let persist = OneFilePersist::new(dir.path().join("payload.json"));
        persist.save_bytes(b"{ not valid json").unwrap();
        assert!(matches!(
            persist.read::<Payload>(),
            Err(ReadError::Corrupt(_))
        ));
    }

    #[test]
    fn read_directory_is_io_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("payload.json");
        fs::create_dir(&path).unwrap();
        let persist = OneFilePersist::new(path);
        assert!(matches!(persist.read::<Payload>(), Err(ReadError::Io(_))));
    }

    #[test]
    fn quarantine_moves_the_file_aside_preserving_its_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let persist = OneFilePersist::new(dir.path().join("payload.json"));
        persist.save_bytes(b"{ broken").unwrap();
        let backup = persist.quarantine().unwrap().unwrap();
        assert_eq!(backup, dir.path().join("payload.json.corrupt"));
        assert!(!persist.exists());
        assert_eq!(fs::read(&backup).unwrap(), b"{ broken");
    }

    #[test]
    fn quarantine_returns_none_when_there_is_no_file() {
        let dir = tempfile::tempdir().unwrap();
        let persist = OneFilePersist::new(dir.path().join("payload.json"));
        assert_eq!(persist.quarantine().unwrap(), None);
    }

    #[test]
    fn quarantine_replaces_an_existing_corrupt_backup() {
        let dir = tempfile::tempdir().unwrap();
        let persist = OneFilePersist::new(dir.path().join("payload.json"));
        fs::write(dir.path().join("payload.json.corrupt"), "old").unwrap();
        persist.save_bytes(b"new").unwrap();
        let backup = persist.quarantine().unwrap().unwrap();
        assert_eq!(fs::read_to_string(backup).unwrap(), "new");
    }

    #[test]
    fn failed_write_cleans_up_its_temp_file_and_propagates_the_error() {
        let dir = tempfile::tempdir().unwrap();
        // A non-empty directory at the target: the temp write succeeds, the rename fails.
        let target = dir.path().join("payload.json");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("occupant"), "keep").unwrap();
        let persist = OneFilePersist::new(&target);

        assert!(persist.save(&payload("hello")).is_err());
        assert_eq!(entries(dir.path()), ["payload.json"]);
        assert_eq!(fs::read_to_string(target.join("occupant")).unwrap(), "keep");
    }
}
