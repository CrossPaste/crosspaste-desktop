//! Ports of the Kotlin process plugins (`paste/plugin/process`): the steps that turn the
//! collected items into a paste's final items, in the order `DesktopPasteComponentModule`
//! lists them ([`process_plugins`]).
//!
//! Kotlin catches a plugin that throws and goes on with the items it was given. The only plugin
//! here that can fail is [`FilesToImagesPlugin`] (moving files), which puts back what it moved
//! and keeps the item as it was.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crosspaste_core::file_utils::can_preview_image;
use crosspaste_core::html::is_single_img_in_body;
use crosspaste_core::net::url_validity::is_valid_url;
use crosspaste_core::paste::color_parser::to_color;
use crosspaste_core::paste::{
    FilesPasteItem, PasteCoordinate, PasteItem, PasteType, create, reader,
};
use crosspaste_core::text::kotlin_trim;
use crosspaste_storage::paste::files::{clear_paste_item, get_file_paths};
use crosspaste_storage::path::{AppFileType, UserDataPathProvider};
use indexmap::IndexMap;
use tracing::{info, warn};

/// Kotlin `PasteProcessPlugin`.
pub trait PasteProcessPlugin: Send + Sync {
    fn process(
        &self,
        coordinate: &PasteCoordinate,
        items: Vec<PasteItem>,
        source: Option<&str>,
    ) -> Vec<PasteItem>;

    /// Live non-file paste size cap in bytes when this plugin enforces one.
    fn non_file_limit_bytes(&self) -> Option<i64> {
        None
    }
}

/// The plugins in Kotlin's order. Sort must stay last: the first item decides the row's type,
/// hash, and search content.
pub fn process_plugins(
    max_non_file_bytes: i64,
    user_data_path_provider: Arc<UserDataPathProvider>,
) -> Vec<Box<dyn PasteProcessPlugin>> {
    process_plugins_with_config(max_non_file_bytes, None, user_data_path_provider)
}

/// Like [`process_plugins`], with an optional live [`crate::config::ConfigManager`] so runtime
/// changes to `maxNonFilePasteSize` take effect immediately on the next capture.
pub fn process_plugins_with_config(
    max_non_file_bytes: i64,
    config_manager: Option<Arc<crate::config::ConfigManager>>,
    user_data_path_provider: Arc<UserDataPathProvider>,
) -> Vec<Box<dyn PasteProcessPlugin>> {
    process_plugins_with_hooks(
        max_non_file_bytes,
        config_manager,
        user_data_path_provider,
        None,
    )
}

/// Like [`process_plugins_with_config`], additionally accepting a watch channel notified whenever
/// [`DiscardOversizedNonFilePlugin`] discards every item of a paste (matching Kotlin's warning
/// notification `non_file_paste_discarded_too_large`).
pub fn process_plugins_with_hooks(
    max_non_file_bytes: i64,
    config_manager: Option<Arc<crate::config::ConfigManager>>,
    user_data_path_provider: Arc<UserDataPathProvider>,
    on_oversized_all_discarded: Option<tokio::sync::watch::Sender<u64>>,
) -> Vec<Box<dyn PasteProcessPlugin>> {
    let provider = user_data_path_provider;
    vec![
        Box::new(RemoveInvalidPlugin),
        Box::new(DiscardOversizedNonFilePlugin {
            max_non_file_bytes,
            config_manager,
            on_all_discarded: on_oversized_all_discarded,
        }),
        Box::new(DistinctPlugin {
            user_data_path_provider: provider.clone(),
        }),
        Box::new(GenerateTextPlugin),
        Box::new(GenerateUrlPlugin),
        Box::new(TextToColorPlugin),
        Box::new(FilesToImagesPlugin {
            user_data_path_provider: provider.clone(),
        }),
        Box::new(FileToUrlPlugin {
            user_data_path_provider: provider.clone(),
        }),
        Box::new(RemoveFolderImagePlugin {
            user_data_path_provider: provider.clone(),
        }),
        Box::new(RemoveHtmlImagePlugin),
        Box::new(SortPlugin),
    ]
}

/// okio `Path.extension`: the text after the last dot of the name, empty without one.
fn extension(path: &Path) -> String {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    match name.rfind('.') {
        Some(index) if index != name.len() - 1 => name[index + 1..].to_owned(),
        _ => String::new(),
    }
}

/// Returns `true` when every path in `paths` has a previewable image extension (matching
/// [`FilesToImagesPlugin`]).
pub(crate) fn is_all_previewable_image_files(paths: &[PathBuf]) -> bool {
    !paths.is_empty() && paths.iter().all(|path| can_preview_image(&extension(path)))
}

/// Returns `true` when `paths` is a single Windows Internet Shortcut (`.url`) file with a
/// parseable `URL=` entry (matching [`FileToUrlPlugin`]).
pub(crate) fn is_url_shortcut_file(paths: &[PathBuf]) -> bool {
    matches!(
        paths,
        [path] if extension(path) == "url" && FileToUrlPlugin::extract_url_from_file(path).is_some()
    )
}

/// Drops items without usable content (`PasteItem.isValid`).
pub struct RemoveInvalidPlugin;

impl PasteProcessPlugin for RemoveInvalidPlugin {
    fn process(
        &self,
        _: &PasteCoordinate,
        items: Vec<PasteItem>,
        _: Option<&str>,
    ) -> Vec<PasteItem> {
        items.into_iter().filter(PasteItem::is_valid).collect()
    }
}

fn is_non_file_paste_type(paste_type: PasteType) -> bool {
    matches!(
        paste_type,
        PasteType::TEXT | PasteType::HTML | PasteType::RTF | PasteType::URL | PasteType::COLOR
    )
}

/// Drops non-file items larger than `maxNonFilePasteSize`; files and images are governed by the
/// file sync limits instead. Notifies `on_all_discarded` when every item of a paste is dropped.
pub struct DiscardOversizedNonFilePlugin {
    pub max_non_file_bytes: i64,
    pub config_manager: Option<Arc<crate::config::ConfigManager>>,
    pub on_all_discarded: Option<tokio::sync::watch::Sender<u64>>,
}

impl DiscardOversizedNonFilePlugin {
    fn live_limit_bytes(&self) -> i64 {
        self.config_manager
            .as_ref()
            .map_or(self.max_non_file_bytes, |m| {
                crate::protocol::non_file_limit_bytes(m.current().sync.max_non_file_paste_size_mib)
            })
    }
}

impl PasteProcessPlugin for DiscardOversizedNonFilePlugin {
    fn process(
        &self,
        coordinate: &PasteCoordinate,
        items: Vec<PasteItem>,
        _: Option<&str>,
    ) -> Vec<PasteItem> {
        let had_items = !items.is_empty();
        let limit_bytes = self.live_limit_bytes();
        let retained: Vec<PasteItem> = items
            .into_iter()
            .filter(|item| {
                let oversized =
                    is_non_file_paste_type(item.paste_type()) && item.size() > limit_bytes;
                if oversized {
                    info!(
                        "Discard oversized {} paste item: size={}, limit={}, id={}",
                        item.paste_type().name,
                        item.size(),
                        limit_bytes,
                        coordinate.id
                    );
                }
                !oversized
            })
            .collect();
        if retained.is_empty() && had_items {
            warn!(
                "Every item of paste {} was too large to keep",
                coordinate.id
            );
            if let Some(tx) = &self.on_all_discarded {
                tx.send_modify(|count| *count = count.wrapping_add(1));
            }
        }
        retained
    }

    fn non_file_limit_bytes(&self) -> Option<i64> {
        Some(self.live_limit_bytes())
    }
}

/// Groups the items by type in first-seen order (Kotlin `groupBy`) and reduces each group:
/// the first item of a non-file type (`FirstPlugin`), the files merged into one
/// (`MultiFilesPlugin`), the images merged or the largest kept (`MultiImagesPlugin`).
pub struct DistinctPlugin {
    pub user_data_path_provider: Arc<UserDataPathProvider>,
}

impl PasteProcessPlugin for DistinctPlugin {
    fn process(
        &self,
        _: &PasteCoordinate,
        items: Vec<PasteItem>,
        _: Option<&str>,
    ) -> Vec<PasteItem> {
        let mut groups: IndexMap<i32, Vec<PasteItem>> = IndexMap::new();
        for item in items {
            groups.entry(item.paste_type().code).or_default().push(item);
        }
        let provider = &self.user_data_path_provider;
        groups
            .into_iter()
            .flat_map(|(code, group)| match PasteType::from_code(code) {
                PasteType::FILE => multi_files(group),
                PasteType::IMAGE => multi_images(group, provider),
                paste_type if is_non_file_paste_type(paste_type) => first(group, provider),
                _ => group,
            })
            .collect()
    }
}

/// Kotlin `FirstPlugin`.
fn first(group: Vec<PasteItem>, provider: &UserDataPathProvider) -> Vec<PasteItem> {
    let mut group = group.into_iter();
    let first = group.next();
    for dropped in group {
        clear_paste_item(&dropped, true, provider);
    }
    first.into_iter().collect()
}

fn files_of(item: &PasteItem) -> &FilesPasteItem {
    match item {
        PasteItem::Files(files) | PasteItem::Images(files) => files,
        _ => unreachable!("grouped by file type"),
    }
}

/// The files of `group` as one item, in managed storage (Kotlin drops a reference's `basePath`
/// here too).
fn merged(group: &[PasteItem]) -> FilesPasteItem {
    let mut file_info_tree_map = IndexMap::new();
    for item in group {
        for (name, tree) in &files_of(item).file_info_tree_map {
            file_info_tree_map.insert(name.clone(), tree.clone());
        }
    }
    create::files(
        group
            .iter()
            .flat_map(|i| i.identifiers().to_vec())
            .collect(),
        None,
        group
            .iter()
            .flat_map(|i| files_of(i).relative_path_list.clone())
            .collect(),
        file_info_tree_map,
        None,
    )
}

/// Kotlin `MultiFilesPlugin`.
fn multi_files(group: Vec<PasteItem>) -> Vec<PasteItem> {
    if group.len() <= 1 {
        return group;
    }
    vec![PasteItem::Files(merged(&group))]
}

/// Kotlin `MultiImagesPlugin`: images decoded from memory (every identifier `image...`) are
/// alternatives of one image, of which the largest stays; image files are merged.
fn multi_images(group: Vec<PasteItem>, provider: &UserDataPathProvider) -> Vec<PasteItem> {
    if group.len() <= 1 {
        return group;
    }
    let all_memory_images = group
        .iter()
        .all(|item| item.identifiers().iter().all(|id| id.starts_with("image")));
    if !all_memory_images {
        return vec![PasteItem::Images(merged(&group))];
    }
    // Kotlin `maxBy`: the first of the largest.
    let largest = group.iter().enumerate().fold(0, |best, (index, item)| {
        if item.size() > group[best].size() {
            index
        } else {
            best
        }
    });
    let kept_paths: HashSet<PathBuf> = get_file_paths(&group[largest], provider)
        .into_iter()
        .collect();
    let mut kept = None;
    for (index, item) in group.into_iter().enumerate() {
        if index == largest {
            kept = Some(item);
        } else if !get_file_paths(&item, provider)
            .iter()
            .any(|path| kept_paths.contains(path))
        {
            clear_paste_item(&item, true, provider);
        }
    }
    kept.into_iter().collect()
}

/// HTML or RTF without a text item gets one with the markup's plain text (HTML first), with no
/// identifiers.
pub struct GenerateTextPlugin;

impl PasteProcessPlugin for GenerateTextPlugin {
    fn process(
        &self,
        _: &PasteCoordinate,
        mut items: Vec<PasteItem>,
        _: Option<&str>,
    ) -> Vec<PasteItem> {
        let has_text = items.iter().any(|i| matches!(i, PasteItem::Text(_)));
        if has_text {
            return items;
        }
        let markup = items
            .iter()
            .find(|i| matches!(i, PasteItem::Html(_)))
            .or_else(|| items.iter().find(|i| matches!(i, PasteItem::Rtf(_))));
        if let Some(markup) = markup {
            let text = reader::get_text(markup);
            if !text.is_empty() {
                items.push(PasteItem::Text(create::text(Vec::new(), text, None)));
            }
        }
        items
    }
}

/// The first text item, trimmed, becomes a URL item as well when it is a URL and the paste has
/// none.
pub struct GenerateUrlPlugin;

impl PasteProcessPlugin for GenerateUrlPlugin {
    fn process(
        &self,
        _: &PasteCoordinate,
        mut items: Vec<PasteItem>,
        _: Option<&str>,
    ) -> Vec<PasteItem> {
        if items.iter().any(|i| matches!(i, PasteItem::Url(_))) {
            return items;
        }
        let text = items.iter().find_map(|item| match item {
            PasteItem::Text(text) => Some(text),
            _ => None,
        });
        if let Some(text) = text {
            let url = create::normalize_url(&text.text);
            if is_valid_url(url) {
                let item = create::url(text.identifiers.clone(), url, None);
                items.push(PasteItem::Url(item));
            }
        }
        items
    }
}

/// The first text item becomes a color item as well when it is a color and the paste has none.
pub struct TextToColorPlugin;

impl PasteProcessPlugin for TextToColorPlugin {
    fn process(
        &self,
        _: &PasteCoordinate,
        mut items: Vec<PasteItem>,
        _: Option<&str>,
    ) -> Vec<PasteItem> {
        if items.iter().any(|i| matches!(i, PasteItem::Color(_))) {
            return items;
        }
        let color = items
            .iter()
            .find_map(|item| match item {
                PasteItem::Text(text) => Some(text),
                _ => None,
            })
            .and_then(|text| {
                to_color(&text.text).map(|argb| create::color(text.identifiers.clone(), argb, None))
            });
        items.extend(color.map(PasteItem::Color));
        items
    }
}

/// Files that are all images become an images item; files copied into managed storage move
/// from the file directory to the image directory.
pub struct FilesToImagesPlugin {
    pub user_data_path_provider: Arc<UserDataPathProvider>,
}

impl FilesToImagesPlugin {
    /// Moves every file of `files` from managed file storage to image storage, or none.
    fn move_to_images(&self, item: &PasteItem) -> io::Result<()> {
        let provider = &self.user_data_path_provider;
        let file_base = provider.resolve(AppFileType::File);
        let image_base = provider.resolve(AppFileType::Image);
        let mut moved = Vec::new();
        for src in get_file_paths(item, provider) {
            let result = src
                .strip_prefix(&file_base)
                .map(|relative| image_base.join(relative))
                .map_err(io::Error::other)
                .and_then(|dest| {
                    if let Some(parent) = dest.parent() {
                        fs::create_dir_all(parent)?;
                    }
                    fs::rename(&src, &dest)?;
                    Ok(dest)
                });
            match result {
                Ok(dest) => moved.push((src, dest)),
                Err(e) => {
                    // The caller keeps the item as it was, so put the moved files back.
                    for (from, to) in moved.iter().rev() {
                        let _ = fs::rename(to, from);
                    }
                    return Err(io::Error::new(
                        e.kind(),
                        format!("Failed to move file from {}: {e}", src.display()),
                    ));
                }
            }
        }
        Ok(())
    }
}

impl PasteProcessPlugin for FilesToImagesPlugin {
    fn process(
        &self,
        coordinate: &PasteCoordinate,
        items: Vec<PasteItem>,
        _: Option<&str>,
    ) -> Vec<PasteItem> {
        items
            .into_iter()
            .map(|item| {
                let PasteItem::Files(files) = &item else {
                    return item;
                };
                let file_paths = get_file_paths(&item, &self.user_data_path_provider);
                if !is_all_previewable_image_files(&file_paths) {
                    return item;
                }
                if files.base_path.is_none()
                    && let Err(e) = self.move_to_images(&item)
                {
                    warn!(
                        "Paste process plugin FilesToImagesPlugin failed, id={}: {e}",
                        coordinate.id
                    );
                    return item;
                }
                PasteItem::Images(create::files(
                    files.identifiers.clone(),
                    files.base_path.clone(),
                    files.relative_path_list.clone(),
                    files.file_info_tree_map.clone(),
                    files.extra_info.clone(),
                ))
            })
            .collect()
    }
}

/// A single Windows Internet Shortcut file (`.url`) becomes the URL it points to.
pub struct FileToUrlPlugin {
    pub user_data_path_provider: Arc<UserDataPathProvider>,
}

impl FileToUrlPlugin {
    const INTERNET_SHORTCUT: &'static str = "[InternetShortcut]";
    const MAX_FILE_SIZE: u64 = 64 * 1024;
    const URL_PREFIX: &'static str = "URL=";

    fn extract_url_from_file(path: &Path) -> Option<String> {
        // `fs::read` follows a symlink, so the size checked is the target's.
        if fs::metadata(path).ok()?.len() > Self::MAX_FILE_SIZE {
            return None;
        }
        let content = String::from_utf8_lossy(&fs::read(path).ok()?).into_owned();
        Self::parse_url_from_content(&content)
    }

    /// Kotlin `parseUrlFromContent`, with `String.lines()`'s line breaks.
    fn parse_url_from_content(content: &str) -> Option<String> {
        let mut found_internet_shortcut = false;
        for line in content.split("\r\n").flat_map(|l| l.split(['\n', '\r'])) {
            let line = kotlin_trim(line);
            if line == Self::INTERNET_SHORTCUT {
                found_internet_shortcut = true;
                continue;
            }
            if found_internet_shortcut
                && line
                    .get(..Self::URL_PREFIX.len())
                    .is_some_and(|p| p.eq_ignore_ascii_case(Self::URL_PREFIX))
            {
                return Some(kotlin_trim(&line[Self::URL_PREFIX.len()..]).to_owned());
            }
        }
        None
    }
}

impl PasteProcessPlugin for FileToUrlPlugin {
    fn process(
        &self,
        _: &PasteCoordinate,
        items: Vec<PasteItem>,
        _: Option<&str>,
    ) -> Vec<PasteItem> {
        let provider = &self.user_data_path_provider;
        let urls: Vec<String> = items
            .iter()
            .filter_map(|item| match item {
                PasteItem::Url(url) => Some(url.url.clone()),
                _ => None,
            })
            .collect();
        items
            .into_iter()
            .filter_map(|item| {
                if !matches!(item, PasteItem::Files(_)) {
                    return Some(item);
                }
                let paths = get_file_paths(&item, provider);
                let [path] = paths.as_slice() else {
                    return Some(item);
                };
                if extension(path) != "url" {
                    return Some(item);
                }
                let Some(url) = Self::extract_url_from_file(path) else {
                    return Some(item);
                };
                clear_paste_item(&item, true, provider);
                if urls.contains(&url) {
                    None
                } else {
                    Some(PasteItem::Url(create::url(
                        item.identifiers().to_vec(),
                        &url,
                        None,
                    )))
                }
            })
            .collect()
    }
}

/// An image next to a single folder is the folder's icon, and is dropped.
pub struct RemoveFolderImagePlugin {
    pub user_data_path_provider: Arc<UserDataPathProvider>,
}

impl PasteProcessPlugin for RemoveFolderImagePlugin {
    fn process(
        &self,
        _: &PasteCoordinate,
        mut items: Vec<PasteItem>,
        _: Option<&str>,
    ) -> Vec<PasteItem> {
        let provider = &self.user_data_path_provider;
        let Some(image_index) = items.iter().position(|i| matches!(i, PasteItem::Images(_))) else {
            return items;
        };
        if get_file_paths(&items[image_index], provider).len() != 1 {
            return items;
        }
        let Some(files) = items.iter().find(|i| matches!(i, PasteItem::Files(_))) else {
            return items;
        };
        let is_single_folder = matches!(
            get_file_paths(files, provider).as_slice(),
            [path] if fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
        );
        if is_single_folder {
            let image = items.remove(image_index);
            clear_paste_item(&image, true, provider);
        }
        items
    }
}

/// HTML that is just the copied image (an `<img>` alone in the body) is dropped next to it.
pub struct RemoveHtmlImagePlugin;

impl PasteProcessPlugin for RemoveHtmlImagePlugin {
    fn process(
        &self,
        _: &PasteCoordinate,
        mut items: Vec<PasteItem>,
        _: Option<&str>,
    ) -> Vec<PasteItem> {
        if !items.iter().any(|i| matches!(i, PasteItem::Images(_))) {
            return items;
        }
        let html = items.iter().position(|i| matches!(i, PasteItem::Html(_)));
        if let Some(index) = html
            && let PasteItem::Html(item) = &items[index]
            && is_single_img_in_body(&item.html)
        {
            items.remove(index);
        }
        items
    }
}

/// Highest type priority first; items of the same priority keep their order.
pub struct SortPlugin;

impl PasteProcessPlugin for SortPlugin {
    fn process(
        &self,
        _: &PasteCoordinate,
        mut items: Vec<PasteItem>,
        _: Option<&str>,
    ) -> Vec<PasteItem> {
        items.sort_by_key(|item| std::cmp::Reverse(item.paste_type().priority));
        items
    }
}

/// Ports of Kotlin `RemoveInvalidPluginTest`, `DiscardOversizedNonFilePluginTest`,
/// `DistinctPluginTest` (with `MultiFilesPlugin` and `MultiImagesPlugin`),
/// `GenerateTextPluginTest`, `GenerateUrlPluginTest`, `TextToColorPluginTest`,
/// `FilesToImagesPluginTest`, `FileToUrlPlugin`, `RemoveFolderImagePlugin`,
/// `RemoveHtmlImagePluginTest`, and `SortPluginTest`.
#[cfg(test)]
mod tests {
    use super::*;
    use crosspaste_core::paste::TextPasteItem;

    fn coord() -> PasteCoordinate {
        PasteCoordinate {
            id: 1,
            app_instance_id: "test".into(),
            create_time: 0,
        }
    }

    fn provider() -> Arc<UserDataPathProvider> {
        Arc::new(UserDataPathProvider::new(
            std::env::temp_dir().join("crosspaste-test-unused-storage"),
        ))
    }

    fn distinct() -> DistinctPlugin {
        DistinctPlugin {
            user_data_path_provider: provider(),
        }
    }

    fn run(plugin: &dyn PasteProcessPlugin, items: Vec<PasteItem>) -> Vec<PasteItem> {
        plugin.process(&coord(), items, None)
    }

    fn text(value: &str) -> PasteItem {
        PasteItem::Text(create::text(Vec::new(), value.into(), None))
    }

    fn url(value: &str) -> PasteItem {
        PasteItem::Url(create::url(Vec::new(), value, None))
    }

    fn html(value: &str) -> PasteItem {
        PasteItem::Html(create::html(Vec::new(), value.into(), None))
    }

    fn color(value: i32) -> PasteItem {
        PasteItem::Color(create::color(Vec::new(), value, None))
    }

    fn invalid_text() -> PasteItem {
        PasteItem::Text(TextPasteItem {
            identifiers: Vec::new(),
            hash: String::new(),
            size: 0,
            text: String::new(),
            extra_info: None,
        })
    }

    fn count(items: &[PasteItem], paste_type: PasteType) -> usize {
        items
            .iter()
            .filter(|i| i.paste_type() == paste_type)
            .count()
    }

    // RemoveInvalidPluginTest

    #[test]
    fn remove_invalid_keeps_valid_items_and_drops_invalid_ones() {
        assert!(run(&RemoveInvalidPlugin, Vec::new()).is_empty());
        assert_eq!(run(&RemoveInvalidPlugin, vec![text("hello")]).len(), 1);
        assert!(run(&RemoveInvalidPlugin, vec![invalid_text()]).is_empty());
        assert_eq!(
            run(&RemoveInvalidPlugin, vec![text("hello"), invalid_text()]),
            vec![text("hello")]
        );
        let three = vec![text("one"), text("two"), text("three")];
        assert_eq!(run(&RemoveInvalidPlugin, three).len(), 3);
    }

    // DiscardOversizedNonFilePluginTest

    const MAX: i64 = 8 * 1024 * 1024;

    fn sized_text(hash: &str, size: i64) -> PasteItem {
        PasteItem::Text(TextPasteItem {
            identifiers: Vec::new(),
            hash: hash.into(),
            size,
            text: hash.into(),
            extra_info: None,
        })
    }

    #[test]
    fn oversized_items_are_dropped_and_the_rest_kept() {
        let (tx, rx) = tokio::sync::watch::channel(0u64);
        let plugin = DiscardOversizedNonFilePlugin {
            max_non_file_bytes: MAX,
            config_manager: None,
            on_all_discarded: Some(tx),
        };
        assert!(run(&plugin, vec![sized_text("oversized", MAX + 1)]).is_empty());
        assert_eq!(*rx.borrow(), 1);
        assert_eq!(
            run(
                &plugin,
                vec![text("small"), sized_text("oversized", MAX + 1)]
            ),
            vec![text("small")]
        );
        assert_eq!(*rx.borrow(), 1);
        assert!(run(&plugin, Vec::new()).is_empty());
        let at_limit = vec![sized_text("at-limit", MAX)];
        assert_eq!(run(&plugin, at_limit.clone()), at_limit);
        assert_eq!(*rx.borrow(), 1);
    }

    #[test]
    fn a_raised_limit_retains_previously_oversized_items() {
        let plugin = DiscardOversizedNonFilePlugin {
            max_non_file_bytes: 64 * 1024 * 1024,
            config_manager: None,
            on_all_discarded: None,
        };
        let items = vec![sized_text("oversized", MAX + 1)];
        assert_eq!(run(&plugin, items.clone()), items);
    }

    // DistinctPluginTest

    #[test]
    fn distinct_keeps_the_first_item_of_each_type() {
        assert!(run(&distinct(), Vec::new()).is_empty());
        assert_eq!(run(&distinct(), vec![text("hello")]).len(), 1);
        assert_eq!(
            run(&distinct(), vec![text("first"), text("second")]),
            vec![text("first")]
        );
        let mixed = run(&distinct(), vec![text("hello"), url("https://example.com")]);
        assert_eq!(mixed.len(), 2);
        assert_eq!(
            run(
                &distinct(),
                vec![url("https://example.com"), url("https://other.com")]
            ),
            vec![url("https://example.com")]
        );
        let deduplicated = run(
            &distinct(),
            vec![
                text("a"),
                text("b"),
                url("https://1.com"),
                url("https://2.com"),
            ],
        );
        assert_eq!(deduplicated, vec![text("a"), url("https://1.com")]);
    }

    // GenerateTextPluginTest

    #[test]
    fn html_without_text_gets_a_text_item() {
        assert!(run(&GenerateTextPlugin, Vec::new()).is_empty());
        assert_eq!(run(&GenerateTextPlugin, vec![text("hello")]).len(), 1);
        let result = run(&GenerateTextPlugin, vec![html("<p>hello world</p>")]);
        assert_eq!(result.len(), 2);
        assert_eq!(count(&result, PasteType::TEXT), 1);
        let result = run(
            &GenerateTextPlugin,
            vec![html("<p>hello</p>"), text("existing")],
        );
        assert_eq!(result.len(), 2);
        assert_eq!(count(&result, PasteType::TEXT), 1);
        let result = run(&GenerateTextPlugin, vec![html("<b>bold text</b>")]);
        assert_eq!(reader::get_text(&result[1]), "bold text");
        assert!(result[1].identifiers().is_empty());
    }

    // GenerateUrlPluginTest

    #[test]
    fn a_url_text_gets_a_url_item_with_its_identifiers() {
        assert!(run(&GenerateUrlPlugin, Vec::new()).is_empty());
        let result = run(&GenerateUrlPlugin, vec![text("https://example.com")]);
        assert_eq!(result.len(), 2);
        assert_eq!(count(&result, PasteType::URL), 1);
        assert_eq!(
            run(&GenerateUrlPlugin, vec![text("not a url at all")]).len(),
            1
        );
        let result = run(
            &GenerateUrlPlugin,
            vec![text("https://example.com"), url("https://other.com")],
        );
        assert_eq!(count(&result, PasteType::URL), 1);
        let identified = PasteItem::Text(create::text(
            vec!["text/plain".into()],
            "https://example.com".into(),
            None,
        ));
        let result = run(&GenerateUrlPlugin, vec![identified]);
        assert_eq!(result[1].identifiers(), ["text/plain"]);
        assert_eq!(
            count(
                &run(&GenerateUrlPlugin, vec![text("http://example.com")]),
                PasteType::URL
            ),
            1
        );
    }

    // TextToColorPluginTest

    #[test]
    fn a_color_text_gets_a_color_item() {
        assert!(run(&TextToColorPlugin, Vec::new()).is_empty());
        let result = run(&TextToColorPlugin, vec![text("#FF0000")]);
        assert_eq!(result.len(), 2);
        assert_eq!(count(&result, PasteType::COLOR), 1);
        assert_eq!(run(&TextToColorPlugin, vec![text("hello world")]).len(), 1);
        let result = run(&TextToColorPlugin, vec![text("#FF0000"), color(0x00FF00)]);
        assert_eq!(count(&result, PasteType::COLOR), 1);
        assert_eq!(
            count(
                &run(&TextToColorPlugin, vec![text("rgb(255, 0, 0)")]),
                PasteType::COLOR
            ),
            1
        );
        assert_eq!(
            count(
                &run(&TextToColorPlugin, vec![text("#F00")]),
                PasteType::COLOR
            ),
            1
        );
    }

    // SortPluginTest

    #[test]
    fn sort_puts_the_highest_priority_first_and_keeps_ties_in_order() {
        assert!(run(&SortPlugin, Vec::new()).is_empty());
        assert_eq!(run(&SortPlugin, vec![text("hello")]), vec![text("hello")]);
        let result = run(
            &SortPlugin,
            vec![
                text("text"),
                color(0xFF0000),
                url("https://example.com"),
                html("<b>bold</b>"),
            ],
        );
        let priorities: Vec<i32> = result.iter().map(|i| i.paste_type().priority).collect();
        assert!(
            priorities.windows(2).all(|w| w[0] >= w[1]),
            "{priorities:?}"
        );
        assert_eq!(
            run(&SortPlugin, vec![text("first"), text("second")]),
            vec![text("first"), text("second")]
        );
        let with_source = SortPlugin.process(&coord(), vec![text("hello")], Some("Chrome"));
        assert_eq!(with_source, vec![text("hello")]);
    }

    // FilesToImagesPluginTest, RemoveHtmlImagePluginTest, and the file plugins

    use crosspaste_core::paste::FileInfoTree;

    fn single(size: i64, hash: &str) -> FileInfoTree {
        FileInfoTree::File {
            size,
            hash: hash.into(),
        }
    }

    fn files_item(relative: &[&str], names: &[&str]) -> PasteItem {
        PasteItem::Files(create::files(
            vec!["application/x-java-file-list".into()],
            None,
            relative.iter().map(|r| r.to_string()).collect(),
            names
                .iter()
                .enumerate()
                .map(|(i, n)| (n.to_string(), single(1, &format!("h{i}"))))
                .collect(),
            None,
        ))
    }

    fn image(identifier: &str, size: i64, relative: &str) -> PasteItem {
        PasteItem::Images(create::files(
            vec![identifier.into()],
            None,
            vec![relative.into()],
            IndexMap::from([(
                relative.rsplit('/').next().unwrap().to_owned(),
                single(size, relative),
            )]),
            None,
        ))
    }

    fn storage() -> (tempfile::TempDir, Arc<UserDataPathProvider>) {
        let dir = tempfile::tempdir().unwrap();
        let provider = Arc::new(UserDataPathProvider::new(dir.path().to_path_buf()));
        (dir, provider)
    }

    fn write(root: &Path, relative: &str, content: &str) -> std::path::PathBuf {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, content).unwrap();
        path
    }

    #[test]
    fn files_that_are_all_images_move_to_image_storage() {
        let (dir, provider) = storage();
        let a = write(dir.path(), "files/app/2026-10-06/7/a.png", "a");
        let plugin = FilesToImagesPlugin {
            user_data_path_provider: provider,
        };
        let item = files_item(&["app/2026-10-06/7/a.png"], &["a.png"]);
        let result = run(&plugin, vec![item]);
        assert!(matches!(result.as_slice(), [PasteItem::Images(_)]));
        assert!(!a.exists());
        assert!(dir.path().join("images/app/2026-10-06/7/a.png").exists());

        let not_images = files_item(&["app/2026-10-06/7/a.txt"], &["a.txt"]);
        assert!(matches!(
            run(&plugin, vec![not_images]).as_slice(),
            [PasteItem::Files(_)]
        ));
    }

    #[test]
    fn a_failed_move_puts_the_files_already_moved_back() {
        let (dir, provider) = storage();
        let first = "app/2026-10-06/7/a.png";
        let first_file = write(dir.path(), &format!("files/{first}"), "a");
        let plugin = FilesToImagesPlugin {
            user_data_path_provider: provider,
        };
        let item = files_item(&[first, "app/2026-10-06/7/b.png"], &["a.png", "b.png"]);
        let result = run(&plugin, vec![item.clone()]);
        assert_eq!(result, vec![item], "the item stays a files item");
        assert!(first_file.exists(), "so its file stays where it points");
        assert!(!dir.path().join(format!("images/{first}")).exists());
    }

    #[test]
    fn an_internet_shortcut_becomes_its_url() {
        let (dir, provider) = storage();
        let shortcut = write(
            dir.path(),
            "files/app/d/1/link.url",
            "[InternetShortcut]\r\n  url= https://example.com/x \r\n",
        );
        let plugin = FileToUrlPlugin {
            user_data_path_provider: provider,
        };
        let result = run(
            &plugin,
            vec![files_item(&["app/d/1/link.url"], &["link.url"])],
        );
        let [PasteItem::Url(url)] = result.as_slice() else {
            panic!("{result:?}");
        };
        assert_eq!(url.url, "https://example.com/x");
        assert_eq!(url.identifiers, ["application/x-java-file-list"]);
        assert!(!shortcut.exists(), "the copied shortcut is deleted");

        write(
            dir.path(),
            "files/app/d/2/link.url",
            "[InternetShortcut]\nURL=https://example.com/x",
        );
        let duplicate = run(
            &plugin,
            vec![
                url_item("https://example.com/x"),
                files_item(&["app/d/2/link.url"], &["link.url"]),
            ],
        );
        assert_eq!(duplicate, vec![url_item("https://example.com/x")]);

        write(
            dir.path(),
            "files/app/d/3/plain.url",
            "URL=https://example.com/x",
        );
        let plain = files_item(&["app/d/3/plain.url"], &["plain.url"]);
        assert_eq!(run(&plugin, vec![plain.clone()]), vec![plain]);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_shortcut_is_size_checked_by_its_target() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("big.url");
        let mut content = "[InternetShortcut]\nURL=https://example.com/x\n".to_owned();
        content.push_str(&" ".repeat(FileToUrlPlugin::MAX_FILE_SIZE as usize));
        fs::write(&target, content).unwrap();
        let link = dir.path().join("link.url");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert_eq!(FileToUrlPlugin::extract_url_from_file(&target), None);
        assert_eq!(FileToUrlPlugin::extract_url_from_file(&link), None);

        let small = dir.path().join("small.url");
        fs::write(&small, "[InternetShortcut]\nURL=https://example.com/x\n").unwrap();
        let small_link = dir.path().join("small-link.url");
        std::os::unix::fs::symlink(&small, &small_link).unwrap();
        assert_eq!(
            FileToUrlPlugin::extract_url_from_file(&small_link).as_deref(),
            Some("https://example.com/x")
        );
    }

    fn url_item(value: &str) -> PasteItem {
        PasteItem::Url(create::url(Vec::new(), value, None))
    }

    #[test]
    fn a_folders_icon_is_dropped() {
        let (dir, provider) = storage();
        fs::create_dir_all(dir.path().join("files/app/d/1/folder")).unwrap();
        let icon = write(dir.path(), "images/app/d/1/icon.png", "icon");
        let plugin = RemoveFolderImagePlugin {
            user_data_path_provider: provider,
        };
        let folder = files_item(&["app/d/1/folder"], &["folder"]);
        let result = run(
            &plugin,
            vec![image("image/png", 4, "app/d/1/icon.png"), folder.clone()],
        );
        assert_eq!(result, vec![folder]);
        assert!(!icon.exists());

        write(dir.path(), "files/app/d/2/file.txt", "x");
        let file = files_item(&["app/d/2/file.txt"], &["file.txt"]);
        let with_image = vec![image("image/png", 4, "app/d/2/i.png"), file];
        assert_eq!(run(&plugin, with_image.clone()), with_image);
    }

    #[test]
    fn html_that_is_only_the_image_is_dropped() {
        let img = image("image/x-java-image", 1, "a/b.png");
        assert!(run(&RemoveHtmlImagePlugin, Vec::new()).is_empty());
        let single = html("<html><body><img src='test.png'/></body></html>");
        assert_eq!(
            run(&RemoveHtmlImagePlugin, vec![single.clone(), img.clone()]),
            vec![img.clone()]
        );
        assert_eq!(
            run(&RemoveHtmlImagePlugin, vec![single.clone()]),
            vec![single]
        );
        for kept in [
            "<html><body><p>text</p><img src='test.png'/></body></html>",
            "<html><body><div><img src='test.png'/></div></body></html>",
        ] {
            assert_eq!(
                run(&RemoveHtmlImagePlugin, vec![html(kept), img.clone()]).len(),
                2
            );
        }
        assert_eq!(
            run(&RemoveHtmlImagePlugin, vec![text("hello"), img.clone()]).len(),
            2
        );
    }

    #[test]
    fn distinct_merges_files_and_keeps_the_largest_memory_image() {
        let merged = run(
            &distinct(),
            vec![files_item(&["r/a"], &["a"]), files_item(&["r/b"], &["b"])],
        );
        let [PasteItem::Files(files)] = merged.as_slice() else {
            panic!("{merged:?}");
        };
        assert_eq!(files.relative_path_list, ["r/a", "r/b"]);
        assert_eq!(files.identifiers.len(), 2);

        let small = image("image/png", 1, "r/s.png");
        let large = image("image/x-java-image", 9, "r/l.png");
        assert_eq!(
            run(&distinct(), vec![small.clone(), large.clone()]),
            vec![large.clone()]
        );

        let file_image = image("application/x-java-file-list", 1, "r/f.png");
        let merged = run(&distinct(), vec![small, file_image]);
        let [PasteItem::Images(images)] = merged.as_slice() else {
            panic!("{merged:?}");
        };
        assert_eq!(images.relative_path_list, ["r/s.png", "r/f.png"]);

        let (dir, provider) = storage();
        let plugin = DistinctPlugin {
            user_data_path_provider: provider,
        };
        let dropped_file = write(dir.path(), "images/app/d/1/small.png", "s");
        let kept_file = write(dir.path(), "images/app/d/1/shared.png", "large");
        let result = run(
            &plugin,
            vec![
                image("image/png", 1, "app/d/1/small.png"),
                image("image/x-java-image", 9, "app/d/1/shared.png"),
                image("image/png", 5, "app/d/1/shared.png"),
            ],
        );
        assert_eq!(
            result,
            vec![image("image/x-java-image", 9, "app/d/1/shared.png")]
        );
        assert!(!dropped_file.exists(), "distinct dropped image is removed");
        assert!(kept_file.exists(), "shared path with the kept image stays");
    }
}
