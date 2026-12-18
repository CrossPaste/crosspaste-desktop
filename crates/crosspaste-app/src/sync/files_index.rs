//! Kotlin's file transfer limits and shared send/receive chunk layout.

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crosspaste_core::paste::file_transfer_limits::{
    MAX_CHUNK_COUNT, MAX_CHUNK_SIZE, MAX_SINGLE_FILE_SIZE, MAX_TOTAL_SIZE, MAX_TREE_DEPTH,
    MAX_TREE_NODES,
};
use crosspaste_core::paste::{FileInfoTree, PasteData, PasteItem};
use crosspaste_storage::paste::SqlPasteDao;
use crosspaste_storage::paste::files::{
    file_base_path, file_receive_directories, get_file_paths, safe_storage_component,
};
use crosspaste_storage::path::UserDataPathProvider;

use crate::sync::file_receive_destination::{self, ExternalLanding};

pub use crate::protocol::CHUNK_SIZE;

#[derive(Default)]
pub struct FilesIndex {
    pub chunks: Vec<FilesChunk>,
    /// The external destination and the top-level entries this receive created in it.
    external: Option<(PathBuf, Vec<PathBuf>)>,
}

#[derive(Default)]
pub struct FilesChunk {
    slices: Vec<FileSlice>,
    pub size: usize,
}

struct FileSlice {
    path: PathBuf,
    offset: u64,
    size: usize,
    file_size: u64,
    source_root: Option<Arc<Path>>,
    /// The identity of a received file when it was allocated. Writes go through a fresh
    /// open of `path`, so each one checks that the path still names that file.
    identity: Option<Arc<str>>,
}

#[derive(Default)]
struct Metadata {
    nodes: usize,
    files: usize,
    size: u64,
}

pub fn validate_file_transfer_metadata(paste: &PasteData) -> io::Result<u64> {
    if !safe_storage_component(&paste.app_instance_id) || !paste.has_valid_content() {
        return Err(invalid("invalid file paste"));
    }
    let mut total = Metadata::default();
    for item in paste.appear_items() {
        let (PasteItem::Files(files) | PasteItem::Images(files)) = item else {
            continue;
        };
        if files.relative_path_list.len() != files.file_info_tree_map.len() {
            return Err(invalid("file paths do not match the tree"));
        }
        let before = (total.files, total.size);
        let mut names = HashSet::new();
        for relative in &files.relative_path_list {
            // The sender's path prefix can include its own paste coordinate. Only the
            // basename survives binding. Tree keys, unlike prefixes, become local paths.
            let name = relative.rsplit(['/', '\\']).next().unwrap_or_default();
            if !names.insert(name) {
                return Err(invalid("duplicate file name"));
            }
            let tree = files
                .file_info_tree_map
                .get(name)
                .ok_or_else(|| invalid("file path is missing from the tree"))?;
            total.visit(name, tree, 1)?;
        }
        if files.count != (total.files - before.0) as i64
            || files.size != (total.size - before.1) as i64
        {
            return Err(invalid("file item count or size does not match its tree"));
        }
    }
    if total.files == 0 {
        return Err(invalid("file paste contains no files"));
    }
    Ok(total.size)
}

impl Metadata {
    fn visit(&mut self, name: &str, tree: &FileInfoTree, depth: usize) -> io::Result<()> {
        self.nodes += 1;
        if !safe_storage_component(name) || depth > MAX_TREE_DEPTH || self.nodes > MAX_TREE_NODES {
            return Err(invalid("unsafe path or file tree exceeds its limits"));
        }
        let size = u64::try_from(tree.size()).map_err(|_| invalid("negative file tree size"))?;
        match tree {
            FileInfoTree::File { .. } => {
                if size > MAX_SINGLE_FILE_SIZE || size > MAX_TOTAL_SIZE - self.size {
                    return Err(invalid("file transfer exceeds its size limit"));
                }
                self.size += size;
                self.files += 1;
            }
            FileInfoTree::Dir { .. } => {
                let before = self.size;
                for (child_name, child) in tree.sorted_children() {
                    self.visit(child_name, child, depth + 1)?;
                }
                if self.size - before != size {
                    return Err(invalid("directory size does not match its children"));
                }
            }
        }
        Ok(())
    }
}

impl FilesIndex {
    /// Build in the sender's order: appear item, then collection, each item's top-level
    /// path list, then each directory's children in Kotlin string order.
    pub fn prepare(
        paste: &PasteData,
        paths: &UserDataPathProvider,
        created_directories: &mut Vec<PathBuf>,
    ) -> io::Result<Self> {
        for directory in file_receive_directories(paste, paths) {
            ensure_directory(directory, created_directories)?;
        }
        Self::build(paste, paths, CHUNK_SIZE, true, None)
    }

    /// Allocate a receive bound to an external destination and sync its ownership record
    /// before returning an index that can write chunks.
    pub(super) fn prepare_external(
        paste: &PasteData,
        paths: &UserDataPathProvider,
        mut landing: ExternalLanding,
    ) -> io::Result<Self> {
        let mut index = Self::build(paste, paths, CHUNK_SIZE, true, Some(&mut landing))?;
        landing.sync_record()?;
        index.external = Some((landing.base, landing.entries));
        Ok(index)
    }

    pub fn for_send(
        paste: &PasteData,
        paths: &UserDataPathProvider,
        chunk_size: usize,
        total_size: u64,
    ) -> io::Result<Self> {
        if !(1..=MAX_CHUNK_SIZE as usize).contains(&chunk_size)
            || total_size.div_ceil(chunk_size as u64) > MAX_CHUNK_COUNT as u64
        {
            return Err(invalid(
                "source requires an invalid number or size of chunks",
            ));
        }
        Self::build(paste, paths, chunk_size, false, None)
    }

    fn build(
        paste: &PasteData,
        paths: &UserDataPathProvider,
        chunk_size: usize,
        receive: bool,
        mut landing: Option<&mut ExternalLanding>,
    ) -> io::Result<Self> {
        let mut index = Self::default();
        for item in paste.appear_items() {
            let (PasteItem::Files(files) | PasteItem::Images(files)) = item else {
                continue;
            };
            let root = if receive {
                None
            } else {
                if files
                    .relative_path_list
                    .iter()
                    .any(|path| !path.split(['/', '\\']).all(safe_storage_component))
                {
                    return Err(invalid("unsafe relative source path"));
                }
                let root = file_base_path(item, paths).expect("a file item has a base path");
                if files.base_path.is_none() && !fs::symlink_metadata(&root)?.is_dir() {
                    return Err(invalid("managed source root is not a directory"));
                }
                Some(Arc::<Path>::from(root.canonicalize()?))
            };
            let bound = get_file_paths(item, paths);
            // An external landing puts entries directly in the existing destination.
            if receive
                && landing.is_none()
                && let Some(parent) = bound.first().and_then(|path| path.parent())
            {
                fs::create_dir(parent)?;
            }
            for path in bound {
                let name = path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or_default();
                let tree = files
                    .file_info_tree_map
                    .get(name)
                    .ok_or_else(|| invalid("bound file is missing from the tree"))?;
                index.index_tree(
                    path,
                    tree,
                    chunk_size,
                    root.as_ref(),
                    landing.as_deref_mut(),
                )?;
            }
        }
        Ok(index)
    }

    fn index_tree(
        &mut self,
        path: PathBuf,
        tree: &FileInfoTree,
        chunk_size: usize,
        source_root: Option<&Arc<Path>>,
        mut landing: Option<&mut ExternalLanding>,
    ) -> io::Result<()> {
        let path = if let Some(root) = source_root {
            source_path(&path, root)?
        } else {
            path
        };
        match tree {
            FileInfoTree::File { size, .. } => {
                let size = *size as u64;
                if source_root.is_some() {
                    check_source_file(&path, size)?;
                    self.add_file(path, size, chunk_size, source_root, None);
                } else {
                    let file = OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(&path)?;
                    let identity = Arc::<str>::from(file_identity(&file)?);
                    if let Some(landing) = landing {
                        landing.record(&path, &identity)?;
                    }
                    file.set_len(size)?;
                    self.add_file(path, size, chunk_size, None, Some(identity));
                }
            }
            FileInfoTree::Dir { .. } => {
                if source_root.is_none() {
                    fs::create_dir(&path)?;
                    if let Some(landing) = landing.as_deref_mut() {
                        landing.record(&path, &path_identity(&path)?)?;
                    }
                } else if !path.is_dir() {
                    return Err(invalid("source directory is missing"));
                }
                for (name, child) in tree.sorted_children() {
                    self.index_tree(
                        path.join(name),
                        child,
                        chunk_size,
                        source_root,
                        landing.as_deref_mut(),
                    )?;
                }
            }
        }
        Ok(())
    }

    fn add_file(
        &mut self,
        path: PathBuf,
        size: u64,
        chunk_size: usize,
        source_root: Option<&Arc<Path>>,
        identity: Option<Arc<str>>,
    ) {
        let mut offset = 0;
        loop {
            if self
                .chunks
                .last()
                .is_none_or(|chunk| chunk.size == chunk_size && offset < size)
            {
                self.chunks.push(FilesChunk::default());
            }
            let chunk = self.chunks.last_mut().expect("a chunk was just allocated");
            let count = (size - offset).min((chunk_size - chunk.size) as u64) as usize;
            chunk.slices.push(FileSlice {
                path: path.clone(),
                offset,
                size: count,
                file_size: size,
                source_root: source_root.cloned(),
                identity: identity.clone(),
            });
            chunk.size += count;
            offset += count as u64;
            if offset == size {
                break;
            }
        }
    }

    /// Writes `bytes` at `offset` of the index's files laid end to end, in index order: how a
    /// whole file received on its own lands, wherever the chunk boundaries fall.
    pub fn write_at(&self, offset: u64, bytes: &[u8]) -> io::Result<()> {
        let end = offset
            .checked_add(bytes.len() as u64)
            .ok_or_else(|| invalid("write extends past the indexed files"))?;
        let mut position = 0u64;
        for slice in self.chunks.iter().flat_map(|chunk| &chunk.slices) {
            let slice_end = position + slice.size as u64;
            let (from, to) = (offset.max(position), end.min(slice_end));
            if from < to {
                let data = &bytes[(from - offset) as usize..(to - offset) as usize];
                let mut file = slice.open_received()?;
                file.seek(SeekFrom::Start(slice.offset + (from - position)))?;
                file.write_all(data)?;
            }
            position = slice_end;
        }
        if end > position {
            return Err(invalid("write extends past the indexed files"));
        }
        Ok(())
    }

    pub fn sync_files(&self, directories: &[PathBuf]) -> io::Result<()> {
        // Each file starts with exactly one slice at offset zero, even for empty files.
        for slice in self.chunks.iter().flat_map(|chunk| &chunk.slices) {
            if slice.offset == 0 {
                slice.open_received()?.sync_all()?;
            }
        }
        #[cfg(unix)]
        for directory in directories {
            // Commit the directory entries as well as the file contents before SQLite
            // publishes the paste. Sync ancestors affected by creating the landing.
            sync_directory_tree(directory)?;
            for parent in directory.ancestors().skip(1).take(5) {
                fs::File::open(parent)?.sync_all()?;
            }
        }
        #[cfg(unix)]
        if let Some((base, entries)) = &self.external {
            for entry in entries {
                if fs::symlink_metadata(entry)?.is_dir() {
                    sync_directory_tree(entry)?;
                }
            }
            fs::File::open(base)?.sync_all()?;
        }
        #[cfg(not(unix))]
        let _ = directories;
        Ok(())
    }
}

#[cfg(unix)]
fn sync_directory_tree(directory: &Path) -> io::Result<()> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            sync_directory_tree(&entry.path())?;
        }
    }
    fs::File::open(directory)?.sync_all()
}

impl FilesChunk {
    pub fn read(&self) -> io::Result<Vec<u8>> {
        let mut bytes = vec![0; self.size];
        let mut remaining = bytes.as_mut_slice();
        for slice in &self.slices {
            let root = slice
                .source_root
                .as_deref()
                .ok_or_else(|| invalid("chunk has no source path"))?;
            let path = source_path(&slice.path, root)?;
            check_source_file(&path, slice.file_size)?;
            let mut file = File::open(path)?;
            file.seek(SeekFrom::Start(slice.offset))?;
            let (data, rest) = remaining.split_at_mut(slice.size);
            file.read_exact(data)?;
            remaining = rest;
        }
        Ok(bytes)
    }

    pub fn write(&self, bytes: &[u8]) -> io::Result<()> {
        if bytes.len() != self.size {
            return Err(invalid("chunk length does not match its file layout"));
        }
        let mut remaining = bytes;
        for slice in &self.slices {
            let (data, rest) = remaining.split_at(slice.size);
            let mut file = slice.open_received()?;
            file.seek(SeekFrom::Start(slice.offset))?;
            file.write_all(data)?;
            remaining = rest;
        }
        Ok(())
    }
}

impl FileSlice {
    /// Open the allocated file for writing, refusing a file that took its path since.
    fn open_received(&self) -> io::Result<File> {
        let file = OpenOptions::new().write(true).open(&self.path)?;
        if let Some(expected) = &self.identity
            && file_identity(&file)? != **expected
        {
            return Err(invalid("received file was replaced after allocation"));
        }
        Ok(file)
    }
}

/// Obtain the identity from the opened handle, so a replacement between opening and
/// validating the path can never redirect a write.
#[cfg(unix)]
fn file_identity(file: &File) -> io::Result<String> {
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
fn file_identity(file: &File) -> io::Result<String> {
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
fn file_identity(_file: &File) -> io::Result<String> {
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

fn check_source_file(path: &Path, size: u64) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file() || metadata.len() != size {
        return Err(invalid(
            "source file size or type no longer matches the paste",
        ));
    }
    Ok(())
}

fn source_path(path: &Path, root: &Path) -> io::Result<PathBuf> {
    let canonical = path.canonicalize()?;
    if !canonical.starts_with(root) || canonical == root {
        return Err(invalid("source path escapes its paste storage"));
    }
    Ok(canonical)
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
    file_receive_destination::release_landing(directory)?;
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

    #[test]
    fn whole_files_land_at_their_offsets_across_chunk_boundaries() {
        let dir = tempfile::tempdir().unwrap();
        let contents: [&[u8]; 4] = [b"abc", b"defghi", b"", b"jklmn"];
        let mut index = FilesIndex::default();
        for (number, content) in contents.iter().enumerate() {
            let path = dir.path().join(number.to_string());
            File::create(&path)
                .unwrap()
                .set_len(content.len() as u64)
                .unwrap();
            index.add_file(path, content.len() as u64, 4, None, None);
        }
        assert!(index.chunks.len() > 2, "files span chunk boundaries");

        let mut offset = 0;
        for content in contents {
            index.write_at(offset, content).unwrap();
            offset += content.len() as u64;
        }

        for (number, content) in contents.iter().enumerate() {
            assert_eq!(
                fs::read(dir.path().join(number.to_string())).unwrap(),
                *content
            );
        }
        assert!(index.write_at(offset - 1, b"no").is_err());
        assert!(index.write_at(u64::MAX, b"x").is_err());
    }
}
