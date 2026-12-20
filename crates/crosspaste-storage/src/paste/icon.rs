//! Source application icons in Kotlin's shared storage layout.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crosspaste_core::paste::file_transfer_limits::MAX_ICON_SIZE;

use crate::path::{AppFileType, UserDataPathProvider};

// Serialize the size check and replacement if two writers repair the same
// path, including aliases on a case-insensitive filesystem.
static ICON_PUBLISH: Mutex<()> = Mutex::new(());

pub struct SourceIcon {
    root: PathBuf,
    device_dir: PathBuf,
    file: PathBuf,
}

impl SourceIcon {
    pub fn new(paths: &UserDataPathProvider, device: &str, source: &str) -> Option<Self> {
        if !safe_component(device) || !safe_component(source) {
            return None;
        }
        let root = paths.resolve(AppFileType::Icon);
        let device_dir = root.join(device);
        let file = device_dir.join(format!("{source}.png"));
        Some(Self {
            root,
            device_dir,
            file,
        })
    }

    pub fn is_cached(&self) -> io::Result<bool> {
        Ok(self
            .file_size()?
            .is_some_and(|size| check_size(size).is_ok()))
    }

    pub fn path(&self) -> &Path {
        &self.file
    }

    /// Resolves a cached source app icon path, checking the per-device layout
    /// (`icons/<device>/<source>.png`) first and falling back to the legacy shared layout
    /// (`icons/<source>.png`, matching Kotlin `UserDataPathProvider.findIconPath`) with the same
    /// path, symlink, and size validation.
    pub fn find_cached_path(
        paths: &UserDataPathProvider,
        device: &str,
        source: &str,
    ) -> Option<PathBuf> {
        if let Some(icon) = Self::new(paths, device, source)
            && icon.is_cached().unwrap_or(false)
        {
            return Some(icon.file);
        }
        if !safe_component(source) {
            return None;
        }
        let root = paths.resolve(AppFileType::Icon);
        let legacy_file = root.join(format!("{source}.png"));
        let is_valid = require_directory(&root)
            .and_then(|()| validated_regular_file_size(&legacy_file))
            .ok()
            .flatten()
            .is_some_and(|size| check_size(size).is_ok());
        is_valid.then_some(legacy_file)
    }

    pub fn read(&self) -> io::Result<Vec<u8>> {
        let size = self
            .file_size()?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "source icon is missing"))?;
        check_size(size)?;
        let mut bytes = Vec::with_capacity(size as usize);
        File::open(&self.file)?
            .take(MAX_ICON_SIZE as u64 + 1)
            .read_to_end(&mut bytes)?;
        check_size(bytes.len() as u64)?;
        Ok(bytes)
    }

    /// Publish a complete icon atomically. Keep existing regular files within the size limit
    /// and replace empty or oversized regular files.
    ///
    /// Call from a blocking context because this method writes and syncs a temporary file.
    pub fn store(&self, bytes: &[u8]) -> io::Result<()> {
        check_size(bytes.len() as u64)?;
        // The configured storage root may be a link. Its managed children may not.
        fs::create_dir_all(self.root.parent().expect("icons have a storage root"))?;
        for directory in [&self.root, &self.device_dir] {
            if let Err(error) = fs::create_dir(directory)
                && error.kind() != io::ErrorKind::AlreadyExists
            {
                return Err(error);
            }
            require_directory(directory)?;
        }
        let mut temp = tempfile::NamedTempFile::new_in(&self.device_dir)?;
        temp.write_all(bytes)?;
        temp.as_file().sync_all()?;
        let _publish = ICON_PUBLISH
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        match temp.persist_noclobber(&self.file) {
            Ok(_) => Ok(()),
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
                match self.file_size()? {
                    Some(size) if check_size(size).is_ok() => Ok(()),
                    // Leave the invalid entry in place until its complete replacement is ready.
                    Some(_) => error
                        .file
                        .persist(&self.file)
                        .map(drop)
                        .map_err(|e| e.error),
                    None => error
                        .file
                        .persist_noclobber(&self.file)
                        .map(drop)
                        .map_err(|e| e.error),
                }
            }
            Err(error) => Err(error.error),
        }
    }

    /// Publish a bundled icon atomically when missing or when its byte length differs from
    /// `bytes` (matching Kotlin `installCrossPasteSourceIcon` so upgrades refresh the logo).
    ///
    /// Call from a blocking context because this method writes and syncs a temporary file.
    pub fn store_if_size_differs(&self, bytes: &[u8]) -> io::Result<()> {
        let expected_size = bytes.len() as u64;
        check_size(expected_size)?;
        if let Some(existing_size) = self.file_size()?
            && existing_size == expected_size
        {
            return Ok(());
        }
        // The configured storage root may be a link. Its managed children may not.
        fs::create_dir_all(self.root.parent().expect("icons have a storage root"))?;
        for directory in [&self.root, &self.device_dir] {
            if let Err(error) = fs::create_dir(directory)
                && error.kind() != io::ErrorKind::AlreadyExists
            {
                return Err(error);
            }
            require_directory(directory)?;
        }
        let mut temp = tempfile::NamedTempFile::new_in(&self.device_dir)?;
        temp.write_all(bytes)?;
        temp.as_file().sync_all()?;
        let _publish = ICON_PUBLISH
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(existing_size) = self.file_size()?
            && existing_size == expected_size
        {
            return Ok(());
        }
        temp.persist(&self.file).map(drop).map_err(|e| e.error)
    }

    fn file_size(&self) -> io::Result<Option<u64>> {
        match require_directory(&self.root)
            .and_then(|()| require_directory(&self.device_dir))
            .and_then(|()| validated_regular_file_size(&self.file))
        {
            Ok(size) => Ok(size),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }
}

fn validated_regular_file_size(path: &Path) -> io::Result<Option<u64>> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if !metadata.is_file() || is_link(&metadata) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "icon is not a regular file",
        ));
    }
    Ok(Some(metadata.len()))
}

fn safe_component(value: &str) -> bool {
    if value.is_empty()
        || value == "."
        || value.contains("..")
        || value.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
        || value.chars().any(char::is_control)
    {
        return false;
    }
    if cfg!(windows) {
        let stem = value
            .split('.')
            .next()
            .unwrap()
            .trim_end()
            .to_ascii_uppercase();
        if value.ends_with([' ', '.'])
            || matches!(
                stem.as_str(),
                "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
            )
            || stem
                .strip_prefix("COM")
                .or_else(|| stem.strip_prefix("LPT"))
                .is_some_and(|number| {
                    matches!(
                        number,
                        "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                    )
                })
        {
            return false;
        }
    }
    true
}

fn require_directory(path: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.is_dir() && !is_link(&metadata) {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "managed icon directory is not a directory",
        ))
    }
}

#[cfg(windows)]
fn is_link(metadata: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;

    // FILE_ATTRIBUTE_REPARSE_POINT covers junctions as well as symbolic links.
    metadata.file_attributes() & 0x400 != 0
}

#[cfg(not(windows))]
fn is_link(metadata: &fs::Metadata) -> bool {
    metadata.is_symlink()
}

fn check_size(size: u64) -> io::Result<()> {
    if size == 0 {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "icon is empty"));
    }
    if size > MAX_ICON_SIZE as u64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "icon size is outside the transfer limit",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_icon_uses_kotlin_layout_and_keeps_a_cached_copy() {
        let temp = tempfile::tempdir().unwrap();
        let paths = UserDataPathProvider::new(temp.path().into());
        for invalid in [
            "",
            ".",
            "a..b",
            "../outside",
            "path/file",
            "path\\file",
            "C:drive",
            "a\0b",
        ] {
            assert!(
                SourceIcon::new(&paths, "peer", invalid).is_none(),
                "{invalid:?}"
            );
            assert!(
                SourceIcon::new(&paths, invalid, "Editor").is_none(),
                "{invalid:?}"
            );
        }
        let icon = SourceIcon::new(&paths, "peer", "Editor %").unwrap();
        assert!(!icon.is_cached().unwrap());
        assert!(!paths.resolve(AppFileType::Icon).exists());
        assert!(icon.store(&[]).is_err());
        icon.store(b"first").unwrap();
        icon.store(b"second").unwrap();
        assert_eq!(
            fs::read(temp.path().join("icons/peer/Editor %.png")).unwrap(),
            b"first"
        );
    }

    #[cfg(unix)]
    #[test]
    fn source_icon_refuses_links_inside_managed_storage() {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let external = outside.path().join("Editor.png");
        fs::write(&external, b"outside").unwrap();
        let paths = UserDataPathProvider::new(temp.path().into());
        let root = paths.resolve(AppFileType::Icon);
        let device = root.join("peer");
        let leaf = device.join("Editor.png");
        let icon = SourceIcon::new(&paths, "peer", "Editor").unwrap();
        symlink(outside.path(), &root).unwrap();
        assert!(icon.read().is_err());
        assert!(icon.store(b"new").is_err());
        fs::remove_file(&root).unwrap();
        fs::create_dir(&root).unwrap();
        symlink(outside.path(), &device).unwrap();
        assert!(icon.is_cached().is_err());
        assert!(icon.read().is_err());
        assert!(icon.store(b"new").is_err());
        fs::remove_file(&device).unwrap();
        fs::create_dir(&device).unwrap();
        symlink(&external, &leaf).unwrap();
        assert!(icon.is_cached().is_err());
        assert!(icon.read().is_err());
        assert!(icon.store(b"new").is_err());
        assert_eq!(fs::read(&external).unwrap(), b"outside");
    }

    #[test]
    fn find_cached_path_prefers_device_icon_and_falls_back_to_legacy() {
        let temp = tempfile::tempdir().unwrap();
        let paths = UserDataPathProvider::new(temp.path().into());
        let root = paths.resolve(AppFileType::Icon);
        fs::create_dir_all(&root).unwrap();

        // No icon yet.
        assert!(SourceIcon::find_cached_path(&paths, "peer", "Notes").is_none());

        // Legacy fallback (`icons/<source>.png`) is resolved when per-device icon is absent.
        let legacy = root.join("Notes.png");
        fs::write(&legacy, b"legacy-png").unwrap();
        assert_eq!(
            SourceIcon::find_cached_path(&paths, "peer", "Notes").as_deref(),
            Some(legacy.as_path())
        );

        // Per-device icon takes precedence over the legacy fallback.
        let device_icon = SourceIcon::new(&paths, "peer", "Notes").unwrap();
        device_icon.store(b"device-png").unwrap();
        assert_eq!(
            SourceIcon::find_cached_path(&paths, "peer", "Notes").as_deref(),
            Some(device_icon.path())
        );

        // Invalid path components are rejected.
        assert!(SourceIcon::find_cached_path(&paths, "peer", "../escape").is_none());

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let outside = tempfile::tempdir().unwrap();
            let external = outside.path().join("SymlinkApp.png");
            fs::write(&external, b"outside").unwrap();
            symlink(&external, root.join("SymlinkApp.png")).unwrap();
            assert!(SourceIcon::find_cached_path(&paths, "peer", "SymlinkApp").is_none());
        }
    }

    #[test]
    fn store_if_size_differs_installs_skips_same_size_and_updates_on_change() {
        let temp = tempfile::tempdir().unwrap();
        let paths = UserDataPathProvider::new(temp.path().into());
        let icon = SourceIcon::new(&paths, "local-dev", "CrossPaste").unwrap();

        icon.store_if_size_differs(b"v1-logo").unwrap();
        assert_eq!(icon.read().unwrap(), b"v1-logo");

        // Same byte length: skipped (matching Kotlin CrossPasteSourceIcon).
        icon.store_if_size_differs(b"v2-same").unwrap();
        assert_eq!(icon.read().unwrap(), b"v1-logo");

        // Different byte length: atomically replaced.
        icon.store_if_size_differs(b"v3-updated-logo").unwrap();
        assert_eq!(icon.read().unwrap(), b"v3-updated-logo");

        // Empty payload is rejected.
        assert!(icon.store_if_size_differs(&[]).is_err());

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let outside = tempfile::tempdir().unwrap();
            let external = outside.path().join("CrossPaste.png");
            fs::write(&external, b"outside").unwrap();
            fs::remove_file(icon.path()).unwrap();
            symlink(&external, icon.path()).unwrap();
            assert!(icon.store_if_size_differs(b"replacement-bytes").is_err());
            assert_eq!(fs::read(&external).unwrap(), b"outside");
        }
    }
}
