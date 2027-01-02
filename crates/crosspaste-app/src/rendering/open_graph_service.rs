//! Cross-platform URL OpenGraph background fetcher & preview image renderer.
//!
//! Port of Kotlin `com.crosspaste.rendering.OpenGraphService` + `OpenGraphTaskExecutor`:
//! - Honors `AppConfig.enableUrlPreview` live via [`ConfigManager`].
//! - Fetches HTML (`ResourceRequestLimits.HTML`, 8 MiB) over HTTP(S) (respecting manual HTTP/SOCKS
//!   proxy config), extracts page title and best OpenGraph/Twitter/JSON-LD/hero/largest image URL
//!   in Kotlin's exact priority order.
//! - Updates `UrlPasteItem.extraInfo["title"]` using CAS (`SqlPasteDao::update_paste_appear_item_if_unchanged`)
//!   with UTF-8 byte delta and updated search content, so late fetches never overwrite user edits
//!   or URL edits.
//! - Fetches the candidate preview image (`ResourceRequestLimits.IMAGE`, 16 MiB), writes a PNG
//!   atomically to `opengraph/<app>/<date>/<id>/openGraphImage-<hash>.png`, re-checks the row URL
//!   before publishing (removing the file if the paste changed or was deleted), removes any legacy
//!   `openGraphImage.png`, and notifies history subscribers so native UI shells refresh immediately.

use std::sync::{Arc, Mutex, OnceLock};

use crosspaste_core::paste::search_content::create_search_content;
use crosspaste_core::paste::{PasteData, PasteItem, UrlPasteItem, reader};
use crosspaste_storage::paste::files::{
    clear_rendering_files, url_legacy_rendering_path, url_rendering_file_path,
    url_rendering_target_path,
};
use crosspaste_storage::paste::{RawPasteSnapshot, SqlPasteDao};
use crosspaste_storage::path::UserDataPathProvider;
use scraper::{Html, Selector};
use serde_json::Value;
use tokio::sync::{Semaphore, mpsc};
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

use crate::config::ConfigManager;
use crate::net::resources_client::{ResourceFetchPolicy, ResourcesClient, is_http_url, limits};
use crate::paste::image_handler::DesktopImageHandler;
use crate::ports::OpenGraphSink;
use crate::striped_mutex::StripedMutex;

const MAX_CONCURRENT_RENDERS: usize = 4;
const QUEUE_CAPACITY: usize = 256;
const MAX_OPEN_GRAPH_TITLE_CHARS: usize = 512;

/// Extracted page title and preview image URL from an HTML/XML document.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OpenGraphMetadata {
    pub title: Option<String>,
    pub image_url: Option<String>,
}

struct Selectors {
    meta_og_title: Selector,
    meta_name_og_title: Selector,
    meta_name_twitter_title: Selector,
    meta_prop_twitter_title: Selector,
    title: Selector,
    meta_name_title: Selector,
    meta_itemprop_name: Selector,
    h1: Selector,

    meta_og_image: Selector,
    meta_og_image_url: Selector,
    meta_og_image_secure_url: Selector,
    meta_name_twitter_image: Selector,
    meta_prop_twitter_image: Selector,
    meta_name_twitter_image_src: Selector,
    script_ld_json: Selector,
    meta_name_image: Selector,
    meta_itemprop_image: Selector,
    meta_name_thumbnail: Selector,
    meta_name_thumbnail_url: Selector,
    link_image_src: Selector,
    link_apple_touch_icon: Selector,
    link_icon: Selector,
    article_img: Selector,
    main_img: Selector,
    post_img: Selector,
    content_img: Selector,
    hero_img: Selector,
    banner_img: Selector,
    header_img: Selector,
    img_src: Selector,
}

fn selectors() -> &'static Selectors {
    static SELECTORS: OnceLock<Selectors> = OnceLock::new();
    SELECTORS.get_or_init(|| {
        let parse = |s: &str| Selector::parse(s).expect("valid static CSS selector");
        Selectors {
            meta_og_title: parse(r#"meta[property="og:title"]"#),
            meta_name_og_title: parse(r#"meta[name="og:title"]"#),
            meta_name_twitter_title: parse(r#"meta[name="twitter:title"]"#),
            meta_prop_twitter_title: parse(r#"meta[property="twitter:title"]"#),
            title: parse("title"),
            meta_name_title: parse(r#"meta[name="title"]"#),
            meta_itemprop_name: parse(r#"meta[itemprop="name"]"#),
            h1: parse("h1"),

            meta_og_image: parse(r#"meta[property="og:image"]"#),
            meta_og_image_url: parse(r#"meta[property="og:image:url"]"#),
            meta_og_image_secure_url: parse(r#"meta[property="og:image:secure_url"]"#),
            meta_name_twitter_image: parse(r#"meta[name="twitter:image"]"#),
            meta_prop_twitter_image: parse(r#"meta[property="twitter:image"]"#),
            meta_name_twitter_image_src: parse(r#"meta[name="twitter:image:src"]"#),
            script_ld_json: parse(r#"script[type="application/ld+json"]"#),
            meta_name_image: parse(r#"meta[name="image"]"#),
            meta_itemprop_image: parse(r#"meta[itemprop="image"]"#),
            meta_name_thumbnail: parse(r#"meta[name="thumbnail"]"#),
            meta_name_thumbnail_url: parse(r#"meta[name="thumbnailUrl"]"#),
            link_image_src: parse(r#"link[rel="image_src"]"#),
            link_apple_touch_icon: parse(r#"link[rel="apple-touch-icon"]"#),
            link_icon: parse(r#"link[rel="icon"]"#),
            article_img: parse("article img"),
            main_img: parse("main img"),
            post_img: parse(".post img"),
            content_img: parse(".content img"),
            hero_img: parse(".hero img"),
            banner_img: parse(".banner img"),
            header_img: parse("header img"),
            img_src: parse("img[src]"),
        }
    })
}

fn first_attr(doc: &Html, selector: &Selector, attr: &str) -> Option<String> {
    doc.select(selector)
        .next()
        .and_then(|el| el.value().attr(attr))
        .map(ToOwned::to_owned)
}

fn first_text(doc: &Html, selector: &Selector) -> Option<String> {
    doc.select(selector).next().map(|el| {
        el.text()
            .collect::<String>()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    })
}

/// Scans a JSON-LD `<script>` payload for `"image" : "<value>"` (matching Kotlin's
/// `JSON_LD_IMAGE_PATTERN = """"image"\s*:\s*"([^"]+)""""`).
fn extract_json_ld_image(doc: &Html, sel: &Selectors) -> Option<String> {
    for script in doc.select(&sel.script_ld_json) {
        let data: String = script.text().collect();
        if let Some(url) = scan_json_ld_image_field(&data) {
            return Some(url);
        }
    }
    None
}

fn scan_json_ld_image_field(input: &str) -> Option<String> {
    let mut rest = input;
    while let Some(pos) = rest.find("\"image\"") {
        let after_key = &rest[pos + "\"image\"".len()..];
        let trimmed = after_key.trim_start();
        if let Some(after_colon) = trimmed.strip_prefix(':') {
            let after_ws = after_colon.trim_start();
            if let Some(after_quote) = after_ws.strip_prefix('"')
                && let Some(end_quote) = after_quote.find('"')
                && end_quote > 0
            {
                return Some(after_quote[..end_quote].to_owned());
            }
        }
        rest = after_key;
    }
    None
}

fn find_largest_image(doc: &Html, sel: &Selectors) -> Option<String> {
    let mut best: Option<(i64, String)> = None;
    for img in doc.select(&sel.img_src) {
        let Some(src) = img.value().attr("src") else {
            continue;
        };
        if !is_http_url(src)
            || src.contains("pixel")
            || src.contains("tracking")
            || src.contains("1x1")
            || src.ends_with(".gif")
        {
            continue;
        }
        let width = img
            .value()
            .attr("width")
            .and_then(|v| v.trim().parse::<i64>().ok())
            .unwrap_or(0);
        let height = img
            .value()
            .attr("height")
            .and_then(|v| v.trim().parse::<i64>().ok())
            .unwrap_or(0);
        let area = width.saturating_mul(height);
        if best.as_ref().is_none_or(|(best_area, _)| area > *best_area) {
            best = Some((area, src.to_owned()));
        }
    }
    best.map(|(_, src)| src)
}

fn sanitize_open_graph_title(raw: &str) -> Option<String> {
    let mut out = String::new();
    let mut count = 0usize;
    let mut pending_space = false;
    let mut truncated = false;

    for ch in raw.chars() {
        if ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if ch.is_control() {
            continue;
        }
        if pending_space {
            if count >= MAX_OPEN_GRAPH_TITLE_CHARS {
                truncated = true;
                break;
            }
            out.push(' ');
            count += 1;
            pending_space = false;
        }
        if count >= MAX_OPEN_GRAPH_TITLE_CHARS {
            truncated = true;
            break;
        }
        out.push(ch);
        count += 1;
    }

    if out.is_empty() {
        None
    } else if truncated {
        out.push('…');
        Some(out)
    } else {
        Some(out)
    }
}

/// Parses an HTML document and extracts title and preview image URL in Kotlin `OpenGraphService`'s
/// exact precedence order.
pub fn extract_open_graph(html: &str) -> OpenGraphMetadata {
    let doc = Html::parse_document(html);
    let sel = selectors();

    let title_candidates = [
        first_attr(&doc, &sel.meta_og_title, "content"),
        first_attr(&doc, &sel.meta_name_og_title, "content"),
        first_attr(&doc, &sel.meta_name_twitter_title, "content"),
        first_attr(&doc, &sel.meta_prop_twitter_title, "content"),
        first_text(&doc, &sel.title),
        first_attr(&doc, &sel.meta_name_title, "content"),
        first_attr(&doc, &sel.meta_itemprop_name, "content"),
        first_text(&doc, &sel.h1),
    ];
    let title = title_candidates
        .into_iter()
        .flatten()
        .find_map(|s| sanitize_open_graph_title(&s));

    let large_icon_href = || {
        doc.select(&sel.link_icon)
            .find(|el| {
                el.value()
                    .attr("sizes")
                    .is_some_and(|sizes| sizes.contains("192") || sizes.contains("512"))
            })
            .and_then(|el| el.value().attr("href"))
            .map(ToOwned::to_owned)
    };

    let image_candidates: [Box<dyn FnOnce() -> Option<String>>; 22] = [
        // 1. Open Graph Protocol
        Box::new(|| first_attr(&doc, &sel.meta_og_image, "content")),
        Box::new(|| first_attr(&doc, &sel.meta_og_image_url, "content")),
        Box::new(|| first_attr(&doc, &sel.meta_og_image_secure_url, "content")),
        // 2. Twitter Card
        Box::new(|| first_attr(&doc, &sel.meta_name_twitter_image, "content")),
        Box::new(|| first_attr(&doc, &sel.meta_prop_twitter_image, "content")),
        Box::new(|| first_attr(&doc, &sel.meta_name_twitter_image_src, "content")),
        // 3. Schema.org / JSON-LD
        Box::new(|| extract_json_ld_image(&doc, sel)),
        // 4. Standard HTML <meta> tags
        Box::new(|| first_attr(&doc, &sel.meta_name_image, "content")),
        Box::new(|| first_attr(&doc, &sel.meta_itemprop_image, "content")),
        Box::new(|| first_attr(&doc, &sel.meta_name_thumbnail, "content")),
        Box::new(|| first_attr(&doc, &sel.meta_name_thumbnail_url, "content")),
        // 5. <link> tags
        Box::new(|| first_attr(&doc, &sel.link_image_src, "href")),
        Box::new(|| first_attr(&doc, &sel.link_apple_touch_icon, "href")),
        Box::new(large_icon_href),
        // 6. Article-specific selectors
        Box::new(|| first_attr(&doc, &sel.article_img, "src")),
        Box::new(|| first_attr(&doc, &sel.main_img, "src")),
        Box::new(|| first_attr(&doc, &sel.post_img, "src")),
        Box::new(|| first_attr(&doc, &sel.content_img, "src")),
        // 7. Common hero/banner images
        Box::new(|| first_attr(&doc, &sel.hero_img, "src")),
        Box::new(|| first_attr(&doc, &sel.banner_img, "src")),
        Box::new(|| first_attr(&doc, &sel.header_img, "src")),
        // 8. Largest image fallback
        Box::new(|| find_largest_image(&doc, sel)),
    ];

    let image_url = image_candidates
        .into_iter()
        .filter_map(|candidate| candidate())
        .find(|candidate| is_http_url(candidate));

    OpenGraphMetadata { title, image_url }
}

/// Returns the first `UrlPasteItem` inside `paste_data` (appear item first, then collection),
/// matching Kotlin `PasteData.getPasteItem(UrlPasteItem::class)`.
fn find_url_item(paste_data: &PasteData) -> Option<&UrlPasteItem> {
    paste_data.appear_items().find_map(|item| match item {
        PasteItem::Url(url_item) => Some(url_item),
        _ => None,
    })
}

/// Cross-platform OpenGraph preview renderer shared across macOS, Windows, and Linux.
pub struct OpenGraphService {
    config_manager: Arc<ConfigManager>,
    paste_dao: Arc<SqlPasteDao>,
    user_data_path_provider: Arc<UserDataPathProvider>,
    image_handler: Arc<DesktopImageHandler>,
    resources_client: Arc<dyn ResourcesClient>,
    paste_locks: StripedMutex,
}

impl OpenGraphService {
    pub fn new(
        config_manager: Arc<ConfigManager>,
        paste_dao: Arc<SqlPasteDao>,
        user_data_path_provider: Arc<UserDataPathProvider>,
        image_handler: Arc<DesktopImageHandler>,
        resources_client: Arc<dyn ResourcesClient>,
    ) -> Self {
        Self {
            config_manager,
            paste_dao,
            user_data_path_provider,
            image_handler,
            resources_client,
            paste_locks: StripedMutex::default(),
        }
    }

    /// Fetches OpenGraph metadata and preview image for `paste_id` when it contains an HTTP(S)
    /// URL item and `enableUrlPreview` is enabled.
    pub async fn render_by_id(&self, paste_id: i64) {
        if !self.config_manager.current().general.enable_url_preview {
            return;
        }
        let _guard = self.paste_locks.lock(&paste_id).await;
        let dao = self.paste_dao.clone();
        let snapshot =
            match tokio::task::spawn_blocking(move || dao.get_no_delete_paste_snapshot(paste_id))
                .await
            {
                Ok(Ok(Some(snapshot))) => snapshot,
                Ok(Ok(None)) => return,
                Ok(Err(error)) => {
                    warn!(paste_id, %error, "Failed to load paste for OpenGraph render");
                    return;
                }
                Err(error) => {
                    warn!(paste_id, %error, "OpenGraph load worker panicked");
                    return;
                }
            };
        self.render_paste_locked(&snapshot.paste, Some(&snapshot))
            .await;
    }

    /// Direct entry point matching Kotlin `OpenGraphService.render(pasteData)` (used by tests and
    /// [`Self::render_by_id`]).
    pub async fn render(&self, paste_data: &PasteData) {
        if !self.config_manager.current().general.enable_url_preview {
            return;
        }
        let _guard = self.paste_locks.lock(&paste_data.id).await;
        self.render_paste_locked(paste_data, None).await;
    }

    async fn render_paste_locked(
        &self,
        paste_data: &PasteData,
        raw_snapshot: Option<&RawPasteSnapshot>,
    ) {
        let Some(url_item) = find_url_item(paste_data) else {
            return;
        };
        if !is_http_url(&url_item.url) {
            return;
        }
        let url_paste_item = PasteItem::Url(url_item.clone());
        let coordinate = paste_data.paste_coordinate();
        let Some(target_path) =
            url_rendering_target_path(&url_paste_item, &coordinate, &self.user_data_path_provider)
        else {
            // Bundled marketing preview or non-URL item.
            return;
        };

        if url_rendering_file_path(&url_paste_item, &coordinate, &self.user_data_path_provider)
            .is_some()
        {
            debug!(
                paste_id = paste_data.id,
                "OpenGraph preview image already exists"
            );
            return;
        }

        let response = match self
            .resources_client
            .request_with_policy(
                &url_item.url,
                limits::HTML,
                ResourceFetchPolicy::AllowPrivateInitial,
            )
            .await
        {
            Ok(response) => response,
            Err(error) => {
                debug!(
                    paste_id = paste_data.id,
                    error_kind = error.log_kind(),
                    http_status = error.http_status(),
                    "OpenGraph HTML fetch failed"
                );
                return;
            }
        };
        if !response.is_html_or_xml() {
            return;
        }

        let image_policy = if response.fetched_from_public {
            ResourceFetchPolicy::PublicOnly
        } else {
            ResourceFetchPolicy::AllowPrivateInitial
        };
        let html = response.decode_text();
        let metadata = tokio::task::spawn_blocking(move || extract_open_graph(&html))
            .await
            .unwrap_or_default();

        if let Some(title) = metadata.title {
            self.apply_title_update(paste_data, raw_snapshot, url_item, &title)
                .await;
        }

        let Some(image_url) = metadata.image_url else {
            debug!(paste_id = paste_data.id, "No OpenGraph image found");
            return;
        };

        let image_response = match self
            .resources_client
            .request_with_policy(&image_url, limits::IMAGE, image_policy)
            .await
        {
            Ok(response) => response,
            Err(error) => {
                debug!(
                    paste_id = paste_data.id,
                    error_kind = error.log_kind(),
                    http_status = error.http_status(),
                    "OpenGraph image fetch failed"
                );
                return;
            }
        };

        let image_handler = self.image_handler.clone();
        let image_bytes = image_response.body;
        let write_path = target_path.clone();
        let written = tokio::task::spawn_blocking(move || {
            image_handler.write_png_atomic(&image_bytes, &write_path)
        })
        .await
        .unwrap_or(false);

        if !written {
            debug!(
                paste_id = paste_data.id,
                "Failed to decode or persist OpenGraph preview image"
            );
            return;
        }

        // Verify the paste still exists and holds the same URL before publishing (matches Kotlin
        // `OpenGraphService.parserHtml` late-preview guard).
        let dao = self.paste_dao.clone();
        let paste_id = paste_data.id;
        let current_url_matches = tokio::task::spawn_blocking(move || {
            dao.get_no_delete_paste_data(paste_id)
                .ok()
                .flatten()
                .and_then(|row| row.paste_appear_item)
                .and_then(|item| match item {
                    PasteItem::Url(current) => Some(current.url),
                    _ => None,
                })
        })
        .await
        .ok()
        .flatten()
        .is_some_and(|current_url| current_url == url_item.url);

        if current_url_matches {
            if let Some(legacy_path) = url_legacy_rendering_path(
                &url_paste_item,
                &coordinate,
                &self.user_data_path_provider,
            ) && legacy_path.is_file()
            {
                let _ = std::fs::remove_file(legacy_path);
            }
            info!(
                paste_id = paste_data.id,
                path = %target_path.display(),
                "Saved OpenGraph preview image"
            );
            self.paste_dao.notify_paste_changed();
        } else {
            let provider = self.user_data_path_provider.clone();
            let _ = tokio::task::spawn_blocking(move || {
                clear_rendering_files(&url_paste_item, &coordinate, &provider);
            })
            .await;
        }
    }

    async fn apply_title_update(
        &self,
        paste_data: &PasteData,
        raw_snapshot: Option<&RawPasteSnapshot>,
        url_item: &UrlPasteItem,
        title: &str,
    ) {
        // Only apply when the URL item is the appear item (matches Kotlin
        // `UpdatePasteItemHelper.updateTitle` + `updatePasteAppearItemIfUnchanged`).
        if !matches!(paste_data.paste_appear_item, Some(PasteItem::Url(_))) {
            return;
        }

        let old_title_bytes = url_item.title().map_or(0i64, |s| s.len() as i64);
        let new_title_bytes = title.len() as i64;
        let added_size = new_title_bytes - old_title_bytes;

        let mut updated_url = url_item.clone();
        let mut extra = updated_url.extra_info.take().unwrap_or_default();
        extra.insert("title".to_owned(), Value::String(title.to_owned()));
        updated_url.extra_info = Some(extra);
        updated_url.size = (updated_url.size + added_size).max(0);
        let updated_item = PasteItem::Url(updated_url);

        let body_search = reader::get_search_content(&updated_item);
        let manual_name = updated_item.user_edit_name();
        let mut search_parts: Vec<&str> = Vec::with_capacity(3);
        if let Some(name) = manual_name.as_deref().filter(|s| !s.trim().is_empty()) {
            search_parts.push(name);
        }
        search_parts.push(title);
        if let Some(body) = body_search.as_deref() {
            search_parts.push(body);
        }
        let search_content = create_search_content(paste_data.source.as_deref(), search_parts);

        let dao = self.paste_dao.clone();
        let raw_snapshot = raw_snapshot.cloned();
        let expected = paste_data.clone();
        match tokio::task::spawn_blocking(move || match raw_snapshot {
            Some(snapshot) => dao.update_paste_appear_item_if_unchanged_raw(
                &snapshot,
                &updated_item,
                &search_content,
                added_size,
            ),
            None => dao.update_paste_appear_item_if_unchanged(
                &expected,
                &updated_item,
                &search_content,
                added_size,
            ),
        })
        .await
        {
            Ok(Ok(true)) => {
                debug!(paste_id = paste_data.id, "Applied OpenGraph title");
            }
            Ok(Ok(false)) => {
                debug!(
                    paste_id = paste_data.id,
                    "Skipped stale OpenGraph title writeback because paste changed"
                );
            }
            Ok(Err(error)) => {
                warn!(paste_id = paste_data.id, %error, "Failed to save OpenGraph title");
            }
            Err(error) => {
                warn!(paste_id = paste_data.id, %error, "OpenGraph title worker panicked");
            }
        }
    }
}

/// Bounded, non-blocking background scheduler that drives [`OpenGraphService`] from local and
/// remote URL paste arrivals without stalling clipboard capture or sync handlers.
pub struct OpenGraphScheduler {
    service: Arc<OpenGraphService>,
    tx: mpsc::Sender<i64>,
    rx: Mutex<Option<mpsc::Receiver<i64>>>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl OpenGraphScheduler {
    pub fn new(service: Arc<OpenGraphService>) -> Self {
        let (tx, rx) = mpsc::channel(QUEUE_CAPACITY);
        Self {
            service,
            tx,
            rx: Mutex::new(Some(rx)),
            worker: Mutex::new(None),
        }
    }

    /// Queues a background OpenGraph render for `paste_id`. Drops silently if the queue is full
    /// or shut down so capture/sync never blocks.
    pub fn enqueue(&self, paste_id: i64) {
        if let Err(error) = self.tx.try_send(paste_id) {
            debug!(paste_id, %error, "Skipped enqueueing OpenGraph task");
        }
    }

    /// Starts the background worker loop on the active Tokio runtime. Idempotent.
    pub fn start(&self) {
        let mut worker = self
            .worker
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if worker.is_some() {
            return;
        }
        let Some(mut rx) = self
            .rx
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        else {
            return;
        };
        let service = self.service.clone();
        let semaphore = Arc::new(Semaphore::new(MAX_CONCURRENT_RENDERS));
        *worker = Some(tokio::spawn(async move {
            let mut active = tokio::task::JoinSet::new();
            while let Some(paste_id) = rx.recv().await {
                // Reap any completed tasks so the JoinSet stays bounded.
                while active.try_join_next().is_some() {}
                let Ok(permit) = semaphore.clone().acquire_owned().await else {
                    break;
                };
                let service = service.clone();
                active.spawn(async move {
                    let _permit = permit;
                    service.render_by_id(paste_id).await;
                });
            }
            active.abort_all();
            while active.join_next().await.is_some() {}
        }));
    }

    /// Stops the background worker loop cleanly on application shutdown.
    pub async fn stop(&self) {
        let handle = self
            .worker
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(handle) = handle {
            handle.abort();
            let _ = handle.await;
        }
    }
}

impl OpenGraphSink for OpenGraphScheduler {
    fn enqueue_open_graph(&self, paste_id: i64) {
        self.enqueue(paste_id);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::Path;
    use std::sync::Mutex as StdMutex;

    use crosspaste_core::app_info::AppInfo;
    use crosspaste_core::paste::{PasteCollection, PasteType, create, paste_state};
    use crosspaste_platform::image::{ImageWriter, RgbaImage};
    use crosspaste_storage::Database;

    use super::*;
    use crate::config::AppConfig;
    use crate::net::resources_client::{BoxFuture, ResourceError, ResourceResponse};

    struct FakeResourcesClient {
        responses: HashMap<String, Result<ResourceResponse, String>>,
        requested: StdMutex<Vec<(String, usize, ResourceFetchPolicy)>>,
    }

    impl FakeResourcesClient {
        fn new(responses: HashMap<String, Result<ResourceResponse, String>>) -> Self {
            Self {
                responses,
                requested: StdMutex::new(Vec::new()),
            }
        }

        fn calls(&self) -> Vec<(String, usize, ResourceFetchPolicy)> {
            self.requested.lock().unwrap().clone()
        }
    }

    impl ResourcesClient for FakeResourcesClient {
        fn request_with_policy<'a>(
            &'a self,
            url: &'a str,
            max_bytes: usize,
            policy: ResourceFetchPolicy,
        ) -> BoxFuture<'a, Result<ResourceResponse, ResourceError>> {
            self.requested
                .lock()
                .unwrap()
                .push((url.to_owned(), max_bytes, policy));
            let res = match self.responses.get(url) {
                Some(Ok(ok)) => Ok(ok.clone()),
                Some(Err(msg)) => Err(ResourceError::Transport(msg.clone())),
                None => Err(ResourceError::HttpStatus(404)),
            };
            Box::pin(async move { res })
        }
    }

    #[derive(Default)]
    struct FakeImageWriter;

    impl ImageWriter for FakeImageWriter {
        fn write_image(&self, _: &[u8], _: &str, _: &Path) -> bool {
            false
        }

        fn decode_rgba(&self, _: &[u8]) -> Option<RgbaImage> {
            None
        }

        fn encode_png(&self, data: &[u8]) -> Option<Vec<u8>> {
            (!data.is_empty()).then(|| {
                let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
                png.extend_from_slice(data);
                png
            })
        }
    }

    fn harness(
        enable_url_preview: bool,
        responses: HashMap<String, Result<ResourceResponse, String>>,
    ) -> (
        tempfile::TempDir,
        Arc<SqlPasteDao>,
        Arc<UserDataPathProvider>,
        Arc<FakeResourcesClient>,
        OpenGraphService,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(UserDataPathProvider::new(dir.path().join("storage")));
        let database = Arc::new(Database::open_in_memory().unwrap());
        let app_info = AppInfo {
            app_instance_id: "instance".into(),
            app_version: "3.0.0".into(),
            app_revision: "test".into(),
            user_name: "user".into(),
            pairing_version: None,
            max_transport_version: None,
            tls_cert_spki_sha256: None,
        };
        let dao = Arc::new(SqlPasteDao::new(app_info, database, storage.clone()));
        let mut cfg = AppConfig::default();
        cfg.general.enable_url_preview = enable_url_preview;
        let config_manager = Arc::new(ConfigManager::for_user_dir(dir.path(), cfg));
        let client = Arc::new(FakeResourcesClient::new(responses));
        let image_handler = Arc::new(DesktopImageHandler::new(Arc::new(FakeImageWriter)));
        let service = OpenGraphService::new(
            config_manager,
            dao.clone(),
            storage.clone(),
            image_handler,
            client.clone(),
        );
        (dir, dao, storage, client, service)
    }

    fn insert_url_paste(dao: &SqlPasteDao, url: &str) -> PasteData {
        let item = PasteItem::Url(create::url(Vec::new(), url, None));
        let mut paste = PasteData {
            id: 0,
            app_instance_id: "instance".into(),
            paste_appear_item: Some(item.clone()),
            paste_collection: PasteCollection {
                paste_items: Vec::new(),
            },
            paste_type: PasteType::URL.code,
            size: item.size(),
            hash: item.hash().to_owned(),
            create_time: 123,
            paste_state: paste_state::LOADED,
            remote: false,
            source: Some("Safari".into()),
            favorite: false,
            paste_search_content: None,
            paste_uuid: PasteData::generate_paste_uuid(),
        };
        let id = dao
            .create_paste_data(&paste, Some(paste_state::LOADED))
            .unwrap();
        paste.id = id;
        paste
    }

    #[tokio::test]
    async fn skips_network_fetch_when_url_preview_is_disabled() {
        let (_dir, dao, _storage, client, service) = harness(false, HashMap::new());
        let paste = insert_url_paste(&dao, "https://example.com/page");
        service.render(&paste).await;
        assert!(client.calls().is_empty());
    }

    #[tokio::test]
    async fn skips_non_web_and_hostless_urls() {
        let (_dir, dao, _storage, client, service) = harness(true, HashMap::new());
        for url in [
            "file:/tmp/example.txt",
            "file:///tmp/example.txt",
            "ftp://files.example.com/readme.txt",
            "mailto:user@example.com",
            "data:text/plain,hello",
            "https:///favicon.ico",
            "http://",
            "https://example.com:invalid/page",
            "//example.com/page",
            "/relative/path",
        ] {
            let paste = insert_url_paste(&dao, url);
            service.render(&paste).await;
        }
        assert!(client.calls().is_empty());
    }

    #[tokio::test]
    async fn skips_non_web_image_candidates_and_falls_back_to_valid_http_image() {
        let page_url = "https://example.com/fallback-image";
        let fallback_img = "https://cdn.example.com/hero.png";
        let html = format!(
            r#"
            <title>Fallback Page</title>
            <link rel="apple-touch-icon" href="/apple-touch-icon.png">
            <article><img src="data:image/png;base64,AAAA" width="800" height="600"></article>
            <img src="/local-large.png" width="1200" height="900">
            <img src="{fallback_img}" width="600" height="400">
            "#
        );
        let mut responses = HashMap::new();
        responses.insert(
            page_url.to_owned(),
            Ok(ResourceResponse {
                body: html.into_bytes(),
                content_type: Some("text/html; charset=utf-8".into()),
                fetched_from_public: true,
            }),
        );
        responses.insert(
            fallback_img.to_owned(),
            Ok(ResourceResponse {
                body: b"fake-img".to_vec(),
                content_type: Some("image/png".into()),
                fetched_from_public: true,
            }),
        );
        let (_dir, dao, storage, client, service) = harness(true, responses);
        let paste = insert_url_paste(&dao, page_url);
        let mut changes = dao.subscribe_changes();
        let rev_before = *changes.borrow_and_update();

        service.render(&paste).await;

        assert_eq!(
            client.calls(),
            vec![
                (
                    page_url.to_owned(),
                    limits::HTML,
                    ResourceFetchPolicy::AllowPrivateInitial,
                ),
                (
                    fallback_img.to_owned(),
                    limits::IMAGE,
                    ResourceFetchPolicy::PublicOnly,
                ),
            ]
        );
        // Title persisted via CAS
        let reloaded = dao.get_loaded_paste_data(paste.id).unwrap().unwrap();
        let PasteItem::Url(reloaded_url) = reloaded.paste_appear_item.as_ref().unwrap() else {
            panic!("expected Url item");
        };
        assert_eq!(
            reloaded_url
                .extra_info
                .as_ref()
                .and_then(|m| m.get("title"))
                .and_then(Value::as_str),
            Some("Fallback Page")
        );
        // Preview image persisted under content-addressed filename & change notified
        let rendered_path = url_rendering_file_path(
            reloaded.paste_appear_item.as_ref().unwrap(),
            &reloaded.paste_coordinate(),
            &storage,
        )
        .expect("preview image should exist");
        assert!(
            rendered_path
                .file_name()
                .unwrap()
                .to_string_lossy()
                .ends_with(&format!("-{}.png", reloaded_url.hash))
        );
        assert!(*changes.borrow_and_update() > rev_before);
    }

    #[tokio::test]
    async fn largest_valid_image_wins_and_tracking_pixels_are_ignored() {
        let hero_url = "https://cdn.example.com/hero.png";
        let html = format!(
            r#"
            <img src="https://cdn.example.com/pixel.gif" width="2000" height="2000">
            <img src="https://cdn.example.com/tracking.png" width="2000" height="2000">
            <img src="https://cdn.example.com/1x1.png" width="2000" height="2000">
            <img src="{hero_url}" width="600" height="400">
            "#
        );
        let meta = extract_open_graph(&html);
        assert_eq!(meta.image_url.as_deref(), Some(hero_url));
    }

    #[tokio::test]
    async fn extracts_json_ld_image_and_og_title_precedence() {
        let html = r#"
        <html><head>
            <title>Fallback Title</title>
            <meta property="og:title" content="OG Title">
            <script type="application/ld+json">{"@type": "Article", "image": "https://cdn.example.com/ld.jpg"}</script>
        </head></html>
        "#;
        let meta = extract_open_graph(html);
        assert_eq!(meta.title.as_deref(), Some("OG Title"));
        assert_eq!(
            meta.image_url.as_deref(),
            Some("https://cdn.example.com/ld.jpg")
        );
    }

    #[tokio::test]
    async fn late_preview_is_discarded_when_paste_url_changed() {
        let old_url = "https://old.example.com";
        let new_url = "https://new.example.com";
        let img_url = "https://cdn.example.com/preview.png";
        let mut responses = HashMap::new();
        responses.insert(
            old_url.to_owned(),
            Ok(ResourceResponse {
                body: format!(
                    r#"<meta property="og:title" content="Old"><meta property="og:image" content="{img_url}">"#
                )
                .into_bytes(),
                content_type: Some("text/html".into()),
                fetched_from_public: true,
            }),
        );
        responses.insert(
            img_url.to_owned(),
            Ok(ResourceResponse {
                body: b"img-bytes".to_vec(),
                content_type: Some("image/png".into()),
                fetched_from_public: true,
            }),
        );
        let (_dir, dao, storage, _client, service) = harness(true, responses);
        let old_paste = insert_url_paste(&dao, old_url);

        // Mutate the stored row to a different URL before the late render runs with `old_paste`.
        let new_item = PasteItem::Url(create::url(Vec::new(), new_url, None));
        assert!(
            dao.update_paste_appear_item_if_unchanged(&old_paste, &new_item, new_url, 0)
                .unwrap()
        );

        service.render(&old_paste).await;

        // Neither the stale title nor the stale preview image should survive.
        let current = dao.get_loaded_paste_data(old_paste.id).unwrap().unwrap();
        let PasteItem::Url(current_url) = current.paste_appear_item.as_ref().unwrap() else {
            panic!("expected Url item");
        };
        assert_eq!(current_url.url, new_url);
        assert!(current_url.extra_info.is_none());
        assert!(
            url_rendering_file_path(
                old_paste.paste_appear_item.as_ref().unwrap(),
                &old_paste.paste_coordinate(),
                &storage,
            )
            .is_none()
        );
    }

    #[tokio::test]
    async fn title_writeback_preserves_manual_name_in_search_index() {
        use crosspaste_storage::paste::PasteSearch;

        let page_url = "https://example.com/renamed";
        let mut responses = HashMap::new();
        responses.insert(
            page_url.to_owned(),
            Ok(ResourceResponse {
                body: br#"<meta property="og:title" content="Fetched Web Title">"#.to_vec(),
                content_type: Some("text/html; charset=utf-8".into()),
                fetched_from_public: true,
            }),
        );
        let (_dir, dao, _storage, _client, service) = harness(true, responses);
        let paste = insert_url_paste(&dao, page_url);

        // Simulate a user renaming the URL card before OpenGraph starts reading the row.
        let mut renamed_item = paste.paste_appear_item.clone().unwrap();
        renamed_item.set_user_edit_name("CustomBookmark".into());
        let renamed_search =
            create_search_content(paste.source.as_deref(), ["CustomBookmark", page_url]);
        assert!(
            dao.update_paste_appear_item_if_unchanged(&paste, &renamed_item, &renamed_search, 0)
                .unwrap()
        );

        service.render_by_id(paste.id).await;

        let by_manual = dao
            .search_paste_data(&PasteSearch::new(vec!["CustomBookmark".into()], 10))
            .unwrap();
        assert_eq!(by_manual.len(), 1);
        assert_eq!(by_manual[0].id, paste.id);

        let by_og_title = dao
            .search_paste_data(&PasteSearch::new(vec!["Fetched".into()], 10))
            .unwrap();
        assert_eq!(by_og_title.len(), 1);
        assert_eq!(by_og_title[0].id, paste.id);
    }

    #[test]
    fn extract_open_graph_bounds_and_sanitizes_oversized_titles() {
        let direct =
            sanitize_open_graph_title(&format!("  Hello\0\x07\tWorld  {}", "a".repeat(2_000)))
                .expect("direct sanitized title");
        assert!(direct.starts_with("Hello World "));
        assert!(!direct.contains('\0'));
        assert!(!direct.contains('\x07'));
        assert_eq!(direct.chars().count(), MAX_OPEN_GRAPH_TITLE_CHARS + 1);
        assert!(direct.ends_with('…'));

        let huge = format!("  Hello\x07\tWorld  {}", "a".repeat(2_000));
        let html =
            format!(r#"<html><head><meta property="og:title" content="{huge}"></head></html>"#);
        let meta = extract_open_graph(&html);
        let title = meta.title.expect("sanitized title");
        assert!(title.starts_with("Hello World "));
        assert!(!title.contains('\x07'));
        assert_eq!(title.chars().count(), MAX_OPEN_GRAPH_TITLE_CHARS + 1);
        assert!(title.ends_with('…'));

        // Control-only metadata should fall through to `<title>`.
        let raw_ctrl = "<html><head><meta property=\"og:title\" content=\"\x01\x02 \"><title>Clean Fallback</title></head></html>";
        let meta_fallback = extract_open_graph(raw_ctrl);
        assert_eq!(meta_fallback.title.as_deref(), Some("Clean Fallback"));
    }

    #[tokio::test]
    async fn render_by_id_writes_title_onto_legacy_row_with_string_encoded_extra_info() {
        let dir = tempfile::tempdir().unwrap();
        let storage = Arc::new(UserDataPathProvider::new(dir.path().join("storage")));
        let database = Arc::new(Database::open_in_memory().unwrap());
        let app_info = AppInfo {
            app_instance_id: "instance".into(),
            app_version: "3.0.0".into(),
            app_revision: "test".into(),
            user_name: "user".into(),
            pairing_version: None,
            max_transport_version: None,
            tls_cert_spki_sha256: None,
        };
        let dao = Arc::new(SqlPasteDao::new(
            app_info,
            database.clone(),
            storage.clone(),
        ));
        let page_url = "https://example.com/legacy";
        let mut responses = HashMap::new();
        responses.insert(
            page_url.to_owned(),
            Ok(ResourceResponse {
                body: br#"<meta property="og:title" content="Fetched Legacy Title">"#.to_vec(),
                content_type: Some("text/html; charset=utf-8".into()),
                fetched_from_public: true,
            }),
        );
        let mut cfg = AppConfig::default();
        cfg.general.enable_url_preview = true;
        let config_manager = Arc::new(ConfigManager::for_user_dir(dir.path(), cfg));
        let service = OpenGraphService::new(
            config_manager,
            dao.clone(),
            storage,
            Arc::new(DesktopImageHandler::new(Arc::new(FakeImageWriter))),
            Arc::new(FakeResourcesClient::new(responses)),
        );

        let paste = insert_url_paste(&dao, page_url);
        let legacy_appear = format!(
            r#"{{"type":1,"identifiers":"","hash":"{}","size":{},"url":"{}","extraInfo":"{{\"title\":404}}"}}"#,
            paste.hash,
            page_url.len() + 3,
            page_url,
        );
        database
            .connection()
            .execute(
                "UPDATE PasteDataEntity SET pasteAppearItem = ?1, size = ?2 WHERE id = ?3",
                (&legacy_appear, (page_url.len() + 3) as i64, paste.id),
            )
            .unwrap();

        service.render_by_id(paste.id).await;

        let updated = dao.get_loaded_paste_data(paste.id).unwrap().unwrap();
        let PasteItem::Url(url_item) = updated.paste_appear_item.as_ref().unwrap() else {
            panic!("expected Url item");
        };
        assert_eq!(url_item.title().as_deref(), Some("Fetched Legacy Title"));
        assert_eq!(
            updated.size,
            (page_url.len() + "Fetched Legacy Title".len()) as i64
        );
    }
}
