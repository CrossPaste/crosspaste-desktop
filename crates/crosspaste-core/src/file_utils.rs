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
use std::path::Path;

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
}
