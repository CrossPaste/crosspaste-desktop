//! Port of the Kotlin extension functions that find and delete a paste's files:
//! `PasteData.clear` (`PasteDataExt.kt`), `PasteCollection.clear` (`PasteCollectionExt.kt`),
//! `PasteItem.clear` and `UrlPasteItem.clearRenderingFiles` (`PasteItemExt.kt`), and
//! `PasteFiles.getAppFileType`/`resolveBasePath`/`getFilePaths` (`PasteFilesExt.kt`).
//! Also binds incoming HTTP file transfers to dedicated receive directories.

use std::fs;
use std::path::{Path, PathBuf};

use crosspaste_core::paste::{PasteCoordinate, PasteData, PasteItem};

use crate::path::{
    AppFileType, UserDataPathProvider, create_paste_relative_path, delete_file_under,
    delete_path_under_except, is_inside, owned_managed_relative_segments, safe_relative_segments,
    stored_path_segments,
};

/// Kotlin `UrlPasteItem.OPEN_GRAPH_IMAGE`: the preview image name older versions wrote.
const OPEN_GRAPH_IMAGE: &str = "openGraphImage.png";
const PUSH_DIRECTORY: &str = ".crosspaste-push";
const PULL_DIRECTORY: &str = ".crosspaste-pull";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ExternalReceiveKind {
    Push,
    Pull,
}

impl ExternalReceiveKind {
    fn marker(self) -> &'static str {
        match self {
            Self::Push => PUSH_DIRECTORY,
            Self::Pull => PULL_DIRECTORY,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum FileReceiveMode {
    Push,
    Pull,
    LivePull,
}

pub(super) fn bind_file_receive_paths(paste: &mut PasteData, mode: FileReceiveMode) {
    let marker = match mode {
        FileReceiveMode::Push => PUSH_DIRECTORY,
        FileReceiveMode::Pull | FileReceiveMode::LivePull => PULL_DIRECTORY,
    };
    let coordinate = paste.paste_coordinate();
    let directory = create_paste_relative_path(&coordinate, marker).replace('\\', "/");
    bind_receive_paths(paste, &directory);
}

/// Kotlin `bindFilePaths` with a destination: every top-level entry lands directly in
/// `directory` under the name `resolve` picks for it (Kotlin renames collisions to
/// `name(1).ext`). The tree keys follow the new names, as in Kotlin `applyRenameMap`.
pub(super) fn bind_external_receive_paths(
    paste: &mut PasteData,
    directory: &str,
    resolve: &mut dyn FnMut(&str) -> String,
) {
    for item in paste
        .paste_appear_item
        .iter_mut()
        .chain(&mut paste.paste_collection.paste_items)
    {
        if let PasteItem::Files(files) | PasteItem::Images(files) = item {
            files.base_path = Some(directory.to_owned());
            let mut trees = std::mem::take(&mut files.file_info_tree_map);
            for path in &mut files.relative_path_list {
                // The receiver checks the basename against the file tree before binding.
                let name = path
                    .rsplit(['/', '\\'])
                    .next()
                    .unwrap_or_default()
                    .to_owned();
                let resolved = resolve(&name);
                if let Some(tree) = trees.shift_remove(&name) {
                    files.file_info_tree_map.insert(resolved.clone(), tree);
                }
                *path = resolved;
            }
        }
    }
}

fn bind_receive_paths(paste: &mut PasteData, prefix: &str) {
    for (index, item) in paste
        .paste_appear_item
        .iter_mut()
        .chain(&mut paste.paste_collection.paste_items)
        .enumerate()
    {
        if let PasteItem::Files(files) | PasteItem::Images(files) = item {
            files.base_path = None;
            for path in &mut files.relative_path_list {
                // The receiver checks the basename against the file tree before binding.
                let name = path.rsplit(['/', '\\']).next().unwrap_or_default();
                *path = format!("{prefix}/{index}/{name}");
            }
        }
    }
}

/// Managed push directories, plus the record directory of an external push.
pub fn file_push_directories(paste: &PasteData, provider: &UserDataPathProvider) -> Vec<PathBuf> {
    let mut directories = receive_directories(paste, provider, &[PUSH_DIRECTORY]);
    directories.extend(external_record_directories(
        paste,
        provider,
        &[ExternalReceiveKind::Push],
    ));
    directories
}

/// Managed receive directories, plus the record directory of an external receive. That
/// directory holds the receive's ownership record, which lists what it created outside
/// managed storage. Nothing but the received files is written to the destination.
pub fn file_receive_directories(
    paste: &PasteData,
    provider: &UserDataPathProvider,
) -> Vec<PathBuf> {
    let mut directories = receive_directories(paste, provider, &[PUSH_DIRECTORY, PULL_DIRECTORY]);
    directories.extend(external_record_directories(
        paste,
        provider,
        &[ExternalReceiveKind::Push, ExternalReceiveKind::Pull],
    ));
    directories
}

/// Where an external receive records its landing: the managed directory the same receive
/// would have used for its files, so deleting the paste reclaims it with the rest of
/// `<appInstanceId>/<date>/<id>`.
pub fn external_record_directory(
    paste: &PasteData,
    provider: &UserDataPathProvider,
    kind: ExternalReceiveKind,
) -> Option<PathBuf> {
    let item = paste
        .appear_items()
        .find(|item| matches!(item, PasteItem::Files(_) | PasteItem::Images(_)))?;
    Some(
        provider
            .resolve(app_file_type(item))
            .join(create_paste_relative_path(
                &paste.paste_coordinate(),
                kind.marker(),
            )),
    )
}

/// Only a receive bound to one absolute destination, with every entry directly inside
/// it, can have an external record. The record directory must also exist: it is created
/// before the row names the destination, so a local paste referencing user files never
/// matches.
fn external_record_directories(
    paste: &PasteData,
    provider: &UserDataPathProvider,
    kinds: &[ExternalReceiveKind],
) -> Vec<PathBuf> {
    if !paste.remote || external_receive_base(paste).is_none() {
        return Vec::new();
    }
    kinds
        .iter()
        .filter_map(|kind| external_record_directory(paste, provider, *kind))
        .filter(|directory| fs::symlink_metadata(directory).is_ok_and(|metadata| metadata.is_dir()))
        .collect()
}

fn external_receive_base(paste: &PasteData) -> Option<&Path> {
    let mut directory = None;
    for item in paste.appear_items() {
        let (PasteItem::Files(files) | PasteItem::Images(files)) = item else {
            continue;
        };
        let base = Path::new(files.base_path.as_deref()?);
        if !base.is_absolute()
            || directory.is_some_and(|existing| existing != base)
            || files.relative_path_list.iter().any(|path| {
                !matches!(stored_path_segments(path).as_slice(), [name] if safe_storage_component(name))
            })
        {
            return None;
        }
        directory = Some(base);
    }
    directory
}

fn receive_directories(
    paste: &PasteData,
    provider: &UserDataPathProvider,
    markers: &[&str],
) -> Vec<PathBuf> {
    let id = paste.id.to_string();
    let mut directories = Vec::new();
    for item in paste.appear_items() {
        let (PasteItem::Files(files) | PasteItem::Images(files)) = item else {
            continue;
        };
        if files.base_path.is_some() {
            continue;
        }
        for path in &files.relative_path_list {
            let segments = stored_path_segments(path);
            let [peer, date, local_id, marker, item_index, _] = segments.as_slice() else {
                continue;
            };
            if *peer != paste.app_instance_id
                || !safe_storage_component(peer)
                || *local_id != id
                || !markers.contains(marker)
                || date.len() != 10
                || !date.bytes().all(|b| b.is_ascii_digit() || b == b'-')
                || item_index.parse::<usize>().is_err()
            {
                continue;
            }
            let directory = provider
                .resolve(app_file_type(item))
                .join(peer)
                .join(date)
                .join(local_id)
                .join(marker);
            if !directories.contains(&directory) {
                directories.push(directory);
            }
        }
    }
    directories
}

/// Validates untrusted import archive paths (`UserDataPathProvider.validateImportPaths`):
/// `app_instance_id`, every file/directory name in `file_info_tree_map`, and every basename
/// in `relative_path_list` must be safe managed-storage components.
pub fn validate_import_paths(paste: &PasteData) -> Result<(), String> {
    if !safe_storage_component(&paste.app_instance_id) {
        return Err(format!(
            "invalid app_instance_id: {}",
            paste.app_instance_id
        ));
    }
    for item in paste.appear_items() {
        let (PasteItem::Files(files) | PasteItem::Images(files)) = item else {
            continue;
        };
        validate_file_info_tree_map(&files.file_info_tree_map)?;
        for relative_path in &files.relative_path_list {
            let name = relative_path.rsplit(['/', '\\']).next().unwrap_or_default();
            if !safe_storage_component(name) {
                return Err(format!("invalid import file name: {relative_path}"));
            }
        }
    }
    Ok(())
}

fn validate_file_info_tree_map<'a>(
    entries: impl IntoIterator<Item = (&'a String, &'a crosspaste_core::paste::FileInfoTree)>,
) -> Result<(), String> {
    let mut stack: Vec<&crosspaste_core::paste::FileInfoTree> = Vec::new();
    for (name, tree) in entries {
        if !safe_storage_component(name) {
            return Err(format!("invalid file tree component: {name}"));
        }
        stack.push(tree);
    }
    while let Some(tree) = stack.pop() {
        if let crosspaste_core::paste::FileInfoTree::Dir { tree: children, .. } = tree {
            for (name, child) in children {
                if !safe_storage_component(name) {
                    return Err(format!("invalid file tree component: {name}"));
                }
                stack.push(child);
            }
        }
    }
    Ok(())
}

/// Rebinds all `Files`/`Images` items of an imported paste into managed storage for the newly
/// assigned local paste id (matching Kotlin `PasteItem.bindItem(coordinate)`).
pub fn bind_import_paths(paste: &mut PasteData) {
    let coordinate = paste.paste_coordinate();
    for item in paste
        .paste_appear_item
        .iter_mut()
        .chain(&mut paste.paste_collection.paste_items)
    {
        if let PasteItem::Files(files) | PasteItem::Images(files) = item {
            files.base_path = None;
            for path in &mut files.relative_path_list {
                let name = path
                    .rsplit(['/', '\\'])
                    .next()
                    .unwrap_or_default()
                    .to_owned();
                *path = create_paste_relative_path(&coordinate, &name).replace('\\', "/");
            }
        }
    }
}

/// Kotlin `validateStorageComponent` for names placed under managed storage.
pub fn safe_storage_component(value: &str) -> bool {
    let safe = !value.is_empty()
        && value != "."
        && value != ".."
        && !value
            .chars()
            .any(|c| matches!(c, '/' | '\\' | ':') || c.is_ascii_control());
    #[cfg(windows)]
    {
        let stem = value
            .split('.')
            .next()
            .unwrap_or_default()
            .trim_end()
            .to_ascii_uppercase();
        let reserved = matches!(
            stem.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        ) || stem
            .strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT"))
            .is_some_and(|port| {
                matches!(
                    port,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            });
        safe && !reserved
            && !value.ends_with(['.', ' '])
            && !value.contains(['<', '>', '"', '|', '?', '*'])
    }
    #[cfg(not(windows))]
    safe
}

/// Kotlin `PasteData.clear`: deletes every file the paste owns in managed storage. Files under
/// a `basePath` belong to the user and stay, and nothing outside the managed roots is deleted
/// (see "Deleting a paste only deletes inside the managed roots" in
/// `docs/rewrite/divergences/data-and-storage.md`).
/// Failures are ignored, as in Kotlin.
pub fn clear_paste_data(paste_data: &PasteData, provider: &UserDataPathProvider) {
    clear_paste_data_except(paste_data, provider, &[]);
}

/// Like [`clear_paste_data`], but leaves intact any managed file or paste directory overlapping
/// `protected_paths` (for example, managed files still referenced by another active paste).
pub fn clear_paste_data_except(
    paste_data: &PasteData,
    provider: &UserDataPathProvider,
    protected_paths: &[PathBuf],
) {
    let paste_coordinate = paste_data.paste_coordinate();
    if let Some(item @ PasteItem::Url(_)) = &paste_data.paste_appear_item {
        clear_rendering_files(item, &paste_coordinate, provider);
    }
    if let Some(item) = &paste_data.paste_appear_item {
        clear_paste_item_except(
            item,
            true,
            provider,
            Some(&paste_coordinate),
            protected_paths,
        );
    }
    for item in &paste_data.paste_collection.paste_items {
        clear_paste_item_except(
            item,
            true,
            provider,
            Some(&paste_coordinate),
            protected_paths,
        );
    }
    provider.delete_paste_directories_except(paste_data, protected_paths);
}

/// Kotlin `PasteItem.clear`: deletes the files of a files or images item kept in managed
/// storage. Leaves the directory they sit in, which sibling items may share.
pub fn clear_paste_item(item: &PasteItem, clear_resource: bool, provider: &UserDataPathProvider) {
    clear_paste_item_except(item, clear_resource, provider, None, &[]);
}

fn clear_paste_item_except(
    item: &PasteItem,
    clear_resource: bool,
    provider: &UserDataPathProvider,
    owner_coordinate: Option<&PasteCoordinate>,
    protected_paths: &[PathBuf],
) {
    if let PasteItem::Files(files) | PasteItem::Images(files) = item
        && clear_resource
        && files.base_path.is_none()
    {
        let root = provider.resolve(app_file_type(item));
        for relative_path in &files.relative_path_list {
            let Some(segments) = (match owner_coordinate {
                Some(coordinate) => owned_managed_relative_segments(relative_path, coordinate),
                None => safe_relative_segments(relative_path),
            }) else {
                continue;
            };
            let path = segments
                .into_iter()
                .fold(root.clone(), |acc, segment| acc.join(segment));
            delete_path_under_except(&path, &root, protected_paths);
        }
    }
}

/// Returns `(root_type, resolved_path)` for every file/image entry of `paste_data` that uses an
/// explicit `basePath` pointing inside CrossPaste's managed `files/` or `images/` roots.
pub(crate) fn managed_reference_file_paths(
    paste_data: &PasteData,
    provider: &UserDataPathProvider,
) -> Vec<(AppFileType, PathBuf)> {
    let files_root = provider.resolve(AppFileType::File);
    let images_root = provider.resolve(AppFileType::Image);
    let mut result = Vec::new();
    for item in paste_data.appear_items() {
        let (PasteItem::Files(files) | PasteItem::Images(files)) = item else {
            continue;
        };
        if files.base_path.is_none() {
            continue;
        }
        for path in get_file_paths(item, provider) {
            if is_inside(&path, &files_root) && !is_inside(&files_root, &path) {
                result.push((AppFileType::File, path));
            } else if is_inside(&path, &images_root) && !is_inside(&images_root, &path) {
                result.push((AppFileType::Image, path));
            }
        }
    }
    result
}

/// Given a managed path under `root` laid out as `<root>/<appInstanceId>/<yyyy-MM-dd>/<id>/...`,
/// returns `(owner_paste_id, owner_paste_dir)` if it matches the per-paste directory convention.
pub(crate) fn extract_managed_owner_paste_dir(path: &Path, root: &Path) -> Option<(i64, PathBuf)> {
    let rel_buf = match path.strip_prefix(root) {
        Ok(rel) => rel.to_path_buf(),
        Err(_) => {
            let canon_root = fs::canonicalize(root).ok()?;
            let canon_path = fs::canonicalize(path).ok()?;
            canon_path.strip_prefix(&canon_root).ok()?.to_path_buf()
        }
    };
    let mut components = rel_buf.components();
    let peer = components.next()?.as_os_str();
    let date = components.next()?.as_os_str();
    let id_os = components.next()?.as_os_str();
    // Require at least one file/folder component inside `<peer>/<date>/<id>`.
    components.next()?;
    let date_str = date.to_str()?;
    if date_str.len() != 10 || !date_str.bytes().all(|b| b.is_ascii_digit() || b == b'-') {
        return None;
    }
    let owner_id = id_os.to_str()?.parse::<i64>().ok()?;
    if owner_id <= 0 {
        return None;
    }
    let owner_dir = root.join(peer).join(date).join(id_os);
    Some((owner_id, owner_dir))
}

/// Rewrites absolute `basePath` values pointing inside any migrated `(from_dir, canonical_from, to_dir)`
/// mapping within a stored paste row's `pasteAppearItem` and `pasteCollection` JSON, leaving
/// unmigrated and external paths untouched.
///
/// `pasteCollection` elements are processed individually so undecodable or unknown future items
/// remain verbatim instead of clearing the collection. Returns `Some((new_appear_json,
/// new_collection_json))` only when at least one `basePath` changed.
pub(crate) fn rewrite_managed_base_paths_in_paste(
    appear_json: Option<&str>,
    collection_json: &str,
    dir_mappings: &[(PathBuf, Option<PathBuf>, PathBuf)],
) -> Option<(Option<String>, String)> {
    let mut appear_changed = false;
    let mut appear_item = appear_json.and_then(PasteItem::from_stored_json);
    if let Some(ref mut item) = appear_item {
        appear_changed = rewrite_item_base_path(item, dir_mappings);
    }

    let mut collection_changed = false;
    let new_collection = match serde_json::from_str::<Vec<serde_json::Value>>(collection_json) {
        Ok(mut elements) => {
            for elem in &mut elements {
                let Some(raw) = elem.as_str() else {
                    continue;
                };
                let Some(mut item) = PasteItem::from_stored_json(raw) else {
                    continue;
                };
                if rewrite_item_base_path(&mut item, dir_mappings) {
                    *elem = serde_json::Value::String(item.to_stored_json());
                    collection_changed = true;
                }
            }
            if collection_changed {
                serde_json::Value::Array(elements).to_string()
            } else {
                collection_json.to_owned()
            }
        }
        Err(_) => collection_json.to_owned(),
    };

    if !appear_changed && !collection_changed {
        return None;
    }

    let new_appear = if appear_changed {
        appear_item.as_ref().map(PasteItem::to_stored_json)
    } else {
        appear_json.map(str::to_owned)
    };
    Some((new_appear, new_collection))
}

fn rewrite_item_base_path(
    item: &mut PasteItem,
    dir_mappings: &[(PathBuf, Option<PathBuf>, PathBuf)],
) -> bool {
    let (PasteItem::Files(files) | PasteItem::Images(files)) = item else {
        return false;
    };
    let Some(base_str) = files.base_path.as_deref() else {
        return false;
    };
    let base = Path::new(base_str);
    if !base.is_absolute() {
        return false;
    }
    let canonical_base = fs::canonicalize(base).ok();
    let rewritten = dir_mappings
        .iter()
        .find_map(|(from_dir, canonical_from, to_dir)| {
            if let Some(rel) = strip_dir_prefix(base, from_dir) {
                return Some(to_dir.join(rel));
            }
            let canon_from = canonical_from.as_deref()?;
            if let Some(rel) = strip_dir_prefix(base, canon_from) {
                return Some(to_dir.join(rel));
            }
            strip_dir_prefix(canonical_base.as_deref()?, canon_from).map(|rel| to_dir.join(rel))
        });
    if let Some(new_base) = rewritten {
        let new_str = new_base.to_string_lossy().into_owned();
        if new_str != base_str {
            files.base_path = Some(new_str);
            return true;
        }
    }
    false
}

/// Strips directory prefix `dir` from `path`, handling Windows verbatim `\\?\` prefixes,
/// forward/back slash variations, and case-insensitive path prefixes while preserving the
/// original relative component casing.
fn strip_dir_prefix(path: &Path, dir: &Path) -> Option<PathBuf> {
    if let Ok(rel) = path.strip_prefix(dir) {
        return Some(rel.to_path_buf());
    }
    #[cfg(windows)]
    {
        let norm_path = strip_windows_verbatim_path(&path.to_string_lossy()).replace('/', "\\");
        let norm_dir = strip_windows_verbatim_path(&dir.to_string_lossy()).replace('/', "\\");
        let trimmed_dir = norm_dir.trim_end_matches('\\');
        if trimmed_dir.is_empty() {
            return None;
        }
        let path_chars: Vec<char> = norm_path.chars().collect();
        let dir_chars: Vec<char> = trimmed_dir.chars().collect();
        if path_chars.len() < dir_chars.len() {
            return None;
        }
        for (p, d) in path_chars.iter().zip(dir_chars.iter()) {
            if !p.to_lowercase().eq(d.to_lowercase()) {
                return None;
            }
        }
        if path_chars.len() == dir_chars.len() {
            return Some(PathBuf::new());
        }
        if path_chars[dir_chars.len()] == '\\' {
            let rel: String = path_chars[dir_chars.len() + 1..].iter().collect();
            return Some(PathBuf::from(rel));
        }
    }
    None
}

#[cfg(windows)]
fn strip_windows_verbatim_path(path: &str) -> std::borrow::Cow<'_, str> {
    if let Some(unc) = path.strip_prefix(r"\\?\UNC\") {
        std::borrow::Cow::Owned(format!(r"\\{unc}"))
    } else if let Some(rest) = path.strip_prefix(r"\\?\") {
        std::borrow::Cow::Borrowed(rest)
    } else {
        std::borrow::Cow::Borrowed(path)
    }
}

/// Kotlin `UrlPasteItem.clearRenderingFiles`, for a URL `item`: deletes the generated preview image, under its
/// current (`openGraphImage-<hash>.png`) and legacy (`openGraphImage.png`) names. A marketing
/// item's image is bundled, not generated, and stays. Kotlin deletes `getRenderingFilePath`
/// and the legacy path when they exist; `getRenderingFilePath` is one of those two, so this
/// is the same set.
pub fn clear_rendering_files(
    item: &PasteItem,
    coordinate: &PasteCoordinate,
    provider: &UserDataPathProvider,
) {
    if item.marketing_path().is_some() {
        return;
    }
    let root = provider.resolve(AppFileType::OpenGraph);
    for path in [
        generated_rendering_file_path(
            coordinate,
            provider,
            &format!("openGraphImage-{}.png", item.hash()),
        ),
        generated_rendering_file_path(coordinate, provider, OPEN_GRAPH_IMAGE),
    ]
    .into_iter()
    .flatten()
    {
        delete_file_under(&path, &root);
    }
}

fn is_safe_single_path_segment(value: &str) -> bool {
    if value.is_empty() || value == "." || value == ".." {
        return false;
    }
    if value.contains(['/', '\\', '\0']) {
        return false;
    }
    let mut components = Path::new(value).components();
    matches!(
        (components.next(), components.next()),
        (Some(std::path::Component::Normal(_)), None)
    )
}

/// Resolves symlinks on the nearest existing ancestor of `path` and re-attaches the remaining
/// non-existent `Normal` segments. Returns `None` if any remaining segment is not `Normal`
/// (such as `..` or a root/prefix component).
fn canonicalize_with_existing_ancestor(path: &Path) -> Option<PathBuf> {
    let mut suffix = Vec::new();
    let mut cursor = path;
    while !cursor.exists() && std::fs::symlink_metadata(cursor).is_err() {
        let name = cursor.file_name()?;
        suffix.push(name.to_os_string());
        cursor = cursor.parent()?;
    }
    let mut base = std::fs::canonicalize(cursor).ok()?;
    for segment in suffix.into_iter().rev() {
        let seg_path = Path::new(&segment);
        let mut components = seg_path.components();
        if !matches!(
            (components.next(), components.next()),
            (Some(std::path::Component::Normal(_)), None)
        ) {
            return None;
        }
        base.push(segment);
    }
    Some(base)
}

fn generated_rendering_file_path(
    coordinate: &PasteCoordinate,
    provider: &UserDataPathProvider,
    file_name: &str,
) -> Option<PathBuf> {
    if !is_safe_single_path_segment(&coordinate.app_instance_id)
        || !is_safe_single_path_segment(file_name)
    {
        return None;
    }
    let root = provider.resolve(AppFileType::OpenGraph);
    let candidate = root.join(create_paste_relative_path(coordinate, file_name));
    let normalized_root = canonicalize_with_existing_ancestor(&root)?;
    let normalized_candidate = canonicalize_with_existing_ancestor(&candidate)?;
    if !crate::path::is_inside(&normalized_candidate, &normalized_root) {
        return None;
    }
    Some(candidate)
}

/// Content-addressed target path (`opengraph/<app>/<date>/<id>/openGraphImage-<hash>.png`)
/// for a URL item's rendered OpenGraph preview image. Returns `None` for non-URL items,
/// bundled marketing items, or unsafe path segments that would escape the OpenGraph root.
pub fn url_rendering_target_path(
    item: &PasteItem,
    coordinate: &PasteCoordinate,
    provider: &UserDataPathProvider,
) -> Option<PathBuf> {
    if !matches!(item, PasteItem::Url(_)) || item.marketing_path().is_some() {
        return None;
    }
    let hash = item.hash();
    if !is_safe_single_path_segment(hash) {
        return None;
    }
    generated_rendering_file_path(coordinate, provider, &format!("openGraphImage-{hash}.png"))
}

/// Legacy target path (`opengraph/<app>/<date>/<id>/openGraphImage.png`) written by older
/// CrossPaste releases before content-addressed preview filenames.
pub fn url_legacy_rendering_path(
    item: &PasteItem,
    coordinate: &PasteCoordinate,
    provider: &UserDataPathProvider,
) -> Option<PathBuf> {
    if !matches!(item, PasteItem::Url(_)) || item.marketing_path().is_some() {
        return None;
    }
    generated_rendering_file_path(coordinate, provider, OPEN_GRAPH_IMAGE)
}

/// Kotlin `UrlPasteItem.getRenderingFilePath`: returns the existing OpenGraph preview image path
/// (preferring the content-addressed `openGraphImage-<hash>.png` and falling back to legacy
/// `openGraphImage.png`), or `None` when no preview image has been generated yet.
pub fn url_rendering_file_path(
    item: &PasteItem,
    coordinate: &PasteCoordinate,
    provider: &UserDataPathProvider,
) -> Option<PathBuf> {
    let content_addressed = url_rendering_target_path(item, coordinate, provider)?;
    if content_addressed.is_file() {
        return Some(content_addressed);
    }
    let legacy = url_legacy_rendering_path(item, coordinate, provider)?;
    if legacy.is_file() {
        return Some(legacy);
    }
    None
}

/// Kotlin `PasteFiles.externalFolderName`: returns the leaf folder name when a files/images item
/// references files stored outside CrossPaste's managed storage directory, or `None` for managed
/// items. Falls back to `"/"` for a filesystem root path.
pub fn external_folder_name(item: &PasteItem, provider: &UserDataPathProvider) -> Option<String> {
    let (PasteItem::Files(files) | PasteItem::Images(files)) = item else {
        return None;
    };
    let base_str = files
        .base_path
        .as_deref()
        .filter(|path| !path.trim().is_empty())?;
    let base = Path::new(base_str);
    let managed = provider.resolve(app_file_type(item));
    if base == managed || base.starts_with(&managed) {
        return None;
    }
    Some(
        base.file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "/".to_owned()),
    )
}

/// Kotlin `PasteFiles.getAppFileType`.
fn app_file_type(item: &PasteItem) -> AppFileType {
    match item {
        PasteItem::Images(_) => AppFileType::Image,
        _ => AppFileType::File,
    }
}

/// Kotlin `PasteFiles.getFilePaths`: each listed file of a files or images item, under the
/// item's `basePath` or else its managed-storage root. Other items list none.
pub fn get_file_paths(item: &PasteItem, provider: &UserDataPathProvider) -> Vec<PathBuf> {
    let (PasteItem::Files(files) | PasteItem::Images(files)) = item else {
        return Vec::new();
    };
    let base_path = file_base_path(item, provider).expect("a file item has a base path");
    files
        .relative_path_list
        .iter()
        .map(|relative_path| {
            stored_path_segments(relative_path)
                .into_iter()
                .fold(base_path.clone(), |path, segment| path.join(segment))
        })
        .collect()
}

/// Kotlin `resolveBasePath`, with the managed directory as the default.
pub fn file_base_path(item: &PasteItem, provider: &UserDataPathProvider) -> Option<PathBuf> {
    let (PasteItem::Files(files) | PasteItem::Images(files)) = item else {
        return None;
    };
    Some(
        files
            .base_path
            .as_deref()
            .filter(|path| !path.trim().is_empty())
            .map_or_else(|| provider.resolve(app_file_type(item)), PathBuf::from),
    )
}

/// Ports of Kotlin `PasteDirectoryCleanupTest`, and the URL preview images.
#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use crosspaste_core::paste::{FileInfoTree, PasteCollection, create, paste_state};
    use serde_json::json;

    use super::*;

    const DAY: i64 = 1_700_000_000_000;

    fn relative_path(id: i64, create_time: i64, file_name: &str) -> String {
        create_paste_relative_path(
            &PasteCoordinate {
                id,
                app_instance_id: "app".into(),
                create_time,
            },
            file_name,
        )
    }

    fn files_item(relative_paths: &[String], base_path: Option<String>) -> PasteItem {
        let tree = relative_paths
            .iter()
            .map(|path| {
                let name = stored_path_segments(path)
                    .last()
                    .unwrap_or(&"_")
                    .to_string();
                (
                    name,
                    FileInfoTree::File {
                        size: 1,
                        hash: "h".into(),
                    },
                )
            })
            .collect();
        PasteItem::Files(create::files(
            Vec::new(),
            base_path,
            relative_paths.to_vec(),
            tree,
            None,
        ))
    }

    fn paste_data(id: i64, create_time: i64, item: PasteItem) -> PasteData {
        PasteData {
            id,
            app_instance_id: "app".into(),
            paste_type: item.paste_type().code,
            size: item.size(),
            hash: item.hash().into(),
            paste_appear_item: Some(item),
            paste_collection: PasteCollection::default(),
            create_time,
            paste_state: paste_state::LOADED,
            ..PasteData::default()
        }
    }

    fn files_paste(id: i64, create_time: i64, relative_paths: &[String]) -> PasteData {
        paste_data(id, create_time, files_item(relative_paths, None))
    }

    fn write(root: &Path, relative_path: &str) -> PathBuf {
        let path = root.join(relative_path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "x").unwrap();
        path
    }

    fn setup() -> (tempfile::TempDir, UserDataPathProvider) {
        let storage = tempfile::tempdir().unwrap();
        let provider = UserDataPathProvider::new(storage.path().to_path_buf());
        (storage, provider)
    }

    #[test]
    fn deleting_a_paste_removes_its_whole_directory_under_every_per_paste_root() {
        let (storage, provider) = setup();
        let files = storage.path().join("files");
        let own = relative_path(7, DAY, "a.txt");
        let own_file = write(&files, &own);
        // Left next to the file by older versions; not part of the record
        let thumbnail = own_file.with_file_name("thumbnail_a.png");
        fs::write(&thumbnail, "x").unwrap();
        // The FILE-to-IMAGE move left this side's directory behind
        let image_side = write(
            &storage.path().join("images"),
            &relative_path(7, DAY, "b.png"),
        );
        let other_paste = write(&files, &relative_path(8, DAY, "a.txt"));

        clear_paste_data(&files_paste(7, DAY, &[own]), &provider);

        assert!(!own_file.parent().unwrap().exists());
        assert!(!thumbnail.exists());
        assert!(!image_side.parent().unwrap().exists());
        assert!(
            other_paste.exists(),
            "another paste's directory must survive"
        );
    }

    #[test]
    fn stored_paths_win_when_the_create_time_moved_to_another_day() {
        let (storage, provider) = setup();
        let stored = relative_path(7, DAY, "a.txt");
        let file = write(&storage.path().join("files"), &stored);

        clear_paste_data(&files_paste(7, DAY + 3 * 86_400_000, &[stored]), &provider);

        assert!(!file.parent().unwrap().exists());
    }

    #[test]
    fn placeholder_row_of_a_failed_copy_still_reclaims_the_copied_files() {
        let (storage, provider) = setup();
        let copied = write(
            &storage.path().join("files"),
            &relative_path(7, DAY, "first-of-three.txt"),
        );

        clear_paste_data(&files_paste(7, DAY, &[]), &provider);

        assert!(!copied.exists());
    }

    #[test]
    fn dropping_one_item_keeps_the_directory_its_siblings_live_in() {
        let (storage, provider) = setup();
        let files = storage.path().join("files");
        let dropped = relative_path(7, DAY, "dup.png");
        let dropped_file = write(&files, &dropped);
        let sibling = write(&files, &relative_path(7, DAY, "kept.png"));

        clear_paste_item(&files_item(&[dropped], None), true, &provider);

        assert!(!dropped_file.exists());
        assert!(sibling.exists());
    }

    #[test]
    fn deleting_a_paste_does_not_create_missing_roots() {
        let (storage, provider) = setup();
        write(
            &storage.path().join("files"),
            &relative_path(7, DAY, "a.txt"),
        );
        let url = PasteItem::Url(create::url(Vec::new(), "https://crosspaste.com", None));

        clear_paste_data(&files_paste(7, DAY, &[]), &provider);
        clear_paste_data(&paste_data(8, DAY, url), &provider);

        assert!(!storage.path().join("opengraph").exists());
        assert!(!storage.path().join("images").exists());
    }

    #[test]
    fn path_traversal_in_stored_paths_does_not_delete_outside_managed_storage() {
        let base = tempfile::tempdir().unwrap();
        let storage = base.path().join("storage");
        fs::create_dir_all(storage.join("files")).unwrap();
        let provider = UserDataPathProvider::new(storage);
        // files/../../7 resolves to base/7, outside managed storage
        let outside_file = write(base.path(), "7/keep.txt");
        let listed_outside = write(base.path(), "7/a.txt");

        clear_paste_data(&files_paste(7, DAY, &["../../7/a.txt".into()]), &provider);

        assert!(
            outside_file.exists(),
            "files outside managed storage must stay"
        );
        assert!(
            listed_outside.exists(),
            "a listed file outside managed storage must stay"
        );
    }

    #[test]
    fn an_absolute_stored_path_stays_under_the_root() {
        let (storage, provider) = setup();
        fs::create_dir_all(storage.path().join("files")).unwrap();
        let outside = tempfile::tempdir().unwrap();
        let outside_file = write(outside.path(), "a.txt");
        let absolute = outside_file.to_string_lossy().into_owned();
        let item = files_item(std::slice::from_ref(&absolute), None);

        // Kotlin's okio resolve would return the absolute path itself; Rust re-roots it
        let rerooted = stored_path_segments(&absolute)
            .into_iter()
            .fold(storage.path().join("files"), |path, segment| {
                path.join(segment)
            });
        assert_eq!(get_file_paths(&item, &provider), [rerooted]);

        clear_paste_item(&item, true, &provider);

        assert!(
            outside_file.exists(),
            "Kotlin would delete it; Rust keeps it"
        );
    }

    #[test]
    fn a_stored_path_naming_the_root_deletes_nothing() {
        let (storage, provider) = setup();
        let other = write(
            &storage.path().join("files"),
            &relative_path(8, DAY, "a.txt"),
        );

        for stored in ["", ".", "app/.."] {
            clear_paste_item(&files_item(&[stored.into()], None), true, &provider);
        }

        assert!(other.exists());
    }

    #[test]
    fn collection_items_are_cleared_too() {
        let (storage, provider) = setup();
        let files = storage.path().join("files");
        // Owned by this paste on an earlier date (not the coordinate's date), so item cleanup
        // and stored-path directory cleanup both exercise the paste_collection path.
        let earlier_own = relative_path(7, DAY - 86_400_000, "a.txt");
        let earlier_own_file = write(&files, &earlier_own);
        let own = relative_path(7, DAY, "b.txt");
        let own_file = write(&files, &own);
        // Foreign paste id must NOT be touched even if listed in paste_collection.
        let foreign = relative_path(99, DAY, "keep.txt");
        let foreign_file = write(&files, &foreign);
        let mut paste = paste_data(
            7,
            DAY,
            PasteItem::Text(create::text(Vec::new(), "text".into(), None)),
        );
        paste.paste_collection.paste_items = vec![files_item(&[earlier_own, own, foreign], None)];

        clear_paste_data(&paste, &provider);

        assert!(!earlier_own_file.parent().unwrap().exists());
        assert!(!own_file.parent().unwrap().exists());
        assert!(
            foreign_file.exists(),
            "another paste's managed file must survive colliding collection path"
        );
    }

    #[test]
    fn a_url_hash_cannot_climb_out_of_the_opengraph_root() {
        let base = tempfile::tempdir().unwrap();
        let storage = base.path().join("storage");
        let provider = UserDataPathProvider::new(storage.clone());
        let mut url = create::url(Vec::new(), "https://crosspaste.com", None);
        url.hash = "x/../../../../../../victim".into();
        // The directory the path climbs out of must exist for the OS to resolve `..`
        let start = storage
            .join("opengraph")
            .join(relative_path(7, DAY, "openGraphImage-x"));
        fs::create_dir_all(&start).unwrap();
        let victim = write(base.path(), "victim.png");
        let url = PasteItem::Url(url);

        clear_rendering_files(
            &url,
            &paste_data(7, DAY, url.clone()).paste_coordinate(),
            &provider,
        );

        assert!(victim.exists());
    }

    #[test]
    fn stored_paths_with_windows_backslashes_are_cleaned_up() {
        let (storage, provider) = setup();
        let file = write(&storage.path().join("files"), "app/20231114/7/a.txt");

        clear_paste_data(
            &files_paste(7, DAY + 3 * 86_400_000, &["app\\20231114\\7\\a.txt".into()]),
            &provider,
        );

        assert!(!file.parent().unwrap().exists());
    }

    #[test]
    fn external_binding_renames_paths_and_tree_keys_without_clobbering() {
        let names = ["a".to_string(), "a(1)".to_string()];
        let mut item = files_item(&names, None);
        let PasteItem::Files(files) = &mut item else {
            unreachable!()
        };
        files.file_info_tree_map["a(1)"] = FileInfoTree::File {
            size: 2,
            hash: "second".into(),
        };
        let mut paste = paste_data(7, DAY, item);
        // "a" exists in the destination, so "a" becomes "a(1)" and "a(1)" moves on.
        let mut renames = [("a", "a(1)"), ("a(1)", "a(1)(1)")].into_iter();
        bind_external_receive_paths(&mut paste, "/downloads", &mut |name| {
            let (from, to) = renames.next().unwrap();
            assert_eq!(name, from);
            to.into()
        });
        let Some(PasteItem::Files(files)) = &paste.paste_appear_item else {
            unreachable!()
        };
        assert_eq!(files.base_path.as_deref(), Some("/downloads"));
        assert_eq!(files.relative_path_list, ["a(1)", "a(1)(1)"]);
        assert_eq!(
            files.file_info_tree_map.keys().collect::<Vec<_>>(),
            ["a(1)", "a(1)(1)"]
        );
        assert_eq!(files.file_info_tree_map["a(1)"].size(), 1);
        assert_eq!(files.file_info_tree_map["a(1)(1)"].size(), 2);
    }

    #[test]
    fn files_under_a_base_path_belong_to_the_user_and_stay() {
        let (storage, provider) = setup();
        let user_dir = tempfile::tempdir().unwrap();
        let user_file = write(user_dir.path(), "report.pdf");
        let item = files_item(
            &["report.pdf".into()],
            Some(user_dir.path().to_string_lossy().into_owned()),
        );

        clear_paste_data(&paste_data(7, DAY, item), &provider);

        assert!(user_file.exists());
        assert!(storage.path().read_dir().unwrap().next().is_none());
    }

    #[test]
    fn images_resolve_under_the_images_root() {
        let (storage, provider) = setup();
        let path = relative_path(7, DAY, "a.png");
        let PasteItem::Files(files) = files_item(std::slice::from_ref(&path), None) else {
            unreachable!()
        };
        assert_eq!(
            get_file_paths(&PasteItem::Images(files), &provider),
            [storage.path().join("images").join(&path)]
        );
        assert!(
            get_file_paths(
                &PasteItem::Url(create::url(Vec::new(), "x", None)),
                &provider
            )
            .is_empty()
        );
    }

    #[test]
    fn url_preview_images_go_under_both_names_unless_bundled() {
        let (storage, provider) = setup();
        let opengraph = storage.path().join("opengraph");
        let url = PasteItem::Url(create::url(Vec::new(), "https://crosspaste.com", None));
        let current = write(
            &opengraph,
            &relative_path(7, DAY, &format!("openGraphImage-{}.png", url.hash())),
        );
        let legacy = write(&opengraph, &relative_path(7, DAY, OPEN_GRAPH_IMAGE));
        clear_rendering_files(
            &url,
            &paste_data(7, DAY, url.clone()).paste_coordinate(),
            &provider,
        );
        assert!(!current.exists());
        assert!(!legacy.exists());

        let extra_info = json!({"marketingPath": "bundled.png"});
        let marketing = PasteItem::Url(create::url(
            Vec::new(),
            "https://crosspaste.com",
            extra_info.as_object().cloned(),
        ));
        let kept = write(&opengraph, &relative_path(8, DAY, OPEN_GRAPH_IMAGE));
        clear_rendering_files(
            &marketing,
            &paste_data(8, DAY, marketing.clone()).paste_coordinate(),
            &provider,
        );
        assert!(kept.exists());
    }

    #[test]
    fn url_rendering_paths_reject_traversal_hash_and_device_id() {
        let (_storage, provider) = setup();
        let mut malicious_url = create::url(Vec::new(), "https://example.com", None);
        malicious_url.hash = "../../../../outside".into();
        let item = PasteItem::Url(malicious_url);
        let normal_coord = paste_data(9, DAY, item.clone()).paste_coordinate();
        assert_eq!(
            url_rendering_target_path(&item, &normal_coord, &provider),
            None
        );

        let clean_item = PasteItem::Url(create::url(Vec::new(), "https://example.com", None));
        let mut malicious_coord = paste_data(10, DAY, clean_item.clone()).paste_coordinate();
        malicious_coord.app_instance_id = "../escape".into();
        assert_eq!(
            url_rendering_target_path(&clean_item, &malicious_coord, &provider),
            None
        );
        assert_eq!(
            url_legacy_rendering_path(&clean_item, &malicious_coord, &provider),
            None
        );
    }

    #[cfg(unix)]
    #[test]
    fn url_rendering_paths_allow_symlinked_storage_root_and_block_escaping_subdirs() {
        use std::os::unix::fs::symlink;

        let base = tempfile::tempdir().unwrap();
        let real_storage = base.path().join("real-storage");
        let opengraph_root = real_storage.join("opengraph");
        fs::create_dir_all(&opengraph_root).unwrap();

        let symlinked_storage = base.path().join("storage-link");
        symlink(&real_storage, &symlinked_storage).unwrap();

        let provider = UserDataPathProvider::new(symlinked_storage.clone());
        let item = PasteItem::Url(create::url(Vec::new(), "https://example.com/symlink", None));
        let coord = paste_data(11, DAY, item.clone()).paste_coordinate();

        // Storage root traversed through a symlink with existing `opengraph/` must still allow
        // non-existent target preview paths under that root.
        let target = url_rendering_target_path(&item, &coord, &provider)
            .expect("symlinked storage root should resolve valid OpenGraph target path");
        assert!(target.starts_with(symlinked_storage.join("opengraph")));
        assert!(url_legacy_rendering_path(&item, &coord, &provider).is_some());

        // An intermediate symlink inside `opengraph/` pointing outside must still be rejected.
        let outside = base.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        let mut escaped_coord = coord;
        escaped_coord.app_instance_id = "escaped-peer".into();
        symlink(&outside, opengraph_root.join("escaped-peer")).unwrap();
        assert_eq!(
            url_rendering_target_path(&item, &escaped_coord, &provider),
            None
        );
    }

    #[test]
    fn deleting_a_paste_does_not_delete_managed_files_belonging_to_another_paste_id() {
        let (storage, provider) = setup();
        let files = storage.path().join("files");
        let active_path = relative_path(1, DAY, "doc.pdf");
        let active_file = write(&files, &active_path);
        let own_file = write(&files, &relative_path(50, DAY, "temp.part"));

        clear_paste_data(&files_paste(50, DAY, &[active_path]), &provider);

        assert!(
            active_file.exists(),
            "active paste's managed file must survive colliding legacy path"
        );
        assert!(
            !own_file.parent().unwrap().exists(),
            "deleted paste's own coordinate directory should still be removed"
        );
    }

    #[test]
    fn deleting_a_paste_does_not_delete_managed_files_belonging_to_another_app_instance() {
        let (storage, provider) = setup();
        let files = storage.path().join("files");
        let other_device_path = create_paste_relative_path(
            &PasteCoordinate {
                id: 7,
                app_instance_id: "other-app".into(),
                create_time: DAY,
            },
            "doc.pdf",
        );
        let other_device_file = write(&files, &other_device_path);

        clear_paste_data(&files_paste(7, DAY, &[other_device_path]), &provider);

        assert!(
            other_device_file.exists(),
            "another device's managed file must survive"
        );
    }

    #[test]
    fn owned_managed_relative_segments_rejects_absolute_traversal_and_foreign_paths() {
        let coord = PasteCoordinate {
            id: 7,
            app_instance_id: "app".into(),
            create_time: DAY,
        };
        assert_eq!(
            owned_managed_relative_segments("app/2026-12-08/7/doc.pdf", &coord),
            Some(vec!["app", "2026-12-08", "7", "doc.pdf"])
        );
        assert_eq!(
            owned_managed_relative_segments(r"app\2026-12-08\7\sub\doc.pdf", &coord),
            Some(vec!["app", "2026-12-08", "7", "sub", "doc.pdf"])
        );
        assert_eq!(
            owned_managed_relative_segments("/app/2026-12-08/7/doc.pdf", &coord),
            None
        );
        assert_eq!(
            owned_managed_relative_segments(r"C:\app\2026-12-08\7\doc.pdf", &coord),
            None
        );
        assert_eq!(
            owned_managed_relative_segments("app/2026-12-08/7/../8/doc.pdf", &coord),
            None
        );
        assert_eq!(
            owned_managed_relative_segments("app/2026-12-08/8/doc.pdf", &coord),
            None
        );
        assert_eq!(
            owned_managed_relative_segments("other/2026-12-08/7/doc.pdf", &coord),
            None
        );
        assert_eq!(
            owned_managed_relative_segments("app/2026-12-08/7", &coord),
            None
        );
    }

    #[test]
    fn blank_base_path_falls_back_to_managed_storage_and_has_no_external_folder() {
        let (_storage, provider) = setup();
        let rel = relative_path(24, DAY, "sample_photo.png");
        for blank in ["", "   "] {
            let mut item = files_item(std::slice::from_ref(&rel), None);
            if let PasteItem::Files(files) = &mut item {
                files.base_path = Some(blank.to_owned());
            }
            assert_eq!(external_folder_name(&item, &provider), None);
            assert_eq!(
                file_base_path(&item, &provider),
                Some(provider.resolve(AppFileType::File))
            );
            assert_eq!(
                get_file_paths(&item, &provider),
                vec![provider.resolve(AppFileType::File).join(&rel)]
            );
        }
    }
}
