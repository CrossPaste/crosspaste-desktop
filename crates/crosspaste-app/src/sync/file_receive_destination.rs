//! Selects the external destination for incoming HTTP file transfers and records what
//! each receive creates there.
//!
//! As in Kotlin, received files land directly in the destination and a collision is
//! renamed to `name(1).ext`. Only the received files are written there. The ownership
//! record lives in managed storage, in the receive directory the row names.

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

use crosspaste_core::paste::{PasteData, PasteItem, properties::SYNC_TO_DOWNLOAD};
use crosspaste_storage::paste::SqlPasteDao;
use crosspaste_storage::paste::files::{
    ExternalReceiveKind, external_record_directory, safe_storage_component,
};
use crosspaste_storage::path::UserDataPathProvider;
use serde_json::{Value, json};

use crate::concurrency::lock;
use crate::{config::AppConfig, paths::downloads_dir};

/// Lists the destination and the entries the receive created there.
const LANDING_RECORD: &str = ".crosspaste-landing";

/// Held while a receive picks free names and creates them, so two receives in this
/// process never pick the same name.
static CLAIM: Mutex<()> = Mutex::new(());

#[derive(Clone)]
pub(super) struct FileReceiveDestination {
    max_backup_bytes: i64,
    configured: Option<PathBuf>,
    downloads: Option<PathBuf>,
    config_manager:
        std::sync::Arc<std::sync::OnceLock<std::sync::Arc<crate::config::ConfigManager>>>,
}

impl FileReceiveDestination {
    pub(super) fn new(config: &AppConfig) -> Self {
        Self {
            max_backup_bytes: config.max_backup_file_size.saturating_mul(1024 * 1024),
            configured: (!config.large_file_destination_path.trim().is_empty())
                .then(|| PathBuf::from(&config.large_file_destination_path)),
            downloads: downloads_dir().ok(),
            config_manager: std::sync::Arc::new(std::sync::OnceLock::new()),
        }
    }

    pub(super) fn with_config_manager(
        self,
        config_manager: std::sync::Arc<crate::config::ConfigManager>,
    ) -> Self {
        let _ = self.config_manager.set(config_manager);
        self
    }

    pub(super) fn attach_config_manager(
        &self,
        config_manager: &std::sync::Arc<crate::config::ConfigManager>,
    ) {
        let _ = self.config_manager.set(config_manager.clone());
    }

    fn live_max_backup_bytes(&self) -> i64 {
        self.config_manager
            .get()
            .map_or(self.max_backup_bytes, |m| {
                m.current().max_backup_file_size.saturating_mul(1024 * 1024)
            })
    }

    fn live_configured(&self) -> Option<PathBuf> {
        if let Some(manager) = self.config_manager.get() {
            let cfg = manager.current();
            let trimmed = cfg.large_file_destination_path.trim();
            (!trimmed.is_empty()).then(|| PathBuf::from(trimmed))
        } else {
            self.configured.clone()
        }
    }

    #[cfg(test)]
    pub(super) fn with_downloads(mut self, downloads: PathBuf) -> Self {
        self.downloads = Some(downloads);
        self
    }

    /// Selects and binds an external landing when `paste` requires external storage, returning
    /// `Ok(None)` when the receive should land in managed storage instead. Directories created in
    /// managed storage for the ownership record are appended to `created_directories`.
    pub(super) fn prepare_landing(
        &self,
        paste: &mut PasteData,
        dao: &SqlPasteDao,
        kind: ExternalReceiveKind,
        created_directories: &mut Vec<PathBuf>,
    ) -> io::Result<Option<ExternalLanding>> {
        let paths = dao.user_data_path_provider();
        let Some(base) = self.select(paste, paths)? else {
            return Ok(None);
        };
        let record = external_record_directory(paste, paths, kind)
            .ok_or_else(|| invalid("file receive has no file item"))?;
        let _claim = lock(&CLAIM);
        // The record exists before the row names the destination. Until then a restart
        // treats the row as a managed receive and removes the same directory.
        ensure_directory(record.clone(), created_directories)?;
        let landing = ExternalLanding::create(&record, base)?;
        let mut taken = HashSet::new();
        let destination = landing
            .base
            .to_str()
            .expect("external destination checked as UTF-8")
            .to_owned();
        if !dao
            .bind_external_file_receive(paste, &destination, &mut |name| {
                available_name(&landing.base, name, &mut taken)
            })
            .map_err(io::Error::other)?
        {
            return Err(io::Error::other(
                "File receive no longer owns its loading row",
            ));
        }
        Ok(Some(landing))
    }

    pub(super) fn select(
        &self,
        paste: &PasteData,
        paths: &UserDataPathProvider,
    ) -> io::Result<Option<PathBuf>> {
        if !self.requires_external(paste) {
            return Ok(None);
        }
        if let Some(configured) = self.live_configured() {
            match configured
                .canonicalize()
                .and_then(|base| check_destination(&base, paths).map(|()| base))
            {
                Ok(base) => return Ok(Some(base)),
                Err(error) => tracing::warn!(path = %configured.display(), %error,
                    "Cannot use the configured file destination, trying Downloads"),
            }
        }
        let downloads = self
            .downloads
            .as_deref()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Downloads is unavailable"))?;
        let base = downloads_base(downloads, paths)?;
        check_destination(&base, paths)?;
        Ok(Some(base))
    }

    fn requires_external(&self, paste: &PasteData) -> bool {
        let Some(item @ (PasteItem::Files(files) | PasteItem::Images(files))) =
            &paste.paste_appear_item
        else {
            return false;
        };
        files.size > self.live_max_backup_bytes()
            || item
                .extra_info()
                .and_then(|extra| extra.get(SYNC_TO_DOWNLOAD))
                .is_some_and(|value| {
                    value.as_bool() == Some(true) || value.as_str() == Some("true")
                })
    }
}

/// Kotlin `FileUtils.resolveNonConflictFileName`: `name(1).ext`, `name(2).ext`, ... where
/// the extension starts at the last dot that is not the first character. Names already
/// picked for this paste are taken too, compared without case for case-insensitive volumes.
fn available_name(base: &Path, name: &str, taken: &mut HashSet<String>) -> String {
    let free = |candidate: &str, taken: &HashSet<String>| {
        !taken.contains(&candidate.to_lowercase())
            // Only an existing entry is a collision. Any other error, such as a name that
            // is too long, surfaces when the entry is created.
            && fs::symlink_metadata(base.join(candidate)).is_err()
    };
    let (stem, extension) = match name.rfind('.') {
        Some(dot) if dot > 0 => name.split_at(dot),
        _ => (name, ""),
    };
    let mut candidate = name.to_owned();
    let mut counter = 1u64;
    while !free(&candidate, taken) {
        candidate = format!("{stem}({counter}){extension}");
        counter += 1;
    }
    taken.insert(candidate.to_lowercase());
    candidate
}

/// The ownership record of one external receive.
pub(super) struct ExternalLanding {
    record: File,
    pub(super) base: PathBuf,
    pub(super) entries: Vec<PathBuf>,
}

impl ExternalLanding {
    fn create(directory: &Path, base: PathBuf) -> io::Result<Self> {
        let mut record = OpenOptions::new()
            .append(true)
            .create_new(true)
            .open(directory.join(LANDING_RECORD))?;
        writeln!(record, "{}", json!({ "base": base.to_str() }))?;
        record.sync_all()?;
        // Make the record durable before anything is created in the destination.
        #[cfg(unix)]
        for path in directory.ancestors().take(5) {
            File::open(path)?.sync_all()?;
        }
        Ok(Self {
            record,
            base,
            entries: Vec::new(),
        })
    }

    /// Record each created entry before writing file data, including children of directories.
    /// `identity` comes from the created entry itself.
    pub(super) fn record(&mut self, path: &Path, identity: &str) -> io::Result<()> {
        let top_level = path.parent() == Some(&self.base);
        let mut append = || {
            let name = path
                .strip_prefix(&self.base)
                .ok()
                .and_then(Path::to_str)
                .ok_or_else(|| invalid("external entry is outside its UTF-8 destination"))?
                .replace('\\', "/");
            writeln!(
                self.record,
                "{}",
                json!({ "name": name, "identity": identity })
            )?;
            if top_level {
                self.record.sync_all()?;
            }
            Ok(())
        };
        if let Err(error) = append() {
            // Best-effort removal of the empty slot while it still belongs to this receive.
            if path_identity(path).is_ok_and(|current| current == identity) {
                let _ = fs::remove_file(path).or_else(|_| fs::remove_dir(path));
            }
            return Err(error);
        }
        if top_level {
            self.entries.push(path.to_owned());
        }
        Ok(())
    }

    pub(super) fn sync_record(&self) -> io::Result<()> {
        self.record.sync_all()
    }
}

/// Remove what an unfinished external receive created, as named by the record in
/// `directory`. The caller deletes `directory` itself afterwards. An entry that was
/// replaced since it was recorded, or whose destination is gone, is left alone.
pub(super) fn release_landing(directory: &Path) -> io::Result<()> {
    let record = match fs::read_to_string(directory.join(LANDING_RECORD)) {
        Ok(record) => record,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let mut lines = record.lines().map(serde_json::from_str::<Value>);
    let Some(base) = lines
        .next()
        .and_then(Result::ok)
        .and_then(|header| header.get("base")?.as_str().map(PathBuf::from))
        .filter(|base| base.is_absolute())
    else {
        return Ok(());
    };
    let mut directories = HashSet::new();
    let mut owned = Vec::new();
    // Parents are recorded before children. A torn line or replaced directory never
    // authorizes cleanup of its descendants.
    for entry in lines.filter_map(Result::ok) {
        let (Some(name), Some(expected)) = (entry["name"].as_str(), entry["identity"].as_str())
        else {
            continue;
        };
        if !name.split('/').all(safe_storage_component) {
            continue;
        }
        let relative = Path::new(name);
        if relative
            .parent()
            .is_some_and(|parent| !parent.as_os_str().is_empty() && !directories.contains(parent))
        {
            continue;
        }
        let path = base.join(relative);
        let Some(is_dir) = owned_entry(&path, expected)? else {
            continue;
        };
        if is_dir {
            directories.insert(relative.to_owned());
        }
        owned.push((path, expected.to_owned()));
    }
    for (path, expected) in owned.into_iter().rev() {
        let Some(is_dir) = owned_entry(&path, &expected)? else {
            continue;
        };
        let removed = if is_dir {
            // A user may have placed another file in a directory created by the receive.
            fs::remove_dir(&path)
        } else {
            fs::remove_file(&path)
        };
        match removed {
            Err(error)
                if !matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::DirectoryNotEmpty
                ) =>
            {
                return Err(error);
            }
            _ => {}
        }
    }
    Ok(())
}

fn owned_entry(path: &Path, expected: &str) -> io::Result<Option<bool>> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    match path_identity(path) {
        Ok(current) if current == expected => Ok(Some(metadata.is_dir())),
        Ok(_) => {
            tracing::warn!(path = %path.display(), "Leaving a received entry that was replaced");
            Ok(None)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn downloads_base(downloads: &Path, paths: &UserDataPathProvider) -> io::Result<PathBuf> {
    let missing = match downloads.canonicalize() {
        Ok(base) => return Ok(base),
        Err(error) if error.kind() == io::ErrorKind::NotFound => error,
        Err(error) => return Err(error),
    };
    // Resolve symlinked ancestors before creating anything in the fallback location.
    for ancestor in downloads.ancestors().skip(1) {
        let parent = match ancestor.canonicalize() {
            Ok(parent) => parent,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        let suffix = downloads
            .strip_prefix(ancestor)
            .expect("Downloads ancestor");
        if !suffix
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid Downloads path",
            ));
        }
        let base = parent.join(suffix);
        check_outside_managed(&base, paths)?;
        fs::create_dir_all(&base)?;
        return base.canonicalize();
    }
    Err(missing)
}

fn check_outside_managed(base: &Path, paths: &UserDataPathProvider) -> io::Result<()> {
    if paths.contains(base) || base.to_str().is_none() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "external file destination must be outside managed storage and use UTF-8",
        ));
    }
    Ok(())
}

/// `base` is canonical. It must be a writable directory outside managed storage.
fn check_destination(base: &Path, paths: &UserDataPathProvider) -> io::Result<()> {
    check_outside_managed(base, paths)?;
    if !fs::metadata(base)?.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "external file destination is not a directory",
        ));
    }
    tempfile::tempfile_in(base)?;
    Ok(())
}

/// Obtain the identity from the opened handle, so a replacement between opening and
/// validating the path can never redirect a write.
#[cfg(unix)]
pub(super) fn file_identity(file: &File) -> io::Result<String> {
    Ok(unix_identity(&file.metadata()?))
}

#[cfg(unix)]
fn unix_identity(metadata: &fs::Metadata) -> String {
    use std::os::unix::fs::MetadataExt;

    // Birth time distinguishes a reused device/inode pair on filesystems that report it.
    let born = metadata
        .created()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or_else(|| "-".to_owned(), |age| age.as_nanos().to_string());
    format!("{}:{}:{born}", metadata.dev(), metadata.ino())
}

#[cfg(windows)]
pub(super) fn file_identity(file: &File) -> io::Result<String> {
    use std::os::windows::{fs::MetadataExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ID_INFO, FileIdInfo, GetFileInformationByHandleEx,
    };

    let mut info = FILE_ID_INFO::default();
    // SAFETY: the borrowed handle remains open and the API writes a FILE_ID_INFO
    // into the correctly sized writable buffer for the duration of the call.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            (&mut info as *mut FILE_ID_INFO).cast(),
            std::mem::size_of::<FILE_ID_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    if info.FileId.Identifier == [0; 16] {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "file ID unavailable",
        ));
    }
    Ok(format!(
        "{}:{:032x}:{}",
        info.VolumeSerialNumber,
        u128::from_be_bytes(info.FileId.Identifier),
        file.metadata()?.creation_time(),
    ))
}

#[cfg(not(any(unix, windows)))]
pub(super) fn file_identity(_file: &File) -> io::Result<String> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "file identity unavailable",
    ))
}

/// Identify a recorded path without following a replaced final path component.
#[cfg(unix)]
pub(super) fn path_identity(path: &Path) -> io::Result<String> {
    Ok(unix_identity(&fs::symlink_metadata(path)?))
}

#[cfg(windows)]
pub(super) fn path_identity(path: &Path) -> io::Result<String> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
    };

    let file = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    file_identity(&file)
}

#[cfg(not(any(unix, windows)))]
pub(super) fn path_identity(_path: &Path) -> io::Result<String> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "file identity unavailable",
    ))
}

/// The configured storage root may itself be a symlink. Never follow links in the
/// managed root or its four generated components below that root.
fn check_receive_directory(directory: &Path) -> io::Result<()> {
    for component in directory.ancestors().take(5) {
        match fs::symlink_metadata(component) {
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => return Err(invalid("managed file path is not a directory")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

pub(super) fn ensure_directory(
    directory: PathBuf,
    created_directories: &mut Vec<PathBuf>,
) -> io::Result<()> {
    check_receive_directory(&directory)?;
    let parent = directory
        .parent()
        .expect("a receive directory has a parent");
    fs::create_dir_all(
        parent
            .parent()
            .expect("a paste ID directory has a date parent"),
    )?;
    let new_parent = match fs::create_dir(parent) {
        Ok(()) => true,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => false,
        Err(error) => return Err(error),
    };
    let result = fs::create_dir(&directory);
    // If marker creation failed after creating the ID directory, track the empty
    // parent for cleanup as long as no preexisting marker was encountered.
    if result.is_ok()
        || (new_parent
            && result
                .as_ref()
                .is_err_and(|error| error.kind() != io::ErrorKind::AlreadyExists))
    {
        created_directories.push(directory);
    }
    result
}

pub(super) fn discard_file_receive(dao: &SqlPasteDao, id: i64, directories: &[PathBuf]) -> bool {
    for directory in directories {
        if let Err(error) = remove_receive_directory(directory) {
            tracing::warn!(id, %error, "Failed to remove unfinished received files");
            return false;
        }
    }
    if let Err(error) = dao.discard_file_receive(id) {
        tracing::warn!(id, %error, "Failed to discard unfinished file receive row");
        return false;
    }
    true
}

fn remove_receive_directory(directory: &Path) -> io::Result<()> {
    check_receive_directory(directory)?;
    // An external receive records what it created elsewhere. Remove that first, while
    // the record still exists to retry from.
    release_landing(directory)?;
    match fs::remove_dir_all(directory) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let parent = directory
        .parent()
        .expect("a receive directory has a paste ID parent");
    match fs::remove_dir(parent) {
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::DirectoryNotEmpty
            ) =>
        {
            Ok(())
        }
        result => result,
    }
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crosspaste_core::paste::create;

    fn paste(size: i64, flag: Option<serde_json::Value>) -> PasteData {
        let mut item = create::files(Vec::new(), None, Vec::new(), Default::default(), None);
        item.size = size;
        item.extra_info =
            flag.map(|value| [(SYNC_TO_DOWNLOAD.into(), value)].into_iter().collect());
        PasteData {
            paste_appear_item: Some(PasteItem::Files(item)),
            ..PasteData::default()
        }
    }

    #[test]
    fn external_storage_requires_a_larger_file_item_or_the_explicit_flag() {
        let destination = FileReceiveDestination::new(&AppConfig::default());
        let limit = 32 * 1024 * 1024;
        assert!(!destination.requires_external(&paste(limit - 1, None)));
        assert!(!destination.requires_external(&paste(limit, None)));
        assert!(destination.requires_external(&paste(limit + 1, None)));
        assert!(destination.requires_external(&paste(1, Some(true.into()))));
        assert!(destination.requires_external(&paste(1, Some("true".into()))));
        assert!(!destination.requires_external(&paste(1, Some(false.into()))));
    }

    #[test]
    fn missing_or_managed_destination_falls_back_without_recreating_it() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let managed = base.join("managed");
        let downloads = base.join("Downloads");
        let missing = base.join("unmounted");
        fs::create_dir(&managed).unwrap();
        fs::create_dir(&downloads).unwrap();
        let paths = UserDataPathProvider::new(managed.clone());
        let mut destination = FileReceiveDestination {
            max_backup_bytes: 0,
            configured: Some(missing.clone()),
            downloads: Some(downloads.clone()),
            config_manager: std::sync::Arc::new(std::sync::OnceLock::new()),
        };
        let p = paste(1, None);
        assert_eq!(
            destination.select(&p, &paths).unwrap(),
            Some(downloads.clone())
        );
        assert!(!missing.exists());

        destination.configured = Some(managed.clone());
        assert_eq!(
            destination.select(&p, &paths).unwrap(),
            Some(downloads.clone())
        );

        let file = base.join("not-a-directory");
        fs::write(&file, b"x").unwrap();
        destination.configured = Some(file);
        assert_eq!(
            destination.select(&p, &paths).unwrap(),
            Some(downloads.clone())
        );

        #[cfg(unix)]
        {
            let alias = base.join("alias");
            std::os::unix::fs::symlink(&managed, &alias).unwrap();
            destination.configured = Some(alias);
            assert_eq!(
                destination.select(&p, &paths).unwrap(),
                Some(downloads.clone())
            );
        }

        let custom = base.join("custom");
        fs::create_dir(&custom).unwrap();
        destination.configured = Some(custom.clone());
        assert_eq!(
            destination.select(&p, &paths).unwrap(),
            Some(custom.clone())
        );
        // Selecting writes nothing into either directory.
        assert!(fs::read_dir(&custom).unwrap().next().is_none());
        assert!(fs::read_dir(&downloads).unwrap().next().is_none());
        assert!(fs::read_dir(managed).unwrap().next().is_none());
    }

    #[test]
    fn default_destination_creates_missing_downloads() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let downloads = base.join("home/Downloads");
        let paths = UserDataPathProvider::new(base.join("managed"));
        let destination =
            FileReceiveDestination::new(&AppConfig::default()).with_downloads(downloads.clone());
        assert!(!downloads.exists());
        assert_eq!(
            destination
                .select(&paste(1, Some(true.into())), &paths)
                .unwrap(),
            Some(downloads.clone())
        );
        assert!(downloads.is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn missing_downloads_under_managed_storage_is_not_created() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let managed = base.join("managed");
        fs::create_dir(&managed).unwrap();
        let alias = base.join("alias");
        std::os::unix::fs::symlink(&managed, &alias).unwrap();
        let downloads = alias.join("missing/Downloads");
        let paths = UserDataPathProvider::new(managed.clone());
        let destination =
            FileReceiveDestination::new(&AppConfig::default()).with_downloads(downloads);
        assert_eq!(
            destination
                .select(&paste(1, Some(true.into())), &paths)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
        assert!(fs::read_dir(managed).unwrap().next().is_none());
    }

    #[test]
    fn collisions_are_renamed_like_kotlin() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        for existing in [
            "report.pdf",
            "report(1).pdf",
            ".bashrc",
            "archive.tar.gz",
            "folder",
        ] {
            fs::write(base.join(existing), b"user").unwrap();
        }
        let mut taken = HashSet::new();
        let mut name = |name| available_name(base, name, &mut taken);
        assert_eq!(name("fresh.txt"), "fresh.txt");
        assert_eq!(name("report.pdf"), "report(2).pdf");
        assert_eq!(name(".bashrc"), ".bashrc(1)");
        assert_eq!(name("archive.tar.gz"), "archive.tar(1).gz");
        assert_eq!(name("folder"), "folder(1)");
        // Two items of one paste can carry the same name, and volumes can ignore case.
        assert_eq!(name("FRESH.txt"), "FRESH(1).txt");
        assert_eq!(name("fresh.txt"), "fresh(2).txt");
    }

    #[test]
    fn release_removes_only_recorded_entries_that_were_not_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let destination = base.join("Downloads");
        let record = base.join("record");
        fs::create_dir(&destination).unwrap();
        fs::create_dir(&record).unwrap();
        let mut landing = ExternalLanding::create(&record, destination.clone()).unwrap();
        let identity = |path: &Path| path_identity(path).unwrap();

        let file = destination.join("big.apk");
        fs::write(&file, b"partial").unwrap();
        landing.record(&file, &identity(&file)).unwrap();
        let tree = destination.join("photos");
        fs::create_dir(&tree).unwrap();
        landing.record(&tree, &identity(&tree)).unwrap();
        let nested = tree.join("2026");
        fs::create_dir(&nested).unwrap();
        landing.record(&nested, &identity(&nested)).unwrap();
        let picture = nested.join("a.png");
        fs::write(&picture, b"a").unwrap();
        landing.record(&picture, &identity(&picture)).unwrap();
        let replaced = destination.join("notes.txt");
        fs::write(&replaced, b"partial").unwrap();
        landing.record(&replaced, &identity(&replaced)).unwrap();
        let unrecorded = destination.join("user.txt");
        fs::write(&unrecorded, b"user").unwrap();

        // The user replaced a received file with their own under the same name. Create the
        // replacement first so it cannot reuse the inode.
        let keep = destination.join("keep.tmp");
        fs::write(&keep, b"user").unwrap();
        fs::remove_file(&replaced).unwrap();
        fs::rename(&keep, &replaced).unwrap();

        release_landing(&record).unwrap();
        assert!(!file.exists());
        assert!(!tree.exists());
        assert_eq!(fs::read(&replaced).unwrap(), b"user");
        assert_eq!(fs::read(&unrecorded).unwrap(), b"user");
        // The destination holds nothing but files.
        assert!(!destination.join(LANDING_RECORD).exists());

        // A missing destination or record is not an error.
        fs::remove_dir_all(&destination).unwrap();
        release_landing(&record).unwrap();
        release_landing(&base.join("missing")).unwrap();
    }
}
