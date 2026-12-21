//! Port of Kotlin `UserDataPathProvider` (with `PathProvider`), the parts that find and delete
//! a paste's files: the storage roots, `deletePasteDirectories`, `FileUtils.createPasteRelativePath`,
//! and `isInside`. Placing received files, icons, and temp files come with sync.
//!
//! Kotlin reads the storage root from the config on every call; here it is fixed when the
//! provider is created, since Rust does not change the config at runtime yet. Kotlin's
//! `resolve` creates the root directory it returns (`autoCreate`); this one never does, because
//! only deleting uses it so far (see "Deleting a paste never creates directories" in
//! `docs/rewrite/divergences/data-and-storage.md`).

use std::borrow::Cow;
use std::path::{Component, Path, PathBuf};

use crosspaste_core::paste::{PasteCoordinate, PasteData, PasteItem};
use crosspaste_core::time::local_ymd;

/// Kotlin `AppFileType`, the variants with a directory of their own under the storage root.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppFileType {
    File,
    Image,
    Data,
    Html,
    OpenGraph,
    Rtf,
    Icon,
    Favicon,
    FileExtIcon,
    Video,
    Temp,
    Marketing,
    Plugin,
}

impl AppFileType {
    fn dir_name(self) -> &'static str {
        match self {
            AppFileType::File => "files",
            AppFileType::Image => "images",
            AppFileType::Data => "data",
            AppFileType::Html => "html",
            AppFileType::OpenGraph => "opengraph",
            AppFileType::Rtf => "rtf",
            AppFileType::Icon => "icons",
            AppFileType::Favicon => "favicon",
            AppFileType::FileExtIcon => "file_ext_icons",
            AppFileType::Video => "videos",
            AppFileType::Temp => "temp",
            AppFileType::Marketing => "marketing",
            AppFileType::Plugin => "plugins",
        }
    }
}

/// One calendar day in milliseconds, used for ±1-day timezone-shift fallback lookups/cleanup.
const DAY_MILLIS: i64 = 24 * 60 * 60 * 1000;
const EXTERNAL_RECEIVE_MARKERS: [&str; 2] = [".crosspaste-push", ".crosspaste-pull"];

/// The roots that lay files out per paste (`<appInstanceId>/<date>/<id>`).
const PASTE_DIRECTORY_FILE_TYPES: [AppFileType; 3] = [
    AppFileType::File,
    AppFileType::Image,
    AppFileType::OpenGraph,
];

pub struct UserDataPathProvider {
    storage_root: PathBuf,
}

impl UserDataPathProvider {
    /// `storage_root` is Kotlin `getUserDataPath()` (`crosspaste-app::paths::storage_root`).
    pub fn new(storage_root: PathBuf) -> Self {
        Self { storage_root }
    }

    /// Kotlin `getUserDataPath()`: the storage root.
    pub fn storage_root(&self) -> &Path {
        &self.storage_root
    }

    /// The directory of `app_file_type` under the storage root (not created).
    pub fn resolve(&self, app_file_type: AppFileType) -> PathBuf {
        self.storage_root.join(app_file_type.dir_name())
    }

    /// Whether a destination lies in managed storage, including when reached by an alias.
    pub fn contains(&self, path: &Path) -> bool {
        is_inside(path, &self.storage_root)
    }

    /// Deletes the managed-storage directories a paste owns: `<appInstanceId>/<date>/<id>`
    /// under each root that lays files out per paste. Paste ids are AUTOINCREMENT, so such a
    /// directory never holds another paste's files. This reclaims what deleting the listed
    /// files leaves behind: files of a copy that failed partway (its row still holds
    /// placeholder items), the FILE-side directory of files moved to IMAGE, and derived files
    /// older versions wrote next to an image.
    ///
    /// Only for deleting a whole paste: a plugin dropping one item must not take the directory
    /// its sibling items live in.
    pub fn delete_paste_directories(&self, paste_data: &PasteData) {
        self.delete_paste_directories_except(paste_data, &[]);
    }

    /// Like [`Self::delete_paste_directories`], but leaves intact any directory that contains one
    /// of `protected_paths` (for example, managed files still referenced by another active paste).
    pub fn delete_paste_directories_except(
        &self,
        paste_data: &PasteData,
        protected_paths: &[PathBuf],
    ) {
        if paste_data.id <= 0 {
            return;
        }
        let paste_coordinate = paste_data.paste_coordinate();
        let id = paste_data.id.to_string();
        let coordinate_dir = Path::new(&create_paste_relative_path(&paste_coordinate, "_"))
            .parent()
            .map(Path::to_path_buf);
        // The date in stored paths can differ from the coordinate's (updateCreateTime)
        let stored_dirs = paste_data
            .appear_items()
            .filter_map(|item| match item {
                PasteItem::Files(files) | PasteItem::Images(files) if files.base_path.is_none() => {
                    Some(&files.relative_path_list)
                }
                _ => None,
            })
            .flatten()
            .filter_map(|path| owned_managed_relative_segments(path, &paste_coordinate))
            .map(|segments| segments[..3].iter().collect::<PathBuf>());
        let mut paste_dirs: Vec<PathBuf> = Vec::new();
        for dir in coordinate_dir.into_iter().chain(stored_dirs) {
            if !paste_dirs.contains(&dir) {
                paste_dirs.push(dir);
            }
        }
        // Also check ±1-day coordinate directories so OpenGraph / external-receive artifacts remain
        // reclaimable if the system timezone shifted across midnight after creation.
        let mut tz_adjacent_dirs: Vec<PathBuf> = Vec::new();
        for delta in [-DAY_MILLIS, DAY_MILLIS] {
            let shifted = PasteCoordinate {
                id: paste_coordinate.id,
                app_instance_id: paste_coordinate.app_instance_id.clone(),
                create_time: paste_coordinate.create_time.saturating_add(delta),
            };
            if let Some(dir) = Path::new(&create_paste_relative_path(&shifted, "_"))
                .parent()
                .map(Path::to_path_buf)
                && !paste_dirs.contains(&dir)
                && !tz_adjacent_dirs.contains(&dir)
            {
                tz_adjacent_dirs.push(dir);
            }
        }
        for app_file_type in PASTE_DIRECTORY_FILE_TYPES {
            let root = self.resolve(app_file_type);
            if !root.exists() {
                continue;
            }
            for paste_dir in paste_dirs.iter().chain(tz_adjacent_dirs.iter()) {
                if paste_dir
                    .iter()
                    .any(|segment| segment == ".." || segment == ".")
                {
                    continue;
                }
                let target_dir = root.join(paste_dir);
                if std::fs::symlink_metadata(&target_dir).is_err() {
                    continue;
                }
                delete_path_under_except(&target_dir, &root, protected_paths);
            }
        }

        // Remove any exported `<temp>/<id>.rtf` preview file materialized when opening this paste.
        let temp_root = self.resolve(AppFileType::Temp);
        if let Ok(temp_meta) = std::fs::symlink_metadata(&temp_root)
            && temp_meta.is_dir()
            && !temp_meta.file_type().is_symlink()
        {
            let rtf_temp = temp_root.join(format!("{id}.rtf"));
            let rtf_protected = protected_paths
                .iter()
                .any(|protected| is_inside(&rtf_temp, protected));
            if !rtf_protected
                && let Ok(file_meta) = std::fs::symlink_metadata(&rtf_temp)
                && file_meta.is_file()
                && !file_meta.file_type().is_symlink()
            {
                let _ = std::fs::remove_file(&rtf_temp);
            }
        }
    }

    /// Best-effort relocation of coordinate-derived auxiliary directories (OpenGraph preview
    /// images and external-receive marker directories) when `update_create_time` moves a paste
    /// across a local-date boundary. Managed file/image payloads stay at their persisted
    /// `relativePathList` paths untouched.
    pub fn relocate_coordinate_auxiliary_dirs(&self, old: &PasteCoordinate, new: &PasteCoordinate) {
        if old.id <= 0
            || old.id != new.id
            || old.app_instance_id != new.app_instance_id
            || !is_normal_single_component(&old.app_instance_id)
        {
            return;
        }
        let old_date = local_ymd(old.create_time);
        let new_date = local_ymd(new.create_time);
        if old_date == new_date {
            return;
        }
        let id_str = old.id.to_string();

        // 1. OpenGraph preview directory: `opengraph/<app>/<old_date>/<id>` -> `<new_date>/<id>`.
        let og_root = self.resolve(AppFileType::OpenGraph);
        let old_og = og_root
            .join(&old.app_instance_id)
            .join(&old_date)
            .join(&id_str);
        let new_og = og_root
            .join(&old.app_instance_id)
            .join(&new_date)
            .join(&id_str);
        relocate_dir_strictly_under(&og_root, &old_og, &new_og);

        // 2. External-receive marker subdirectories under `files/` and `images/`.
        for file_type in [AppFileType::File, AppFileType::Image] {
            let root = self.resolve(file_type);
            let old_paste_dir = root
                .join(&old.app_instance_id)
                .join(&old_date)
                .join(&id_str);
            let new_paste_dir = root
                .join(&old.app_instance_id)
                .join(&new_date)
                .join(&id_str);
            let mut moved_any = false;
            for marker in EXTERNAL_RECEIVE_MARKERS {
                let old_marker = old_paste_dir.join(marker);
                let new_marker = new_paste_dir.join(marker);
                if relocate_dir_strictly_under(&root, &old_marker, &new_marker) {
                    moved_any = true;
                }
            }
            if moved_any {
                // Remove old `<id>` directory only if empty (managed files, if any, stay intact).
                let _ = std::fs::remove_dir(&old_paste_dir);
            }
        }
    }
}

fn relocate_dir_strictly_under(root: &Path, old_dir: &Path, new_dir: &Path) -> bool {
    let Ok(old_meta) = std::fs::symlink_metadata(old_dir) else {
        return false;
    };
    if !old_meta.is_dir() || old_meta.file_type().is_symlink() {
        return false;
    }
    if std::fs::symlink_metadata(new_dir).is_ok() {
        return false;
    }
    if !is_inside(old_dir, root)
        || is_inside(root, old_dir)
        || !is_inside(new_dir, root)
        || is_inside(root, new_dir)
    {
        return false;
    }
    let Some(new_parent) = new_dir.parent() else {
        return false;
    };
    if std::fs::create_dir_all(new_parent).is_err() {
        return false;
    }
    std::fs::rename(old_dir, new_dir).is_ok()
}

/// Kotlin `FileUtils.createPasteRelativePath`: `<appInstanceId>/<yyyy-MM-dd>/<id>/<fileName>`,
/// with the date of the paste's creation in the system time zone.
pub fn create_paste_relative_path(coordinate: &PasteCoordinate, file_name: &str) -> String {
    [
        coordinate.app_instance_id.as_str(),
        &local_ymd(coordinate.create_time),
        &coordinate.id.to_string(),
        file_name,
    ]
    .iter()
    .collect::<PathBuf>()
    .to_string_lossy()
    .into_owned()
}

/// A stored relative path as okio reads it: `/` and `\` both separate segments on every
/// platform, so a path stored on Windows resolves on macOS and Linux too.
pub(crate) fn stored_path_segments(path: &str) -> Vec<&str> {
    path.split(['/', '\\'])
        .filter(|segment| !segment.is_empty())
        .collect()
}

fn is_absolute_stored_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    path.starts_with(['/', '\\'])
        || Path::new(path).is_absolute()
        || (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
}

/// Win32 standard `MAX_PATH` directory budget (248 UTF-16 code units, leaving room for a child
/// 8.3/file name). Paths shorter than this are safe to pass to WinRT and Shell APIs without a
/// `\\?\` verbatim prefix.
const WINDOWS_MAX_STANDARD_DIR_UTF16_LEN: usize = 248;

/// Strips the Windows extended-length verbatim prefix (`\\?\` for drive paths and `\\?\UNC\` for
/// network shares), leaving device namespaces such as `\\?\Volume{...}` untouched.
pub fn strip_windows_verbatim_str(path: &str) -> Cow<'_, str> {
    if let Some(unc) = path.strip_prefix(r"\\?\UNC\") {
        return Cow::Owned(format!(r"\\{unc}"));
    }
    if let Some(rest) = path.strip_prefix(r"\\?\") {
        let bytes = rest.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            return Cow::Borrowed(rest);
        }
    }
    Cow::Borrowed(path)
}

/// Strips the Windows verbatim prefix from `path` only when the resulting standard Win32 path fits
/// within [`WINDOWS_MAX_STANDARD_DIR_UTF16_LEN`] UTF-16 code units.
pub fn strip_windows_verbatim_if_standard_str(path: &str) -> Cow<'_, str> {
    let stripped = strip_windows_verbatim_str(path);
    if stripped.as_ref() != path
        && stripped.encode_utf16().count() < WINDOWS_MAX_STANDARD_DIR_UTF16_LEN
    {
        stripped
    } else {
        Cow::Borrowed(path)
    }
}

/// Strips the Windows verbatim prefix from `path` on Windows when it names a standard Win32 drive
/// or UNC path within `MAX_PATH`, so paths persisted to SQLite and passed to WinRT / Shell APIs
/// (`StorageFile`, `SHParseDisplayName`, `ShellExecute`) remain usable. On non-Windows platforms
/// returns `path` unchanged.
pub fn normalize_windows_verbatim_path(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        match path.to_str() {
            Some(raw) => PathBuf::from(strip_windows_verbatim_if_standard_str(raw).into_owned()),
            None => path.to_path_buf(),
        }
    }
    #[cfg(not(windows))]
    {
        path.to_path_buf()
    }
}

/// Returns `true` when `path` is a single normal component on the current OS without NUL bytes.
pub(crate) fn is_normal_single_component(segment: &str) -> bool {
    if segment.is_empty() || segment == "." || segment == ".." || segment.contains('\0') {
        return false;
    }
    let mut components = Path::new(segment).components();
    matches!(
        (components.next(), components.next()),
        (Some(Component::Normal(_)), None)
    )
}

/// Returns the segments of `relative_path` when it is non-empty, not absolute, and contains only
/// normal components without `.` or `..` traversal.
pub(crate) fn safe_relative_segments(relative_path: &str) -> Option<Vec<&str>> {
    if is_absolute_stored_path(relative_path) || relative_path.contains('\0') {
        return None;
    }
    let segments = stored_path_segments(relative_path);
    if segments.is_empty()
        || segments
            .iter()
            .any(|segment| !is_normal_single_component(segment))
    {
        return None;
    }
    Some(segments)
}

/// Returns the segments of a local-OS reference `relative_path` (paired with an explicit
/// `basePath`). On Unix, splits only on `/` so POSIX filenames containing literal `\` or `:`
/// (such as `client\invoice.pdf` or `c:notes.txt`) remain intact; on Windows, splits on `/` and
/// `\` and rejects drive prefixes. Always rejects absolute paths, `.`, `..`, and NUL bytes.
pub(crate) fn safe_local_reference_segments(relative_path: &str) -> Option<Vec<&str>> {
    if relative_path.is_empty() || relative_path.contains('\0') {
        return None;
    }
    #[cfg(windows)]
    let segments: Vec<&str> = {
        if is_absolute_stored_path(relative_path) {
            return None;
        }
        stored_path_segments(relative_path)
    };
    #[cfg(not(windows))]
    let segments: Vec<&str> = {
        if relative_path.starts_with('/') || Path::new(relative_path).is_absolute() {
            return None;
        }
        relative_path
            .split('/')
            .filter(|segment| !segment.is_empty())
            .collect()
    };
    if segments.is_empty()
        || segments
            .iter()
            .any(|segment| !is_normal_single_component(segment))
    {
        return None;
    }
    Some(segments)
}

/// Kotlin `ownedManagedRelativeSegments`: returns the path segments of `relative_path` when it is
/// a safe relative managed-storage path owned by `owner_coordinate`
/// (`<appInstanceId>/<date>/<id>/<file...>`), or `None` if the path is absolute, traverses with
/// `.`/`..`, or belongs to another paste or device.
pub(crate) fn owned_managed_relative_segments<'a>(
    relative_path: &'a str,
    owner_coordinate: &PasteCoordinate,
) -> Option<Vec<&'a str>> {
    if owner_coordinate.id <= 0 {
        return None;
    }
    let segments = safe_relative_segments(relative_path)?;
    if segments.len() <= 3 {
        return None;
    }
    if segments[0] != owner_coordinate.app_instance_id
        || segments[2] != owner_coordinate.id.to_string()
    {
        return None;
    }
    Some(segments)
}

/// Deletes `path` (a directory with its contents) only when it lies strictly under `root`,
/// after resolving `..` and symbolic links. Paths stored in rows can come from other devices,
/// so a stored path that is absolute, climbs out with `..`, names a drive, or names the root
/// itself deletes nothing. A missing path is not an error; any failure is ignored, as Kotlin's
/// `FileUtils.deleteFile` is by its callers.
pub(crate) fn delete_file_under(path: &Path, root: &Path) {
    delete_path_under_except(path, root, &[]);
}

/// Deletes `path` strictly under `root`, preserving any entry in `protected_paths` and its
/// ancestor directories while recursively pruning all unprotected sibling files and
/// subdirectories inside a partially protected directory.
pub(crate) fn delete_path_under_except(path: &Path, root: &Path, protected_paths: &[PathBuf]) {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return;
    };
    if !is_inside(path, root) || is_inside(root, path) {
        return;
    }
    // If `path` itself is protected (or sits inside a protected ancestor), keep it intact.
    if protected_paths
        .iter()
        .any(|protected| is_inside(path, protected))
    {
        return;
    }
    let has_protected_descendant = protected_paths
        .iter()
        .any(|protected| is_inside(protected, path));
    if meta.is_dir() && has_protected_descendant {
        if let Ok(entries) = std::fs::read_dir(path) {
            for entry in entries.flatten() {
                delete_path_under_except(&entry.path(), root, protected_paths);
            }
        }
        let _ = std::fs::remove_dir(path);
        return;
    }
    let _ = if meta.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    };
}

/// Whether `child` is `parent` or under it, resolving existing symlinks (including through
/// existing ancestors when the leaf does not yet exist) and normalizing `..` lexically.
/// Compares case-insensitively on Windows and macOS, and case-sensitively on Linux.
pub fn is_inside(child: &Path, parent: &Path) -> bool {
    if child.as_os_str().is_empty() || parent.as_os_str().is_empty() {
        return false;
    }
    let canonical_child = normalize_dir_for_comparison(child);
    let canonical_parent = normalize_dir_for_comparison(parent);
    canonical_child.starts_with(&canonical_parent)
}

/// Normalizes `path` into a comparable directory prefix string with a trailing OS separator,
/// resolving existing symlink ancestors, normalizing `..`, stripping Windows `\\?\` prefixes,
/// and folding case only on case-insensitive desktop OSes (Windows and macOS).
pub fn normalize_dir_for_comparison(path: &Path) -> String {
    let canonical = canonicalize_best_effort(path);
    let raw = canonical.to_string_lossy();
    let stripped: Cow<'_, str> = if cfg!(windows) {
        strip_windows_verbatim_str(&raw)
    } else {
        raw
    };
    let mut text = if cfg!(windows) {
        stripped.replace('/', "\\")
    } else {
        stripped.into_owned()
    };
    if cfg!(any(windows, target_os = "macos")) {
        text = text.to_lowercase();
    }
    if !text.ends_with(std::path::MAIN_SEPARATOR) {
        text.push(std::path::MAIN_SEPARATOR);
    }
    text
}

/// Canonicalizes `path` if it exists; otherwise walks components left-to-right, canonicalizing as
/// far as ancestors exist on disk and resolving remaining `.`/`..` components lexically.
fn canonicalize_best_effort(path: &Path) -> PathBuf {
    if let Ok(canon) = std::fs::canonicalize(path) {
        return canon;
    }
    let mut acc = if matches!(
        path.components().next(),
        Some(Component::Prefix(_) | Component::RootDir)
    ) {
        PathBuf::new()
    } else if let Ok(cwd) = std::env::current_dir() {
        std::fs::canonicalize(&cwd).unwrap_or(cwd)
    } else {
        PathBuf::new()
    };
    let mut missing_depth = 0usize;
    for comp in path.components() {
        match comp {
            Component::Prefix(_) | Component::RootDir => {
                acc.push(comp.as_os_str());
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if missing_depth > 0 {
                    acc.pop();
                    missing_depth -= 1;
                } else if !acc.pop() && !acc.has_root() {
                    acc.push("..");
                }
            }
            Component::Normal(seg) => {
                acc.push(seg);
                if missing_depth == 0 {
                    if let Ok(canon) = std::fs::canonicalize(&acc) {
                        acc = canon;
                    } else {
                        missing_depth = 1;
                    }
                } else {
                    missing_depth += 1;
                }
            }
        }
    }
    acc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_verbatim_stripping_handles_drive_unc_volume_and_long_paths() {
        assert_eq!(
            strip_windows_verbatim_str(r"\\?\C:\Users\Alice\Downloads"),
            r"C:\Users\Alice\Downloads"
        );
        assert_eq!(
            strip_windows_verbatim_str(r"\\?\UNC\server\share\Downloads"),
            r"\\server\share\Downloads"
        );
        // Volume GUID device paths cannot drop `\\?\`.
        assert_eq!(
            strip_windows_verbatim_str(r"\\?\Volume{01234567-89ab-cdef-0123-456789abcdef}\dir"),
            r"\\?\Volume{01234567-89ab-cdef-0123-456789abcdef}\dir"
        );
        assert_eq!(
            strip_windows_verbatim_if_standard_str(r"\\?\C:\Users\Alice\Downloads"),
            r"C:\Users\Alice\Downloads"
        );
        // Ultra-long paths remain verbatim so Win32 APIs don't hit MAX_PATH.
        let long_path = format!(r"\\?\C:\{}", "a".repeat(260));
        assert_eq!(
            strip_windows_verbatim_if_standard_str(&long_path),
            long_path.as_str()
        );
    }

    #[test]
    fn is_inside_resolves_nonexistent_ancestor_symlinks_and_parent_traversal() {
        let base = tempfile::tempdir().unwrap();
        let root = base.path().join("root");
        std::fs::create_dir_all(&root).unwrap();

        assert!(
            !is_inside(&root.join("missing/../../outside"), &root),
            "non-existent traversal climbing out of root must not match"
        );
        assert!(is_inside(&root.join("missing/../inside"), &root));
        assert!(!is_inside(Path::new(""), &root));
        assert!(!is_inside(&root, Path::new("")));
        assert!(
            !is_inside(&root, Path::new("nonexistent-crosspaste-dir/..")),
            "relative path collapsing to cwd must not match filesystem root"
        );

        #[cfg(unix)]
        {
            let real_dir = base.path().join("real");
            std::fs::create_dir_all(&real_dir).unwrap();
            let link_dir = base.path().join("link");
            std::os::unix::fs::symlink(&real_dir, &link_dir).unwrap();
            // Even when `managed` itself has not been created yet, resolving through the
            // existing symlink ancestor recognizes containment.
            let uncreated_managed = link_dir.join("managed");
            let uncreated_child = real_dir.join("managed/Downloads");
            assert!(is_inside(&uncreated_child, &uncreated_managed));
        }

        #[cfg(target_os = "linux")]
        {
            let lower = base.path().join("data");
            let upper = base.path().join("Data");
            std::fs::create_dir_all(&lower).unwrap();
            std::fs::create_dir_all(&upper).unwrap();
            assert!(!is_inside(&upper, &lower));
        }
    }
}
