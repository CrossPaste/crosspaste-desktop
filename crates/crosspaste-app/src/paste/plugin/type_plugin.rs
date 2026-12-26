//! Ports of the Kotlin desktop type plugins (`DesktopTextTypePlugin`, `DesktopHtmlTypePlugin`,
//! `DesktopRtfTypePlugin`, `DesktopUrlTypePlugin`, `DesktopFilesTypePlugin`,
//! `DesktopImageTypePlugin`): each turns one representation of the clipboard into a paste item
//! (`createPrePasteItem` + `loadRepresentation`) and turns a paste item back into clipboard
//! representations (`buildTransferable`).
//!
//! The identifiers are Kotlin's plugin identities, so a captured item's `identifiers` match a
//! Kotlin capture of the same content. `DesktopColorTypePlugin` reads and writes no
//! representation on desktop (colors come from text, see `TextToColorPlugin`).

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crosspaste_core::file_name_normalizer::normalize;
use crosspaste_core::file_utils::{
    calculate_total_size_with_limit, copy_path, get_file_info_tree, get_image_ext_from_file_name,
};
use crosspaste_core::html::first_img_src;
use crosspaste_core::html_color::get_background_color;
use crosspaste_core::net::uri_path::{file_path_to_url, last_path_segment};
use crosspaste_core::paste::native_formats::decode_native_formats;
use crosspaste_core::paste::{
    ExtraInfo, PasteCoordinate, PasteItem, PasteType, create, properties,
};
use crosspaste_core::rtf;
use crosspaste_core::time::now_epoch_millis;
use crosspaste_platform::image::ImageWriter;
use crosspaste_platform::native_formats::has_current_os_mapping;
use crosspaste_platform::pasteboard::{NativeClipboardFlavor, PasteboardContents, Representation};
use crosspaste_storage::paste::files::{
    get_file_paths, resolve_non_conflict_component_with, sanitize_local_component,
};
use crosspaste_storage::path::{AppFileType, UserDataPathProvider, create_paste_relative_path};

use crate::paste::image_handler::DesktopImageHandler;
use indexmap::IndexMap;
use tracing::warn;

/// HTML longer than this is not searched for a background color, which is then transparent.
/// html5ever's tree construction is quadratic in the nesting depth (a 128 KiB document of
/// nested `<div>`s parses in about 0.2 s, 440 KiB in about 3 s); any pasted HTML reaches this,
/// and a background is rarely what a document that size is copied for.
pub const MAX_BACKGROUND_HTML_BYTES: usize = 128 * 1024;

/// What a plugin reads a representation with besides the representation itself (Kotlin passes
/// the paste id and the transferable's flavor map).
pub struct LoadContext<'a> {
    /// The LOADING row, which names the directory copied files go to.
    pub paste_id: i64,
    /// Everything the platform read, for plugins that look at other representations.
    pub contents: &'a PasteboardContents,
}

/// The item filled from a representation, `None` to leave the placeholder, or the error Kotlin
/// records with `collectError`.
pub type LoadResult = io::Result<Option<PasteItem>>;

/// Kotlin `PasteWriteScope`: which items of a paste are written to the clipboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasteWriteScope {
    /// Only items in the primary item's category (files vs non-file content).
    PrimaryCategory,
    /// Every item regardless of category; file/image plugins also offer text and URL flavors.
    All,
}

impl PasteWriteScope {
    pub fn from_paste_primary_type_only(paste_primary_type_only: bool) -> Self {
        if paste_primary_type_only {
            Self::PrimaryCategory
        } else {
            Self::All
        }
    }
}

/// Accumulates clipboard representations across items of a paste (Kotlin
/// `DesktopWriteTransferableBuilder`). Items are fed in reverse order so the primary item lands
/// last and overwrites any overlapping representation; [`Self::set_text_if_absent`] preserves an
/// earlier item's text (Kotlin `DesktopUrlTypePlugin`'s `putIfAbsent`).
#[derive(Debug, Default)]
pub struct PasteboardWriteBuilder {
    html: Option<String>,
    rtf: Option<String>,
    text: Option<String>,
    url: Option<String>,
    files: Option<Vec<PathBuf>>,
    image: Option<Vec<u8>>,
    native_flavors: Vec<NativeClipboardFlavor>,
}

impl PasteboardWriteBuilder {
    pub fn is_empty(&self) -> bool {
        self.html.is_none()
            && self.rtf.is_none()
            && self.text.is_none()
            && self.url.is_none()
            && self.files.is_none()
            && self.image.is_none()
            && self.native_flavors.is_empty()
    }

    pub fn set_html(&mut self, html: String) {
        self.html = Some(html);
    }

    pub fn set_rtf(&mut self, rtf: String) {
        self.rtf = Some(rtf);
    }

    pub fn set_text(&mut self, text: String) {
        self.text = Some(text);
    }

    pub fn set_text_if_absent(&mut self, text: String) {
        self.text.get_or_insert(text);
    }

    pub fn set_url(&mut self, url: String) {
        self.url = Some(url);
    }

    pub fn set_files(&mut self, files: Vec<PathBuf>) {
        if !files.is_empty() {
            self.files = Some(files);
        }
    }

    pub fn set_image(&mut self, image: Vec<u8>) {
        if !image.is_empty() {
            self.image = Some(image);
        }
    }

    pub fn set_native_flavors(&mut self, flavors: Vec<NativeClipboardFlavor>) {
        if !flavors.is_empty() {
            self.native_flavors = flavors;
        }
    }

    /// Returns `true` when at least one attached native clipboard flavor has a mapping on the
    /// current operating system.
    pub fn has_writable_native_flavors(&self) -> bool {
        self.native_flavors
            .iter()
            .any(|flavor| has_current_os_mapping(&flavor.format_id))
    }

    pub fn build(self) -> PasteboardContents {
        let mut representations = Vec::new();
        representations.extend(self.html.map(Representation::Html));
        representations.extend(self.rtf.map(Representation::Rtf));
        representations.extend(self.text.map(Representation::Text));
        representations.extend(self.url.map(Representation::Url));
        representations.extend(self.files.map(Representation::Files));
        representations.extend(self.image.map(Representation::Image));
        if !self.native_flavors.is_empty() {
            representations.push(Representation::NativeFormats(self.native_flavors));
        }
        PasteboardContents { representations }
    }
}

/// Kotlin `PasteTypePlugin`: capture (`create_pre_paste_item`, `load_representation`) and write
/// (`build_transferable`).
pub trait PasteTypePlugin: Send + Sync {
    /// The plugin's identity, which Kotlin keys collected items by (its class).
    fn name(&self) -> &'static str;

    /// The [`PasteType`] this plugin handles (Kotlin `getPasteType`).
    fn paste_type(&self) -> PasteType;

    /// Whether this plugin reads the representation.
    fn accepts(&self, representation: &Representation) -> bool;

    /// The empty item the LOADING row holds while the representation is read.
    fn create_pre_paste_item(&self) -> PasteItem;

    /// The item filled from the representation, or `None` to leave the placeholder (which the
    /// process plugins then drop as invalid).
    fn load_representation(
        &self,
        context: &LoadContext<'_>,
        pre_item: &PasteItem,
        representation: &Representation,
    ) -> LoadResult;

    /// Adds clipboard representations for `item` to `builder` (Kotlin `buildTransferable`).
    fn build_transferable(
        &self,
        item: &PasteItem,
        scope: PasteWriteScope,
        builder: &mut PasteboardWriteBuilder,
    );
}

/// What the file and image plugins need, injected by the caller.
pub struct FilePluginDependencies {
    pub app_instance_id: String,
    /// `maxBackupFileSize` in MiB: larger copied files are kept by reference.
    pub max_backup_file_size: i64,
    pub user_data_path_provider: Arc<UserDataPathProvider>,
    /// The platform's image codecs.
    pub image_writer: Arc<dyn ImageWriter>,
}

/// The type plugins in Kotlin's registration order.
pub fn type_plugins(dependencies: FilePluginDependencies) -> Vec<Arc<dyn PasteTypePlugin>> {
    type_plugins_with_config(dependencies, None)
}

/// Like [`type_plugins`], with an optional live [`crate::config::ConfigManager`] so runtime
/// changes to `maxBackupFileSize` take effect immediately on the next capture.
pub fn type_plugins_with_config(
    dependencies: FilePluginDependencies,
    config_manager: Option<Arc<crate::config::ConfigManager>>,
) -> Vec<Arc<dyn PasteTypePlugin>> {
    vec![
        Arc::new(DesktopFilesTypePlugin {
            app_instance_id: dependencies.app_instance_id.clone(),
            max_backup_file_size: dependencies.max_backup_file_size,
            config_manager,
            user_data_path_provider: dependencies.user_data_path_provider.clone(),
        }),
        Arc::new(DesktopHtmlTypePlugin),
        Arc::new(DesktopRtfTypePlugin),
        Arc::new(DesktopImageTypePlugin {
            app_instance_id: dependencies.app_instance_id,
            image_handler: DesktopImageHandler::new(dependencies.image_writer),
            user_data_path_provider: dependencies.user_data_path_provider,
        }),
        Arc::new(DesktopTextTypePlugin),
        Arc::new(DesktopUrlTypePlugin),
    ]
}

/// A paste's coordinate when a plugin files what it read (Kotlin `PasteCoordinate(id,
/// appInstanceId)`, whose creation time defaults to now).
fn coordinate(app_instance_id: &str, paste_id: i64) -> PasteCoordinate {
    PasteCoordinate {
        id: paste_id,
        app_instance_id: app_instance_id.to_owned(),
        create_time: now_epoch_millis(),
    }
}

/// Kotlin `FileUtils.createPastePath(relativePath, isFile = true, ...)`: the path under the
/// managed directory of `app_file_type`, with its parent directories created.
fn create_paste_path(
    provider: &UserDataPathProvider,
    relative_path: &str,
    app_file_type: AppFileType,
) -> io::Result<PathBuf> {
    let path = provider.resolve(app_file_type).join(relative_path);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    Ok(path)
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Next to items of the other category (`PasteWriteScope::All`), offer files as their names in
/// plain text and, for a single file, as a `file://` URL (matching Kotlin
/// `DesktopFilesTypePlugin` and `DesktopImageTypePlugin`).
fn add_file_all_scope_fallbacks(paths: &[PathBuf], builder: &mut PasteboardWriteBuilder) {
    if paths.is_empty() {
        return;
    }
    let names = paths
        .iter()
        .map(|path| file_name(path))
        .collect::<Vec<_>>()
        .join("\n");
    builder.set_text(names);
    if paths.len() == 1
        && let Some(url) = file_path_to_url(&paths[0])
    {
        builder.set_url(url);
    }
}

fn with_background(extra_info: Option<&ExtraInfo>, background: i32) -> Option<ExtraInfo> {
    let mut extra_info = extra_info.cloned().unwrap_or_default();
    extra_info.insert(properties::BACKGROUND.into(), background.into());
    Some(extra_info)
}

pub struct DesktopTextTypePlugin;

impl DesktopTextTypePlugin {
    /// The first of Kotlin's text identities (`Unicode String`, `text/plain`, `Plain Text`):
    /// the one its distinct step keeps.
    pub const UNICODE_STRING: &'static str = crosspaste_core::paste::type_ids::UNICODE_STRING;
}

impl PasteTypePlugin for DesktopTextTypePlugin {
    fn name(&self) -> &'static str {
        "DesktopTextTypePlugin"
    }

    fn paste_type(&self) -> PasteType {
        PasteType::TEXT
    }

    fn accepts(&self, representation: &Representation) -> bool {
        matches!(representation, Representation::Text(_))
    }

    fn create_pre_paste_item(&self) -> PasteItem {
        PasteItem::Text(create::text(
            vec![Self::UNICODE_STRING.into()],
            String::new(),
            None,
        ))
    }

    fn load_representation(
        &self,
        _: &LoadContext<'_>,
        pre_item: &PasteItem,
        representation: &Representation,
    ) -> LoadResult {
        let Representation::Text(text) = representation else {
            return Ok(None);
        };
        Ok(Some(PasteItem::Text(create::text(
            pre_item.identifiers().to_vec(),
            text.clone(),
            pre_item.extra_info().cloned(),
        ))))
    }

    fn build_transferable(
        &self,
        item: &PasteItem,
        _: PasteWriteScope,
        builder: &mut PasteboardWriteBuilder,
    ) {
        if let PasteItem::Text(text) = item {
            builder.set_text(text.text.clone());
        }
    }
}

pub struct DesktopHtmlTypePlugin;

impl DesktopHtmlTypePlugin {
    pub const HTML_ID: &'static str = crosspaste_core::paste::type_ids::HTML_ID;
}

impl PasteTypePlugin for DesktopHtmlTypePlugin {
    fn name(&self) -> &'static str {
        "DesktopHtmlTypePlugin"
    }

    fn paste_type(&self) -> PasteType {
        PasteType::HTML
    }

    fn accepts(&self, representation: &Representation) -> bool {
        matches!(representation, Representation::Html(_))
    }

    fn create_pre_paste_item(&self) -> PasteItem {
        PasteItem::Html(create::html(
            vec![Self::HTML_ID.into()],
            String::new(),
            None,
        ))
    }

    fn load_representation(
        &self,
        _: &LoadContext<'_>,
        pre_item: &PasteItem,
        representation: &Representation,
    ) -> LoadResult {
        let Representation::Html(html) = representation else {
            return Ok(None);
        };
        let background = if html.len() <= MAX_BACKGROUND_HTML_BYTES {
            get_background_color(html).unwrap_or(0)
        } else {
            0
        };
        Ok(Some(PasteItem::Html(create::html(
            pre_item.identifiers().to_vec(),
            html.clone(),
            with_background(pre_item.extra_info(), background),
        ))))
    }

    fn build_transferable(
        &self,
        item: &PasteItem,
        _: PasteWriteScope,
        builder: &mut PasteboardWriteBuilder,
    ) {
        if let PasteItem::Html(html) = item {
            builder.set_html(html.html.clone());
        }
    }
}

pub struct DesktopRtfTypePlugin;

impl DesktopRtfTypePlugin {
    pub const RTF_ID: &'static str = crosspaste_core::paste::type_ids::RTF_ID;
}

impl PasteTypePlugin for DesktopRtfTypePlugin {
    fn name(&self) -> &'static str {
        "DesktopRtfTypePlugin"
    }

    fn paste_type(&self) -> PasteType {
        PasteType::RTF
    }

    fn accepts(&self, representation: &Representation) -> bool {
        matches!(representation, Representation::Rtf(_))
    }

    fn create_pre_paste_item(&self) -> PasteItem {
        PasteItem::Rtf(create::rtf(vec![Self::RTF_ID.into()], String::new(), None))
    }

    /// Kotlin converts the RTF to HTML only for a background color. Swing's HTML writer never
    /// writes one, so the background is transparent, and the conversion fails exactly where the
    /// RTF reader does, which leaves the placeholder.
    fn load_representation(
        &self,
        _: &LoadContext<'_>,
        pre_item: &PasteItem,
        representation: &Representation,
    ) -> LoadResult {
        let Representation::Rtf(rtf) = representation else {
            return Ok(None);
        };
        if rtf::get_text(rtf).is_none() {
            warn!("Failed to convert RTF to HTML");
            return Ok(None);
        }
        Ok(Some(PasteItem::Rtf(create::rtf(
            pre_item.identifiers().to_vec(),
            rtf.clone(),
            with_background(pre_item.extra_info(), 0),
        ))))
    }

    fn build_transferable(
        &self,
        item: &PasteItem,
        _: PasteWriteScope,
        builder: &mut PasteboardWriteBuilder,
    ) {
        if let PasteItem::Rtf(rtf) = item {
            builder.set_rtf(rtf.rtf.clone());
        }
    }
}

pub struct DesktopUrlTypePlugin;

impl DesktopUrlTypePlugin {
    pub const URL: &'static str = crosspaste_core::paste::type_ids::URL;
}

impl PasteTypePlugin for DesktopUrlTypePlugin {
    fn name(&self) -> &'static str {
        "DesktopUrlTypePlugin"
    }

    fn paste_type(&self) -> PasteType {
        PasteType::URL
    }

    fn accepts(&self, representation: &Representation) -> bool {
        matches!(representation, Representation::Url(_))
    }

    fn create_pre_paste_item(&self) -> PasteItem {
        PasteItem::Url(create::url(vec![Self::URL.into()], "", None))
    }

    fn load_representation(
        &self,
        _: &LoadContext<'_>,
        pre_item: &PasteItem,
        representation: &Representation,
    ) -> LoadResult {
        let Representation::Url(url) = representation else {
            return Ok(None);
        };
        Ok(Some(PasteItem::Url(create::url(
            pre_item.identifiers().to_vec(),
            url,
            pre_item.extra_info().cloned(),
        ))))
    }

    fn build_transferable(
        &self,
        item: &PasteItem,
        _: PasteWriteScope,
        builder: &mut PasteboardWriteBuilder,
    ) {
        if let PasteItem::Url(url) = item {
            builder.set_url(url.url.clone());
            // Offer the URL as plain text too, keeping any text another item already wrote.
            builder.set_text_if_absent(url.url.clone());
        }
    }
}

/// Copied files. They are copied into managed storage, or, when they add up to more than
/// `maxBackupFileSize` or already live in it, kept where they are by reference (`basePath`).
pub struct DesktopFilesTypePlugin {
    app_instance_id: String,
    max_backup_file_size: i64,
    config_manager: Option<Arc<crate::config::ConfigManager>>,
    user_data_path_provider: Arc<UserDataPathProvider>,
}

impl DesktopFilesTypePlugin {
    pub const FILE_LIST_ID: &'static str = crosspaste_core::paste::type_ids::FILE_LIST_ID;
}

impl PasteTypePlugin for DesktopFilesTypePlugin {
    fn name(&self) -> &'static str {
        "DesktopFilesTypePlugin"
    }

    fn paste_type(&self) -> PasteType {
        PasteType::FILE
    }

    fn accepts(&self, representation: &Representation) -> bool {
        matches!(representation, Representation::Files(_))
    }

    fn create_pre_paste_item(&self) -> PasteItem {
        PasteItem::Files(create::files(
            vec![Self::FILE_LIST_ID.into()],
            None,
            Vec::new(),
            IndexMap::new(),
            None,
        ))
    }

    fn load_representation(
        &self,
        context: &LoadContext<'_>,
        pre_item: &PasteItem,
        representation: &Representation,
    ) -> LoadResult {
        let Representation::Files(paths) = representation else {
            return Ok(None);
        };
        let Some(first) = paths.first() else {
            return Ok(None);
        };
        let provider = &self.user_data_path_provider;
        let parent_path = first.parent().unwrap_or(first);
        let max_backup_mib = self
            .config_manager
            .as_ref()
            .map_or(self.max_backup_file_size, |m| {
                m.current().sync.max_backup_file_size_mib
            });
        let max_backup_file_size = max_backup_mib.saturating_mul(1024 * 1024);
        let copy_size_exceeding =
            max_backup_file_size < calculate_total_size_with_limit(paths, max_backup_file_size);
        let copy_from_crosspaste = paths.iter().any(|path| provider.contains(path));
        let use_ref_copy_files = copy_size_exceeding || copy_from_crosspaste;

        let coordinate = coordinate(&self.app_instance_id, context.paste_id);
        let mut file_info_trees = IndexMap::new();
        let mut relative_path_list = Vec::new();
        let mut used_names = HashSet::new();
        let case_insensitive = cfg!(any(windows, target_os = "macos"));
        for path in paths {
            let origin_file_name = file_name(path);
            if use_ref_copy_files {
                relative_path_list.push(origin_file_name.clone());
                file_info_trees.insert(origin_file_name, get_file_info_tree(path)?);
            } else {
                let normalized = sanitize_local_component(&normalize(&origin_file_name));
                let paste_dir = provider.resolve(AppFileType::File).join(
                    std::path::Path::new(&create_paste_relative_path(&coordinate, "_"))
                        .parent()
                        .unwrap_or_else(|| std::path::Path::new("")),
                );
                let file_name = resolve_non_conflict_component_with(
                    &normalized,
                    &mut used_names,
                    case_insensitive,
                    |candidate| std::fs::symlink_metadata(paste_dir.join(candidate)).is_err(),
                );
                let relative_path = create_paste_relative_path(&coordinate, &file_name);
                let file_path = create_paste_path(provider, &relative_path, AppFileType::File)?;
                copy_path(path, &file_path).map_err(|e| {
                    io::Error::new(
                        e.kind(),
                        format!("Failed to copy file {}: {e}", path.display()),
                    )
                })?;
                relative_path_list.push(relative_path);
                file_info_trees.insert(file_name, get_file_info_tree(&file_path)?);
            }
        }
        Ok(Some(PasteItem::Files(create::files(
            pre_item.identifiers().to_vec(),
            use_ref_copy_files.then(|| parent_path.to_string_lossy().into_owned()),
            relative_path_list,
            file_info_trees,
            pre_item.extra_info().cloned(),
        ))))
    }

    fn build_transferable(
        &self,
        item: &PasteItem,
        scope: PasteWriteScope,
        builder: &mut PasteboardWriteBuilder,
    ) {
        if !matches!(item, PasteItem::Files(_)) {
            return;
        }
        let paths = get_file_paths(item, &self.user_data_path_provider);
        if paths.is_empty() {
            return;
        }
        if scope == PasteWriteScope::All {
            add_file_all_scope_fallbacks(&paths, builder);
        }
        builder.set_files(paths);
    }
}

/// A copied image (not a copied image file, which [`DesktopFilesTypePlugin`] keeps): written to
/// managed storage under the name of the copied HTML's first `<img>`, in the format its
/// extension names, else as a PNG with a random name.
pub struct DesktopImageTypePlugin {
    app_instance_id: String,
    image_handler: DesktopImageHandler,
    user_data_path_provider: Arc<UserDataPathProvider>,
}

impl DesktopImageTypePlugin {
    pub const X_JAVA_IMAGE: &'static str = "image/x-java-image";

    /// Kotlin `tryGetImageName`: the last path segment of the HTML's first `<img src>`.
    fn image_name(contents: &PasteboardContents) -> Option<String> {
        last_path_segment(&first_img_src(contents.html()?)?)
    }
}

impl PasteTypePlugin for DesktopImageTypePlugin {
    fn name(&self) -> &'static str {
        "DesktopImageTypePlugin"
    }

    fn paste_type(&self) -> PasteType {
        PasteType::IMAGE
    }

    fn accepts(&self, representation: &Representation) -> bool {
        matches!(representation, Representation::Image(_))
    }

    fn create_pre_paste_item(&self) -> PasteItem {
        PasteItem::Images(create::files(
            vec![Self::X_JAVA_IMAGE.into()],
            None,
            Vec::new(),
            IndexMap::new(),
            None,
        ))
    }

    fn load_representation(
        &self,
        context: &LoadContext<'_>,
        pre_item: &PasteItem,
        representation: &Representation,
    ) -> LoadResult {
        let Representation::Image(data) = representation else {
            return Ok(None);
        };
        // Next to files, the image is their icon.
        if context.contents.has_files() {
            return Ok(None);
        }
        let mut name = normalize(
            &Self::image_name(context.contents)
                .unwrap_or_else(|| format!("{}.png", uuid::Uuid::new_v4())),
        );
        let ext = match get_image_ext_from_file_name(&name) {
            Some(ext) => ext.to_owned(),
            None => {
                name.push_str(".png");
                "png".to_owned()
            }
        };
        name = sanitize_local_component(&name);
        let coordinate = coordinate(&self.app_instance_id, context.paste_id);
        let relative_path = create_paste_relative_path(&coordinate, &name);
        let image_path = create_paste_path(
            &self.user_data_path_provider,
            &relative_path,
            AppFileType::Image,
        )?;
        if !self.image_handler.write_image(data, &ext, &image_path) {
            warn!(
                "Failed to write image for pasteId={} path={}",
                context.paste_id,
                image_path.display()
            );
            return Ok(None);
        }
        let tree = get_file_info_tree(&image_path)?;
        Ok(Some(PasteItem::Images(create::files(
            pre_item.identifiers().to_vec(),
            None,
            vec![relative_path],
            IndexMap::from([(name, tree)]),
            pre_item.extra_info().cloned(),
        ))))
    }

    fn build_transferable(
        &self,
        item: &PasteItem,
        scope: PasteWriteScope,
        builder: &mut PasteboardWriteBuilder,
    ) {
        if !matches!(item, PasteItem::Images(_)) {
            return;
        }
        let paths = get_file_paths(item, &self.user_data_path_provider);
        if paths.is_empty() {
            return;
        }
        if paths.len() == 1
            && let Some(png) = self.image_handler.read_image_png(&paths[0])
        {
            builder.set_image(png);
        }
        // When this paste carries platform-writable native Office/WPS/iWork formats (either on the
        // image item itself for PPTX/Keynote shapes, or on the primary HTML/RTF/Text item alongside
        // a companion image under `PasteWriteScope::All`), omit `Files` (`public.file-url` /
        // `CF_HDROP` / `text/uri-list`): WPS Presentation prioritizes a `.png` file URL over
        // `Art::GVML ClipFormat` and `PowerPoint 14.0 Slides Package`, turning editable objects
        // back into static pictures, whereas non-Office apps still read the PNG bitmap directly.
        let suppress_files = builder.has_writable_native_flavors()
            || decode_native_formats(item.extra_info())
                .iter()
                .any(|entry| has_current_os_mapping(&entry.id));
        if suppress_files {
            return;
        }
        if scope == PasteWriteScope::All {
            add_file_all_scope_fallbacks(&paths, builder);
        }
        builder.set_files(paths);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(plugin: &dyn PasteTypePlugin, representation: Representation) -> Option<PasteItem> {
        let contents = PasteboardContents {
            representations: vec![representation.clone()],
        };
        let context = LoadContext {
            paste_id: 1,
            contents: &contents,
        };
        plugin
            .load_representation(&context, &plugin.create_pre_paste_item(), &representation)
            .unwrap()
    }

    #[test]
    fn html_records_its_background_or_transparent() {
        let PasteItem::Html(item) = load(
            &DesktopHtmlTypePlugin,
            Representation::Html("<div style=\"background-color: #123456\">x</div>".into()),
        )
        .unwrap() else {
            panic!("not html");
        };
        assert_eq!(item.identifiers, ["text/html"]);
        assert_eq!(item.background_color(), 0xFF12_3456_u32 as i32);
        let large = format!(
            "<div style=\"background-color: #123456\">{}</div>",
            "x".repeat(MAX_BACKGROUND_HTML_BYTES)
        );
        let PasteItem::Html(item) =
            load(&DesktopHtmlTypePlugin, Representation::Html(large)).unwrap()
        else {
            panic!("not html");
        };
        assert_eq!(item.background_color(), 0);
    }

    #[test]
    fn rtf_the_reader_rejects_keeps_the_placeholder() {
        assert!(
            load(
                &DesktopRtfTypePlugin,
                Representation::Rtf("{\\rtf1 a}}".into())
            )
            .is_none()
        );
        let PasteItem::Rtf(item) = load(
            &DesktopRtfTypePlugin,
            Representation::Rtf("{\\rtf1 a}".into()),
        )
        .unwrap() else {
            panic!("not rtf");
        };
        assert_eq!(item.identifiers, ["text/rtf"]);
        assert_eq!(item.extra_info.unwrap()["background"], 0);
    }

    #[test]
    fn each_plugin_reads_only_its_representation() {
        let text = Representation::Text("x".into());
        assert!(DesktopTextTypePlugin.accepts(&text));
        assert!(!DesktopHtmlTypePlugin.accepts(&text));
        assert!(load(&DesktopUrlTypePlugin, text.clone()).is_none());

        let (dir, files_plugin, image_plugin, _) = file_and_image_plugins(1);
        assert!(!files_plugin.accepts(&text));
        assert!(!image_plugin.accepts(&text));
        assert!(load(&files_plugin, text.clone()).is_none());
        assert!(load(&image_plugin, text).is_none());
        drop(dir);
    }

    use crate::paste::image_handler::tests::Recorder;
    use crosspaste_core::codec;
    use crosspaste_core::paste::FileInfoTree;

    fn file_and_image_plugins(
        max_backup_file_size: i64,
    ) -> (
        tempfile::TempDir,
        DesktopFilesTypePlugin,
        DesktopImageTypePlugin,
        Arc<Recorder>,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(UserDataPathProvider::new(dir.path().join("storage")));
        let recorder = Arc::new(Recorder::default());
        let files = DesktopFilesTypePlugin {
            app_instance_id: "app".into(),
            max_backup_file_size,
            config_manager: None,
            user_data_path_provider: storage.clone(),
        };
        let image = DesktopImageTypePlugin {
            app_instance_id: "app".into(),
            image_handler: DesktopImageHandler::new(recorder.clone()),
            user_data_path_provider: storage,
        };
        (dir, files, image, recorder)
    }

    fn load_in(
        plugin: &dyn PasteTypePlugin,
        paste_id: i64,
        representations: Vec<Representation>,
        target: usize,
    ) -> LoadResult {
        let contents = PasteboardContents { representations };
        let context = LoadContext {
            paste_id,
            contents: &contents,
        };
        plugin.load_representation(
            &context,
            &plugin.create_pre_paste_item(),
            &contents.representations[target],
        )
    }

    #[test]
    fn image_plugin_names_and_encodes_from_html_or_falls_back_to_png() {
        let (dir, _, plugin, recorder) = file_and_image_plugins(1);
        let storage = dir.path().join("storage");

        // Named from <img src>, keeping its case in the file name while lowercasing the format.
        let PasteItem::Images(jpg) = load_in(
            &plugin,
            7,
            vec![
                Representation::Html("<img src=\"https://example.com/a/Photo.JPG?x=1\">".into()),
                Representation::Image(b"pixels".to_vec()),
            ],
            1,
        )
        .unwrap()
        .unwrap() else {
            panic!("not images");
        };
        let sep = std::path::MAIN_SEPARATOR;
        assert_eq!(jpg.identifiers, ["image/x-java-image"]);
        assert_eq!(jpg.base_path, None);
        assert_eq!(jpg.relative_path_list.len(), 1);
        assert!(jpg.relative_path_list[0].starts_with(&format!("app{sep}")));
        assert!(jpg.relative_path_list[0].ends_with(&format!("{sep}7{sep}Photo.JPG")));
        let written = storage.join("images").join(&jpg.relative_path_list[0]);
        assert_eq!(
            jpg.file_info_tree_map.get("Photo.JPG"),
            Some(&FileInfoTree::File {
                size: std::fs::metadata(&written).unwrap().len() as i64,
                hash: codec::hash_file(&written).unwrap(),
            })
        );

        // Missing extension, non-image extension, and illegal characters in the decoded segment.
        for (id, src, expected_name) in [
            (8, "https://example.com/pictures/cat", "cat.png"),
            (9, "https://example.com/i/readme.txt", "readme.txt.png"),
            (10, "https://example.com/l/a%3Ab%7Cc.png", "a_b_c.png"),
            (11, "https://example.com/f.webp", "f.webp"),
        ] {
            let PasteItem::Images(item) = load_in(
                &plugin,
                id,
                vec![
                    Representation::Html(format!("<img src=\"{src}\">")),
                    Representation::Image(b"pixels".to_vec()),
                ],
                1,
            )
            .unwrap()
            .unwrap() else {
                panic!("not images for {src}");
            };
            assert!(
                item.relative_path_list[0].ends_with(&format!("{sep}{id}{sep}{expected_name}")),
                "{:?}",
                item.relative_path_list
            );
            assert!(item.file_info_tree_map.contains_key(expected_name));
            assert!(
                storage
                    .join("images")
                    .join(&item.relative_path_list[0])
                    .is_file()
            );
        }
        assert_eq!(*recorder.0.lock().unwrap(), ["jpg", "png", "png", "png"]);

        // No HTML, opaque URI, or invalid URI falls back to `{uuid}.png`.
        for (id, html) in [
            (12, None),
            (13, Some("<p>no image tag</p>")),
            (14, Some("<img src=\"data:image/png;base64,AAAA\">")),
            (15, Some("<img src=\"https://example.com/a[1].png\">")),
        ] {
            let mut reps = Vec::new();
            if let Some(html) = html {
                reps.push(Representation::Html(html.into()));
            }
            reps.push(Representation::Image(b"pixels".to_vec()));
            let idx = reps.len() - 1;
            let PasteItem::Images(item) = load_in(&plugin, id, reps, idx).unwrap().unwrap() else {
                panic!("not images for {id}");
            };
            let (name, _) = item.file_info_tree_map.iter().next().unwrap();
            let stem = name.strip_suffix(".png").expect("png fallback");
            assert!(uuid::Uuid::parse_str(stem).is_ok(), "{name}");
        }
    }

    #[test]
    fn image_plugin_skips_file_icons_and_unwritable_formats() {
        let (dir, _, plugin, recorder) = file_and_image_plugins(1);
        let storage = dir.path().join("storage");

        // Next to files, the image is their icon and is not written.
        assert!(
            load_in(
                &plugin,
                1,
                vec![
                    Representation::Files(vec![dir.path().join("any.txt")]),
                    Representation::Image(b"pixels".to_vec()),
                ],
                1,
            )
            .unwrap()
            .is_none()
        );
        assert!(recorder.0.lock().unwrap().is_empty());
        assert!(!storage.join("images").exists());

        // Overlong emoji or extensionless `<img src>` names must be clamped to the local OS
        // component limit (including the appended `.png`) so writing never fails with ENAMETOOLONG.
        let emoji_70 = "🚀".repeat(70);
        let emoji_130 = "🚀".repeat(130);
        let ascii_255 = "a".repeat(255);
        for (id, html) in [
            (
                10,
                format!("<img src=\"https://example.com/{emoji_70}.png\">"),
            ),
            (
                11,
                format!("<img src=\"https://example.com/{emoji_130}.png\">"),
            ),
            (12, format!("<img src=\"https://example.com/{ascii_255}\">")),
        ] {
            let PasteItem::Images(item) = load_in(
                &plugin,
                id,
                vec![
                    Representation::Html(html.clone()),
                    Representation::Image(b"pixels".to_vec()),
                ],
                1,
            )
            .unwrap()
            .unwrap_or_else(|| panic!("expected image to be stored for {html}")) else {
                panic!("not images");
            };
            let stored_name = item.file_info_tree_map.keys().next().unwrap();
            assert!(
                crosspaste_storage::paste::files::safe_storage_component(stored_name),
                "stored image name {stored_name:?} violated local OS component limits"
            );
            #[cfg(not(windows))]
            assert!(
                stored_name.len() <= 255,
                "stored image name length {} exceeded 255 UTF-8 bytes",
                stored_name.len()
            );
            #[cfg(windows)]
            assert!(
                stored_name.encode_utf16().count() <= 255,
                "stored image name length {} exceeded 255 UTF-16 code units",
                stored_name.encode_utf16().count()
            );
            assert!(stored_name.ends_with(".png"));
        }

        // Unsupported extensions (HEIC, SVG) and undecodable bytes leave the placeholder.
        for (id, html, data) in [
            (
                2,
                "<img src=\"https://example.com/g.heic\">",
                &b"pixels"[..],
            ),
            (3, "<img src=\"https://example.com/h.svg\">", &b"pixels"[..]),
            (4, "<img src=\"https://example.com/i.png\">", &b""[..]),
        ] {
            assert!(
                load_in(
                    &plugin,
                    id,
                    vec![
                        Representation::Html(html.into()),
                        Representation::Image(data.to_vec()),
                    ],
                    1,
                )
                .unwrap()
                .is_none(),
                "{html}"
            );
        }
    }

    #[test]
    fn files_plugin_copies_and_normalizes_in_limit_files_and_trees() {
        let (dir, plugin, _, _) = file_and_image_plugins(1);
        let storage = dir.path().join("storage");
        let source = dir.path().join("source");
        std::fs::create_dir_all(source.join("sub")).unwrap();
        // A dotfile is legal on every OS filesystem and normalized to `unnamed.<ext>`.
        let awkward = source.join(".config");
        std::fs::write(&awkward, b"hello").unwrap();
        std::fs::write(source.join("sub/nested.bin"), [1, 2, 3, 4]).unwrap();

        assert!(
            load_in(&plugin, 1, vec![Representation::Files(Vec::new())], 0)
                .unwrap()
                .is_none()
        );

        let PasteItem::Files(item) = load_in(
            &plugin,
            5,
            vec![Representation::Files(vec![awkward, source.join("sub")])],
            0,
        )
        .unwrap()
        .unwrap() else {
            panic!("not files");
        };
        let sep = std::path::MAIN_SEPARATOR;
        assert_eq!(item.identifiers, ["application/x-java-file-list"]);
        assert_eq!(item.base_path, None);
        assert_eq!(item.relative_path_list.len(), 2);
        assert!(item.relative_path_list[0].ends_with(&format!("{sep}5{sep}unnamed.config")));
        assert!(item.relative_path_list[1].ends_with(&format!("{sep}5{sep}sub")));
        assert_eq!(
            item.file_info_tree_map.keys().collect::<Vec<_>>(),
            ["unnamed.config", "sub"]
        );
        assert_eq!(
            std::fs::read(storage.join("files").join(&item.relative_path_list[0])).unwrap(),
            b"hello"
        );
        assert_eq!(
            std::fs::read(
                storage
                    .join("files")
                    .join(&item.relative_path_list[1])
                    .join("nested.bin")
            )
            .unwrap(),
            [1, 2, 3, 4]
        );
    }

    #[test]
    fn files_plugin_keeps_oversized_or_managed_files_by_reference() {
        // `max_backup_file_size = 0` (0 bytes) makes any non-empty file exceed the limit.
        let (dir, zero_limit, _, _) = file_and_image_plugins(0);
        let source = dir.path().join("source");
        std::fs::create_dir_all(&source).unwrap();
        let awkward = source.join(".config");
        std::fs::write(&awkward, b"oversized").unwrap();

        let PasteItem::Files(oversized) = load_in(
            &zero_limit,
            1,
            vec![Representation::Files(vec![awkward])],
            0,
        )
        .unwrap()
        .unwrap() else {
            panic!("not files");
        };
        assert_eq!(
            oversized.base_path.as_deref(),
            Some(source.to_string_lossy().as_ref())
        );
        assert_eq!(
            oversized.relative_path_list,
            [".config"],
            "reference pastes keep the original file name on disk"
        );
        assert!(oversized.file_info_tree_map.contains_key(".config"));
        assert!(!dir.path().join("storage/files").exists());

        // Small file already inside managed storage is also kept by reference, never re-copied.
        let (dir, generous, _, _) = file_and_image_plugins(32);
        let managed_dir = dir.path().join("storage/files/other/2026-01-01/1");
        std::fs::create_dir_all(&managed_dir).unwrap();
        let managed_file = managed_dir.join("kept.txt");
        std::fs::write(&managed_file, b"ok").unwrap();

        let PasteItem::Files(referenced) = load_in(
            &generous,
            2,
            vec![Representation::Files(vec![managed_file])],
            0,
        )
        .unwrap()
        .unwrap() else {
            panic!("not files");
        };
        assert_eq!(
            referenced.base_path.as_deref(),
            Some(managed_dir.to_string_lossy().as_ref())
        );
        assert_eq!(referenced.relative_path_list, ["kept.txt"]);
    }

    #[test]
    fn files_plugin_returns_err_when_copy_or_hashing_fails() {
        let (dir, plugin, _, _) = file_and_image_plugins(1);
        let missing = dir.path().join("missing.txt");
        let err = load_in(&plugin, 1, vec![Representation::Files(vec![missing])], 0).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);

        let (dir, zero_limit, _, _) = file_and_image_plugins(0);
        let missing = dir.path().join("missing_ref.txt");
        assert!(
            load_in(
                &zero_limit,
                1,
                vec![Representation::Files(vec![missing])],
                0
            )
            .is_err()
        );
    }

    #[cfg(unix)]
    #[test]
    fn files_plugin_deduplicates_normalization_collisions_and_detects_symlinked_storage_root() {
        let (dir, plugin, _, _) = file_and_image_plugins(1);
        let source = dir.path().join("source");
        std::fs::create_dir_all(&source).unwrap();
        let first = source.join("a:b.txt");
        let second = source.join("a*b.txt");
        std::fs::write(&first, b"first").unwrap();
        std::fs::write(&second, b"second").unwrap();

        let item = load_in(
            &plugin,
            9,
            vec![Representation::Files(vec![first, second])],
            0,
        )
        .unwrap()
        .unwrap();
        assert!(
            item.is_valid(),
            "colliding normalized filenames must deduplicate instead of dropping the paste"
        );
        let PasteItem::Files(files) = &item else {
            panic!("expected Files item");
        };
        assert_eq!(files.relative_path_list.len(), 2);
        assert_eq!(files.file_info_tree_map.len(), 2);
        let paths = get_file_paths(&item, &plugin.user_data_path_provider);
        assert_eq!(std::fs::read(&paths[0]).unwrap(), b"first");
        assert_eq!(std::fs::read(&paths[1]).unwrap(), b"second");

        // Copying a file from managed storage reached via a symlink alias must be kept by
        // reference rather than copied again.
        let real_storage = dir.path().join("real-storage");
        let managed_dir = real_storage.join("files/app/2026-12-21/1");
        std::fs::create_dir_all(&managed_dir).unwrap();
        let managed_file = managed_dir.join("kept.txt");
        std::fs::write(&managed_file, b"ok").unwrap();
        let storage_link = dir.path().join("storage-link");
        std::os::unix::fs::symlink(&real_storage, &storage_link).unwrap();

        let linked_plugin = DesktopFilesTypePlugin {
            app_instance_id: "app".into(),
            max_backup_file_size: 32,
            config_manager: None,
            user_data_path_provider: Arc::new(UserDataPathProvider::new(storage_link)),
        };
        let PasteItem::Files(referenced) = load_in(
            &linked_plugin,
            10,
            vec![Representation::Files(vec![managed_file])],
            0,
        )
        .unwrap()
        .unwrap() else {
            panic!("expected Files item");
        };
        assert_eq!(
            referenced.base_path.as_deref(),
            Some(managed_dir.to_string_lossy().as_ref())
        );
        assert_eq!(referenced.relative_path_list, ["kept.txt"]);
    }
}
