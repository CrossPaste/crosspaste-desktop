//! Ports of the Kotlin `FileUtils` helpers the capture uses on local files (with the okio path
//! extensions `isDirectory` and `imageExtensions`), and of `FileInfoTreeBuilder`.
//!
//! Kotlin reads metadata through okio's `NioSystemFileSystem`, which does not follow symbolic
//! links, while hashing and copying open the path and so follow them. A link is therefore a
//! single file of the link's own size, hashed (or copied) as its target; a link to a directory,
//! or a dangling one, fails to hash and to copy. This port does the same, pinned by
//! `tests/kotlin_file_tree_golden.rs`.

use std::fs;
use std::io;
use std::path::{Component, Path, Prefix};

use indexmap::IndexMap;

use crate::codec;
use crate::paste::FileInfoTree;

/// Kotlin `imageExtensions`: the extensions the desktop previews as images.
pub const IMAGE_EXTENSIONS: [&str; 10] = [
    "png", "jpg", "jpeg", "gif", "bmp", "webp", "heic", "heif", "tiff", "svg",
];

/// Kotlin `FileUtils.canPreviewImage`.
pub fn can_preview_image(ext: &str) -> bool {
    IMAGE_EXTENSIONS.contains(&ext.to_lowercase().as_str())
}

/// Kotlin `FileUtils.getImageExtFromFileName`: the text after the last dot, when it is an
/// image extension.
pub fn get_image_ext_from_file_name(file_name: &str) -> Option<&str> {
    let index = file_name.rfind('.')?;
    let ext = &file_name[index + 1..];
    can_preview_image(ext).then_some(ext)
}

/// Kotlin `Path.isDirectory`: a directory itself, not a link to one.
fn is_directory(path: &Path) -> io::Result<bool> {
    Ok(fs::symlink_metadata(path)?.is_dir())
}

/// Kotlin `FileUtils.getFileInfoTree`.
pub fn get_file_info_tree(path: &Path) -> io::Result<FileInfoTree> {
    if is_directory(path)? {
        get_dir_file_info_tree(path)
    } else {
        get_single_file_info_tree(path)
    }
}

/// The children in okio's `Path` order: by the bytes of the name.
fn sorted_children(path: &Path) -> io::Result<Vec<fs::DirEntry>> {
    let mut children = fs::read_dir(path)?.collect::<io::Result<Vec<_>>>()?;
    children.sort_by(|a, b| {
        a.file_name()
            .as_encoded_bytes()
            .cmp(b.file_name().as_encoded_bytes())
    });
    Ok(children)
}

fn get_dir_file_info_tree(path: &Path) -> io::Result<FileInfoTree> {
    let mut builder = FileInfoTreeBuilder::default();
    for child in sorted_children(path)? {
        let tree = get_file_info_tree(&child.path())?;
        builder.add_file_info_tree(child.file_name().to_string_lossy().into_owned(), tree);
    }
    Ok(builder.build(path))
}

fn get_single_file_info_tree(path: &Path) -> io::Result<FileInfoTree> {
    let size = get_file_size(path);
    let hash = codec::hash_file(path)?;
    Ok(FileInfoTree::File { size, hash })
}

/// Resource bounds for [`get_file_info_tree_bounded`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileInfoTreeLimits {
    /// Maximum directory recursion depth relative to the root (`0` = root itself).
    pub max_depth: usize,
    /// Maximum total filesystem entries visited (files and directories combined, including root).
    pub max_entries: usize,
    /// Maximum size in bytes of any single regular file.
    pub max_single_file_bytes: u64,
    /// Maximum cumulative bytes hashed across the entire tree.
    pub max_total_bytes: u64,
}

/// Opens `path` for reading without following symbolic links or blocking on FIFOs on Unix.
fn open_regular_file_no_follow(path: &Path) -> io::Result<fs::File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
    }
    #[cfg(windows)]
    {
        // Windows `OpenOptions` does not offer a safe symlink-only no-follow flag because
        // `FILE_FLAG_OPEN_REPARSE_POINT` disables cloud-placeholder hydration (e.g. OneDrive
        // Files On-Demand). Paired with the pre-open `symlink_metadata` check and device-namespace
        // rejection, callers re-validate the opened handle's `file_type().is_file()`.
        fs::File::open(path)
    }
    #[cfg(not(any(unix, windows)))]
    {
        fs::File::open(path)
    }
}

fn is_windows_device_namespace(path: &Path) -> bool {
    matches!(
        path.components().next(),
        Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::DeviceNS(_))
    )
}

fn strip_trailing_path_separators(path: &Path) -> std::path::PathBuf {
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => parent.join(name),
        _ => path.to_path_buf(),
    }
}

/// Reads a regular, non-symlink UTF-8 file up to `max_bytes`, rejecting symlinks, directories,
/// FIFOs, device nodes, Windows device-namespace paths, and oversized files.
pub fn read_regular_file_to_string_bounded(path: &Path, max_bytes: u64) -> io::Result<String> {
    if is_windows_device_namespace(path) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("Special files are not supported: {}", path.display()),
        ));
    }
    let clean_path = strip_trailing_path_separators(path);
    let metadata = fs::symlink_metadata(&clean_path)?;
    let file_type = metadata.file_type();
    if file_type.is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("Symbolic links are not supported: {}", path.display()),
        ));
    }
    if !file_type.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("Special files are not supported: {}", path.display()),
        ));
    }
    if metadata.len() > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "File '{}' ({} bytes) exceeds maximum allowed size ({max_bytes} bytes)",
                path.display(),
                metadata.len()
            ),
        ));
    }
    let file = open_regular_file_no_follow(&clean_path)?;
    let open_meta = file.metadata()?;
    if !open_meta.file_type().is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("Special files are not supported: {}", path.display()),
        ));
    }
    if open_meta.len() > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "File '{}' ({} bytes) exceeds maximum allowed size ({max_bytes} bytes)",
                path.display(),
                open_meta.len()
            ),
        ));
    }
    let mut buf = Vec::with_capacity((open_meta.len() as usize).min(64 * 1024));
    let mut limited = io::Read::take(file, max_bytes.saturating_add(1));
    io::Read::read_to_end(&mut limited, &mut buf)?;
    if (buf.len() as u64) > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "File '{}' exceeds maximum allowed size ({max_bytes} bytes)",
                path.display()
            ),
        ));
    }
    String::from_utf8(buf).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

/// Bounded, symlink-rejecting variant of [`get_file_info_tree`] for local-IPC/MCP inputs.
///
/// Rejects symbolic links and special files (FIFOs, device nodes, sockets) both at the root and
/// inside subdirectories, and enforces depth, entry count, single-file byte, and total-byte caps.
/// Regular files and regular directory trees within `limits` produce the exact same
/// [`FileInfoTree`] sizes, ordering, and hashes as [`get_file_info_tree`].
pub fn get_file_info_tree_bounded(
    path: &Path,
    limits: FileInfoTreeLimits,
) -> io::Result<FileInfoTree> {
    if is_windows_device_namespace(path) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("Special files are not supported: {}", path.display()),
        ));
    }
    // Strip trailing path separators so POSIX `lstat` does not dereference a trailing-slash
    // symlink (e.g. `/tmp/link_to_dir/`).
    let root = strip_trailing_path_separators(path);
    let mut walk = BoundedTreeWalk {
        limits,
        entries: 0,
        total_bytes: 0,
    };
    walk.visit(&root, 0)
}

struct BoundedTreeWalk {
    limits: FileInfoTreeLimits,
    entries: usize,
    total_bytes: u64,
}

impl BoundedTreeWalk {
    fn visit(&mut self, path: &Path, depth: usize) -> io::Result<FileInfoTree> {
        if depth > self.limits.max_depth {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "Directory depth exceeds maximum allowed depth ({})",
                    self.limits.max_depth
                ),
            ));
        }
        if self.entries >= self.limits.max_entries {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "Directory tree exceeds maximum allowed entry count ({})",
                    self.limits.max_entries
                ),
            ));
        }
        self.entries += 1;

        let metadata = fs::symlink_metadata(path)?;
        let file_type = metadata.file_type();
        if file_type.is_symlink() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("Symbolic links are not supported: {}", path.display()),
            ));
        }
        if file_type.is_dir() {
            let remaining_entries = self.limits.max_entries.saturating_sub(self.entries);
            let mut children = Vec::new();
            for entry in fs::read_dir(path)? {
                let entry = entry?;
                if depth >= self.limits.max_depth {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!(
                            "Directory depth exceeds maximum allowed depth ({})",
                            self.limits.max_depth
                        ),
                    ));
                }
                if children.len() >= remaining_entries {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!(
                            "Directory tree exceeds maximum allowed entry count ({})",
                            self.limits.max_entries
                        ),
                    ));
                }
                children.push(entry);
            }
            children.sort_by(|a, b| {
                a.file_name()
                    .as_encoded_bytes()
                    .cmp(b.file_name().as_encoded_bytes())
            });
            let mut builder = FileInfoTreeBuilder::default();
            for child in children {
                let tree = self.visit(&child.path(), depth + 1)?;
                builder.add_file_info_tree(child.file_name().to_string_lossy().into_owned(), tree);
            }
            Ok(builder.build(path))
        } else if file_type.is_file() {
            let meta_len = metadata.len();
            let remaining_bytes = self.limits.max_total_bytes.saturating_sub(self.total_bytes);
            if meta_len > self.limits.max_single_file_bytes {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "File '{}' ({meta_len} bytes) exceeds maximum allowed single-file size ({} bytes)",
                        path.display(),
                        self.limits.max_single_file_bytes
                    ),
                ));
            }
            if meta_len > remaining_bytes {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "Total directory size exceeds maximum allowed limit ({} bytes)",
                        self.limits.max_total_bytes
                    ),
                ));
            }
            let file = open_regular_file_no_follow(path)?;
            let open_meta = file.metadata()?;
            if !open_meta.file_type().is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("Special files are not supported: {}", path.display()),
                ));
            }
            let open_len = open_meta.len();
            if open_len > self.limits.max_single_file_bytes {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "File '{}' ({open_len} bytes) exceeds maximum allowed single-file size ({} bytes)",
                        path.display(),
                        self.limits.max_single_file_bytes
                    ),
                ));
            }
            if open_len > remaining_bytes {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "Total directory size exceeds maximum allowed limit ({} bytes)",
                        self.limits.max_total_bytes
                    ),
                ));
            }
            let max_allowed = self.limits.max_single_file_bytes.min(remaining_bytes);
            let (bytes_read, hash) = codec::hash_reader_bounded(file, max_allowed)?;
            let size = i64::try_from(bytes_read).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidData, "File size overflows i64")
            })?;
            self.total_bytes = self.total_bytes.saturating_add(bytes_read);
            Ok(FileInfoTree::File { size, hash })
        } else {
            Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("Special files are not supported: {}", path.display()),
            ))
        }
    }
}

/// Kotlin `FileUtils.getFileSize`: the size without following a link, or 0 when unreadable.
pub fn get_file_size(path: &Path) -> i64 {
    fs::symlink_metadata(path).map_or(0, |metadata| metadata.len() as i64)
}

/// Kotlin `FileUtils.formatBytes`: formats a byte size using binary units (`B`, `KB`, `MB`,
/// `GB`, `TB`), truncating to one decimal place and omitting `.0` for exact integers.
pub fn format_bytes(bytes_size: i64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if bytes_size < 1024 {
        return format!("{bytes_size} B");
    }
    let mut value = bytes_size as f64;
    let mut unit_index = 0usize;
    while value >= 1024.0 && unit_index < UNITS.len() - 1 {
        value /= 1024.0;
        unit_index += 1;
    }
    let tenths = (value * 10.0) as i64;
    let whole = tenths / 10;
    let frac = tenths % 10;
    if frac == 0 {
        format!("{whole} {}", UNITS[unit_index])
    } else {
        format!("{whole}.{frac} {}", UNITS[unit_index])
    }
}

/// Kotlin `FileUtils.calculateTotalSizeWithLimit`: the size of the files under `paths`, which
/// stops counting once it is above `limit`. Unreadable paths count nothing.
pub fn calculate_total_size_with_limit(paths: &[impl AsRef<Path>], limit: i64) -> i64 {
    fn process(path: &Path, limit: i64, total: &mut i64) {
        if *total > limit {
            return;
        }
        let Ok(metadata) = fs::symlink_metadata(path) else {
            return;
        };
        if metadata.is_dir() {
            let Ok(children) = fs::read_dir(path) else {
                return;
            };
            for child in children.flatten() {
                process(&child.path(), limit, total);
                if *total > limit {
                    return;
                }
            }
        } else {
            *total += metadata.len() as i64;
        }
    }

    let mut total = 0;
    for path in paths {
        process(path.as_ref(), limit, &mut total);
        if total > limit {
            break;
        }
    }
    total
}

/// Kotlin `FileUtils.copyPath`: a file's bytes, or a directory's tree, to `dest`; existing
/// files are replaced and existing directories merged into. Only the content is copied (okio streams the bytes), never permissions or other
/// metadata.
pub fn copy_path(src: &Path, dest: &Path) -> io::Result<()> {
    if is_directory(src)? {
        copy_directory(src, dest)
    } else {
        copy_file(src, dest)
    }
}

/// okio `createDirectory(dest)`: an existing directory is reused.
fn create_directory(dest: &Path) -> io::Result<()> {
    match fs::create_dir(dest) {
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists && is_directory(dest)? => Ok(()),
        result => result,
    }
}

fn copy_directory(src: &Path, dest: &Path) -> io::Result<()> {
    create_directory(dest)?;
    for child in fs::read_dir(src)? {
        let child = child?;
        let new_src = src.join(child.file_name());
        let new_dest = dest.join(child.file_name());
        if is_directory(&new_src)? {
            copy_directory(&new_src, &new_dest)?;
        } else {
            copy_file(&new_src, &new_dest)?;
        }
    }
    Ok(())
}

/// okio `FileSystem.copy`: the source's bytes into `dest`, replacing it. A source that opens as
/// a directory (a link to one) fails before `dest` is created, as the JDK's file stream does.
fn copy_file(src: &Path, dest: &Path) -> io::Result<()> {
    let mut source = fs::File::open(src)?;
    if source.metadata()?.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::IsADirectory,
            format!("{} is a directory", src.display()),
        ));
    }
    let mut sink = fs::File::create(dest)?;
    io::copy(&mut source, &mut sink)?;
    Ok(())
}

/// Port of Kotlin `FileInfoTreeBuilder`: a directory's tree from its children, in the order
/// they are added. The hash is the hash of the children's hashes, or of the directory's name
/// when it has none.
#[derive(Debug, Default)]
pub struct FileInfoTreeBuilder {
    tree: IndexMap<String, FileInfoTree>,
    size: i64,
    hash_list: Vec<String>,
}

impl FileInfoTreeBuilder {
    pub fn add_file_info_tree(&mut self, name: String, file_info_tree: FileInfoTree) {
        self.size += file_info_tree.size();
        self.hash_list.push(file_info_tree.hash().to_owned());
        self.tree.insert(name, file_info_tree);
    }

    pub fn build(self, path: &Path) -> FileInfoTree {
        let hash = if self.hash_list.is_empty() {
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy())
                .unwrap_or_default();
            codec::hash_str(&name)
        } else {
            codec::hash_strings(&self.hash_list)
        };
        FileInfoTree::Dir {
            tree: self.tree,
            size: self.size,
            hash,
        }
    }
}

/// Ports of Kotlin `FileInfoTreeTest` (the builder) and `FileUtilsTest` (`copyPath`).
#[cfg(test)]
mod tests {
    use super::*;

    fn file(size: i64, hash: &str) -> FileInfoTree {
        FileInfoTree::File {
            size,
            hash: hash.into(),
        }
    }

    #[test]
    fn the_builder_sums_sizes_and_counts_files() {
        let mut builder = FileInfoTreeBuilder::default();
        builder.add_file_info_tree("a.txt".into(), file(100, "h1"));
        builder.add_file_info_tree("b.txt".into(), file(200, "h2"));
        let tree = builder.build(Path::new("/test"));
        assert!(!tree.is_file());
        assert_eq!(tree.size(), 300);
        assert_eq!(tree.count(), 2);
        assert_eq!(tree.hash(), codec::hash_strings(&["h1", "h2"]));
    }

    #[test]
    fn an_empty_directory_hashes_its_name() {
        let tree = FileInfoTreeBuilder::default().build(Path::new("/mydir"));
        assert!(!tree.is_file());
        assert_eq!(tree.size(), 0);
        assert_eq!(tree.hash(), codec::hash_str("mydir"));
    }

    #[test]
    fn one_child_hashes_its_hash() {
        let mut builder = FileInfoTreeBuilder::default();
        builder.add_file_info_tree("x.txt".into(), file(10, "hash_x"));
        assert_eq!(
            builder.build(Path::new("/dir")).hash(),
            codec::hash_str("hash_x")
        );
    }

    #[test]
    fn image_extensions() {
        assert!(can_preview_image("PNG"));
        assert!(!can_preview_image("txt"));
        assert_eq!(get_image_ext_from_file_name("a.b.JPG"), Some("JPG"));
        assert_eq!(get_image_ext_from_file_name("a.txt"), None);
        assert_eq!(get_image_ext_from_file_name("png"), None);
        assert_eq!(get_image_ext_from_file_name("a."), None);
    }

    #[test]
    fn format_bytes_matches_kotlin() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(500), "500 B");
        assert_eq!(format_bytes(1023), "1023 B");
        assert_eq!(format_bytes(1024), "1 KB");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_bytes(1024 * 1024), "1 MB");
        assert_eq!(format_bytes(1_863_330), "1.7 MB");
        assert_eq!(format_bytes(1024 * 1024 * 1024), "1 GB");
    }

    #[test]
    fn copy_path_copies_a_file_and_a_directory() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src.txt");
        fs::write(&src, "Hello, World!").unwrap();
        let dest = dir.path().join("dest.txt");
        copy_path(&src, &dest).unwrap();
        assert_eq!(fs::read_to_string(&dest).unwrap(), "Hello, World!");

        let src_dir = dir.path().join("srcDir");
        fs::create_dir_all(src_dir.join("sub")).unwrap();
        fs::write(src_dir.join("file1.txt"), "Content 1").unwrap();
        fs::write(src_dir.join("sub/file2.txt"), "Content 2").unwrap();
        let dest_dir = dir.path().join("destDir");
        copy_path(&src_dir, &dest_dir).unwrap();
        assert_eq!(
            fs::read_to_string(dest_dir.join("file1.txt")).unwrap(),
            "Content 1"
        );
        assert_eq!(
            fs::read_to_string(dest_dir.join("sub/file2.txt")).unwrap(),
            "Content 2"
        );
        copy_path(&src_dir, &dest_dir).unwrap();
        assert!(copy_path(&src_dir, &dest).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn copy_path_follows_a_link_to_a_file_and_fails_on_one_to_a_directory() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("target.txt"), "linked").unwrap();
        fs::create_dir(dir.path().join("targetDir")).unwrap();
        std::os::unix::fs::symlink("target.txt", dir.path().join("link")).unwrap();
        std::os::unix::fs::symlink("targetDir", dir.path().join("dirLink")).unwrap();

        let dest = dir.path().join("copy");
        copy_path(&dir.path().join("link"), &dest).unwrap();
        assert!(!fs::symlink_metadata(&dest).unwrap().is_symlink());
        assert_eq!(fs::read_to_string(&dest).unwrap(), "linked");
        assert!(copy_path(&dir.path().join("dirLink"), &dir.path().join("copyDir")).is_err());
        assert!(!dir.path().join("copyDir").exists());
    }

    #[test]
    fn bounded_file_info_tree_matches_golden_for_regular_trees_and_enforces_limits() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("bundle");
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::write(root.join("a.txt"), b"hello").unwrap();
        fs::write(root.join("sub/b.txt"), b"world!").unwrap();
        fs::write(root.join("sub/empty.txt"), b"").unwrap();

        let generous = FileInfoTreeLimits {
            max_depth: 4,
            max_entries: 16,
            max_single_file_bytes: 1024,
            max_total_bytes: 1024,
        };
        assert_eq!(
            get_file_info_tree_bounded(&root, generous).unwrap(),
            get_file_info_tree(&root).unwrap()
        );
        assert_eq!(
            get_file_info_tree_bounded(&root.join("a.txt"), generous).unwrap(),
            get_file_info_tree(&root.join("a.txt")).unwrap()
        );

        // Exceeds max_depth (root=0, sub=1, sub/b.txt=2 > 1).
        let err = get_file_info_tree_bounded(
            &root,
            FileInfoTreeLimits {
                max_depth: 1,
                ..generous
            },
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);

        // Exceeds max_entries (root + a.txt + sub + b.txt + empty.txt = 5 > 4).
        let err = get_file_info_tree_bounded(
            &root,
            FileInfoTreeLimits {
                max_entries: 4,
                ..generous
            },
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);

        // Exceeds max_single_file_bytes (b.txt is 6 bytes > 5).
        let err = get_file_info_tree_bounded(
            &root,
            FileInfoTreeLimits {
                max_single_file_bytes: 5,
                ..generous
            },
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);

        // Exceeds max_total_bytes (5 + 6 = 11 > 10).
        let err = get_file_info_tree_bounded(
            &root,
            FileInfoTreeLimits {
                max_total_bytes: 10,
                ..generous
            },
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }

    #[cfg(unix)]
    #[test]
    fn bounded_file_info_tree_rejects_symlinks_trailing_slash_symlinks_and_fifos() {
        let dir = tempfile::tempdir().unwrap();
        let target_file = dir.path().join("real.txt");
        fs::write(&target_file, b"payload").unwrap();
        let target_dir = dir.path().join("real_dir");
        fs::create_dir(&target_dir).unwrap();
        fs::write(target_dir.join("inside.txt"), b"inside").unwrap();

        let file_link = dir.path().join("file_link");
        std::os::unix::fs::symlink(&target_file, &file_link).unwrap();
        let dir_link = dir.path().join("dir_link");
        std::os::unix::fs::symlink(&target_dir, &dir_link).unwrap();

        let limits = FileInfoTreeLimits {
            max_depth: 8,
            max_entries: 64,
            max_single_file_bytes: 1024 * 1024,
            max_total_bytes: 1024 * 1024,
        };

        assert!(get_file_info_tree_bounded(&file_link, limits).is_err());
        assert!(get_file_info_tree_bounded(&dir_link, limits).is_err());
        // Trailing slash on a symlink to a directory must still be rejected.
        let trailing = format!("{}/", dir_link.display());
        assert!(get_file_info_tree_bounded(Path::new(&trailing), limits).is_err());

        // Symlink inside an otherwise normal directory must be rejected.
        let nested_dir = dir.path().join("with_symlink");
        fs::create_dir(&nested_dir).unwrap();
        fs::write(nested_dir.join("ok.txt"), b"ok").unwrap();
        std::os::unix::fs::symlink(&target_file, nested_dir.join("escape.txt")).unwrap();
        assert!(get_file_info_tree_bounded(&nested_dir, limits).is_err());

        // Named pipe (FIFO) must be rejected immediately without blocking.
        let fifo_path = dir.path().join("pipe.fifo");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo_path)
            .status()
            .expect("mkfifo should be available on Unix");
        assert!(status.success());
        assert!(get_file_info_tree_bounded(&fifo_path, limits).is_err());

        // FIFO inside a directory must also be rejected immediately without blocking.
        let fifo_dir = dir.path().join("with_fifo");
        fs::create_dir(&fifo_dir).unwrap();
        let nested_fifo = fifo_dir.join("inner.fifo");
        let status = std::process::Command::new("mkfifo")
            .arg(&nested_fifo)
            .status()
            .unwrap();
        assert!(status.success());
        assert!(get_file_info_tree_bounded(&fifo_dir, limits).is_err());

        // Direct open-layer guard (defends against TOCTOU swaps between `symlink_metadata` and
        // `open`): `O_NOFOLLOW` rejects symlinks and `O_NONBLOCK` never blocks on a writerless FIFO.
        assert!(open_regular_file_no_follow(&file_link).is_err());
        if let Ok(fifo_handle) = open_regular_file_no_follow(&fifo_path) {
            assert!(!fifo_handle.metadata().unwrap().file_type().is_file());
        }
    }

    #[test]
    fn read_regular_file_to_string_bounded_enforces_size_and_file_type_limits() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("small.json");
        fs::write(&file, "hello").unwrap();
        assert_eq!(
            read_regular_file_to_string_bounded(&file, 5).unwrap(),
            "hello"
        );
        assert_eq!(
            read_regular_file_to_string_bounded(&file, 4)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );

        let subdir = dir.path().join("dir");
        fs::create_dir(&subdir).unwrap();
        assert_eq!(
            read_regular_file_to_string_bounded(&subdir, 1024)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );

        #[cfg(unix)]
        {
            let link = dir.path().join("link.json");
            std::os::unix::fs::symlink(&file, &link).unwrap();
            assert_eq!(
                read_regular_file_to_string_bounded(&link, 1024)
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::InvalidInput
            );

            let fifo = dir.path().join("pipe.fifo");
            let status = std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .unwrap();
            assert!(status.success());
            assert_eq!(
                read_regular_file_to_string_bounded(&fifo, 1024)
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::InvalidInput
            );
        }
    }
}
