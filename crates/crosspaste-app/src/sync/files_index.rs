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
    ExternalReceiveKind, file_base_path, file_receive_directories, get_file_paths,
    is_valid_transfer_component, resolve_non_conflict_component_with, safe_storage_component,
    sanitize_local_component,
};
use crosspaste_storage::path::UserDataPathProvider;
use indexmap::IndexMap;

use crate::sync::file_receive_destination::{
    ExternalLanding, FileReceiveDestination, ensure_directory, file_identity, path_identity,
};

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
        if !is_valid_transfer_component(name)
            || depth > MAX_TREE_DEPTH
            || self.nodes > MAX_TREE_NODES
        {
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
    /// Bind a prepared loading row to its managed or external landing and allocate its files.
    /// Directories in managed storage that this creates are appended to `created_directories`.
    /// Discarding them also removes whatever the receive created in an external destination.
    pub(super) fn prepare_with_destination(
        destination: &FileReceiveDestination,
        paste: &mut PasteData,
        dao: &SqlPasteDao,
        kind: ExternalReceiveKind,
        created_directories: &mut Vec<PathBuf>,
    ) -> io::Result<Self> {
        let paths = dao.user_data_path_provider();
        match destination.prepare_landing(paste, dao, kind, created_directories)? {
            Some(landing) => Self::prepare_external(paste, dao, paths, landing),
            None => Self::prepare(paste, dao, paths, created_directories),
        }
    }

    /// Build in the sender's order: appear item, then collection, each item's top-level
    /// path list, then each directory's children in Kotlin string order.
    fn prepare(
        paste: &mut PasteData,
        dao: &SqlPasteDao,
        paths: &UserDataPathProvider,
        created_directories: &mut Vec<PathBuf>,
    ) -> io::Result<Self> {
        for directory in file_receive_directories(paste, paths) {
            ensure_directory(directory, created_directories)?;
        }
        let (index, metadata_changed) = Self::build_receive(paste, paths, CHUNK_SIZE, None)?;
        if metadata_changed
            && !dao
                .update_loading_file_path(paste)
                .map_err(io::Error::other)?
        {
            return Err(io::Error::other(
                "File receive no longer owns its loading row",
            ));
        }
        Ok(index)
    }

    /// Allocate a receive bound to an external destination and sync its ownership record
    /// before returning an index that can write chunks.
    fn prepare_external(
        paste: &mut PasteData,
        dao: &SqlPasteDao,
        paths: &UserDataPathProvider,
        mut landing: ExternalLanding,
    ) -> io::Result<Self> {
        let (mut index, metadata_changed) =
            Self::build_receive(paste, paths, CHUNK_SIZE, Some(&mut landing))?;
        landing.sync_record()?;
        if metadata_changed
            && !dao
                .update_loading_file_path(paste)
                .map_err(io::Error::other)?
        {
            return Err(io::Error::other(
                "File receive no longer owns its loading row",
            ));
        }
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
        Self::build_send(paste, paths, chunk_size)
    }

    fn build_send(
        paste: &PasteData,
        paths: &UserDataPathProvider,
        chunk_size: usize,
    ) -> io::Result<Self> {
        let mut index = Self::default();
        for item in paste.appear_items() {
            let (PasteItem::Files(files) | PasteItem::Images(files)) = item else {
                continue;
            };
            if files
                .relative_path_list
                .iter()
                .any(|path| !path.split(['/', '\\']).all(is_valid_transfer_component))
            {
                return Err(invalid("unsafe relative source path"));
            }
            let root = file_base_path(item, paths).expect("a file item has a base path");
            if files.base_path.is_none() && !fs::symlink_metadata(&root)?.is_dir() {
                return Err(invalid("managed source root is not a directory"));
            }
            let canonical_root = Arc::<Path>::from(root.canonicalize()?);
            let bound = get_file_paths(item, paths);
            if bound.len() != files.relative_path_list.len() {
                return Err(invalid("unsafe relative source path"));
            }
            for path in bound {
                let name = path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or_default();
                if !is_valid_transfer_component(name) {
                    return Err(invalid("unsafe relative source path"));
                }
                let tree = files
                    .file_info_tree_map
                    .get(name)
                    .ok_or_else(|| invalid("bound file is missing from the tree"))?;
                index.index_send_tree(path, tree, chunk_size, &canonical_root)?;
            }
        }
        Ok(index)
    }

    fn build_receive(
        paste: &mut PasteData,
        paths: &UserDataPathProvider,
        chunk_size: usize,
        mut landing: Option<&mut ExternalLanding>,
    ) -> io::Result<(Self, bool)> {
        let mut index = Self::default();
        let mut metadata_changed = false;
        let case_insensitive = cfg!(any(windows, target_os = "macos"));
        let mut created_item_dirs = HashSet::new();

        for item in paste
            .paste_appear_item
            .iter_mut()
            .chain(&mut paste.paste_collection.paste_items)
        {
            if !matches!(item, PasteItem::Files(_) | PasteItem::Images(_)) {
                continue;
            }
            let base_path = file_base_path(item, paths).expect("a file item has a base path");
            let (PasteItem::Files(files) | PasteItem::Images(files)) = item else {
                unreachable!()
            };
            let is_external = landing.is_some();
            let mut top_taken = HashSet::new();
            let mut old_trees = std::mem::take(&mut files.file_info_tree_map);
            let mut new_trees = IndexMap::with_capacity(old_trees.len());

            for relative_path in &mut files.relative_path_list {
                let (prefix, orig_name) = match relative_path.rfind(['/', '\\']) {
                    Some(sep) => (&relative_path[..sep], &relative_path[sep + 1..]),
                    None => ("", relative_path.as_str()),
                };
                if !is_valid_transfer_component(orig_name) {
                    return Err(invalid("unsafe received file name"));
                }
                let orig_tree = old_trees
                    .shift_remove(orig_name)
                    .ok_or_else(|| invalid("bound file is missing from the tree"))?;

                let item_dir = if is_external {
                    base_path.clone()
                } else {
                    let mut dir = base_path.clone();
                    for seg in prefix.split(['/', '\\']).filter(|s| !s.is_empty()) {
                        if !safe_storage_component(seg) {
                            return Err(invalid("unsafe managed receive directory"));
                        }
                        dir.push(seg);
                    }
                    if created_item_dirs.insert(dir.clone()) {
                        fs::create_dir(&dir)?;
                    }
                    dir
                };

                // External top-level entries were already sanitized & deduplicated against disk
                // by `prepare_landing`; managed top-level entries live in a newly created
                // `<prefix>/<item_index>` directory and are sanitized/deduplicated here against
                // both `top_taken` and disk (catching OS equivalences like macOS NFC vs NFD).
                let local_name = if is_external {
                    if !safe_storage_component(orig_name) {
                        return Err(invalid("unsafe external file name"));
                    }
                    orig_name.to_owned()
                } else {
                    let sanitized = sanitize_local_component(orig_name);
                    let resolved = resolve_non_conflict_component_with(
                        &sanitized,
                        &mut top_taken,
                        case_insensitive,
                        |candidate| fs::symlink_metadata(item_dir.join(candidate)).is_err(),
                    );
                    if resolved != orig_name {
                        metadata_changed = true;
                    }
                    resolved
                };

                let (updated_tree, tree_changed) = index.index_receive_tree(
                    item_dir.join(&local_name),
                    &orig_tree,
                    chunk_size,
                    landing.as_deref_mut(),
                    case_insensitive,
                )?;
                if tree_changed {
                    metadata_changed = true;
                }
                if !is_external && local_name != orig_name {
                    *relative_path = if prefix.is_empty() {
                        local_name.clone()
                    } else {
                        format!("{prefix}/{local_name}")
                    };
                }
                new_trees.insert(local_name, updated_tree);
            }
            files.file_info_tree_map = new_trees;
        }
        Ok((index, metadata_changed))
    }

    fn index_send_tree(
        &mut self,
        path: PathBuf,
        tree: &FileInfoTree,
        chunk_size: usize,
        source_root: &Arc<Path>,
    ) -> io::Result<()> {
        let path = source_path(&path, source_root)?;
        match tree {
            FileInfoTree::File { size, .. } => {
                let size = *size as u64;
                check_source_file(&path, size)?;
                self.add_file(path, size, chunk_size, Some(source_root), None);
            }
            FileInfoTree::Dir { .. } => {
                if !path.is_dir() {
                    return Err(invalid("source directory is missing"));
                }
                for (name, child) in tree.sorted_children() {
                    if !is_valid_transfer_component(name) {
                        return Err(invalid("unsafe relative source path"));
                    }
                    self.index_send_tree(path.join(name), child, chunk_size, source_root)?;
                }
            }
        }
        Ok(())
    }

    fn index_receive_tree(
        &mut self,
        path: PathBuf,
        tree: &FileInfoTree,
        chunk_size: usize,
        mut landing: Option<&mut ExternalLanding>,
        case_insensitive: bool,
    ) -> io::Result<(FileInfoTree, bool)> {
        match tree {
            FileInfoTree::File { size, hash } => {
                let file_size =
                    u64::try_from(*size).map_err(|_| invalid("negative file tree size"))?;
                let file = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&path)?;
                let identity = Arc::<str>::from(file_identity(&file)?);
                if let Some(landing) = landing {
                    landing.record(&path, &identity)?;
                }
                file.set_len(file_size)?;
                self.add_file(path, file_size, chunk_size, None, Some(identity));
                Ok((
                    FileInfoTree::File {
                        size: *size,
                        hash: hash.clone(),
                    },
                    false,
                ))
            }
            FileInfoTree::Dir { size, hash, .. } => {
                fs::create_dir(&path)?;
                if let Some(landing) = landing.as_deref_mut() {
                    landing.record(&path, &path_identity(&path)?)?;
                }
                let mut dir_taken = HashSet::new();
                let mut new_children = IndexMap::new();
                let mut any_changed = false;
                // Always walk `tree.sorted_children()` in the sender's original UTF-16 order so
                // chunk byte offsets stay 1:1 aligned even when local filenames are sanitized or
                // deduplicated.
                for (orig_child_name, child) in tree.sorted_children() {
                    if !is_valid_transfer_component(orig_child_name) {
                        return Err(invalid("unsafe received directory child name"));
                    }
                    let sanitized = sanitize_local_component(orig_child_name);
                    let local_child_name = resolve_non_conflict_component_with(
                        &sanitized,
                        &mut dir_taken,
                        case_insensitive,
                        |candidate| fs::symlink_metadata(path.join(candidate)).is_err(),
                    );
                    if local_child_name != *orig_child_name {
                        any_changed = true;
                    }
                    let (updated_child, child_changed) = self.index_receive_tree(
                        path.join(&local_child_name),
                        child,
                        chunk_size,
                        landing.as_deref_mut(),
                        case_insensitive,
                    )?;
                    if child_changed {
                        any_changed = true;
                    }
                    new_children.insert(local_child_name, updated_child);
                }
                if any_changed {
                    Ok((
                        FileInfoTree::Dir {
                            tree: new_children,
                            size: *size,
                            hash: hash.clone(),
                        },
                        true,
                    ))
                } else {
                    Ok((tree.clone(), false))
                }
            }
        }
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
