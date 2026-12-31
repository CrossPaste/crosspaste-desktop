//! Capture helpers inspecting `<img>` elements and browser copy-image HTML wrappers.

use std::sync::OnceLock;

use scraper::{ElementRef, Html};

use super::scanner::{
    TagScan, find_bytes, is_head_metadata_element, scan_tag, should_use_linear_fallback,
    skip_head_element,
};

/// The `<body>` (or `<frameset>`) of a parsed document, as ksoup's `Document.body()` finds it.
fn body_of(document: &Html) -> Option<ElementRef<'_>> {
    document
        .root_element()
        .children()
        .filter_map(ElementRef::wrap)
        .find(|e| matches!(e.value().name(), "body" | "frameset"))
}

/// Kotlin `Ksoup.parse(html).select("img").first()?.attr("src")`: the `src` of the document's
/// first `<img>` (empty when it has none), as `DesktopImageTypePlugin` names a copied image.
pub fn first_img_src(html: &str) -> Option<String> {
    if should_use_linear_fallback(html) {
        return None;
    }
    static IMG_SELECTOR: OnceLock<Option<scraper::Selector>> = OnceLock::new();
    let selector = IMG_SELECTOR
        .get_or_init(|| scraper::Selector::parse("img").ok())
        .as_ref()?;
    let document = Html::parse_document(html);
    document
        .select(selector)
        .next()
        .map(|img| img.value().attr("src").unwrap_or_default().to_owned())
}

/// Kotlin `RemoveHtmlImagePlugin.isSingleImgInBody`: the body's only element child is an
/// `<img>` (text around it does not count).
pub fn is_single_img_in_body(html: &str) -> bool {
    if should_use_linear_fallback(html) {
        return false;
    }
    let document = Html::parse_document(html);
    let Some(body) = body_of(&document) else {
        return false;
    };
    let mut children = body.children().filter_map(ElementRef::wrap);
    matches!(
        (children.next(), children.next()),
        (Some(only), None) if only.value().name() == "img"
    )
}

/// Linear `O(N)` detector for browser "Copy Image" HTML wrappers (for example
/// `<meta charset="utf-8"><img src="...">` or
/// `<html><body><!--StartFragment--><img src="data:image/png;base64,..."><!--EndFragment--></body></html>`).
///
/// Unlike [`is_single_img_in_body`]:
/// - Rejects any non-whitespace direct text node in the body so mixed prose such as
///   `caption<img src="a.png">` is preserved rather than discarded.
/// - Scans linearly without DOM tree construction, so oversized embedded `data:` image wrappers
///   (>512 KiB) are still recognized and suppressed when image recording is disabled.
pub fn is_image_only_html_wrapper(html: &str) -> bool {
    let bytes = html.strip_prefix('\u{FEFF}').unwrap_or(html).as_bytes();
    let len = bytes.len();
    let mut i = 0;
    let mut in_leading_head = true;
    let mut in_body = false;
    let mut saw_body_close = false;
    let mut img_count: usize = 0;

    while i < len {
        if bytes[i].is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if bytes[i] != b'<' {
            return false;
        }
        if bytes[i..].starts_with(b"<!--") {
            let Some(end) = find_bytes(bytes, i + 4, b"-->") else {
                return false;
            };
            i = end + 3;
            continue;
        }
        if in_leading_head
            && bytes[i..]
                .get(..9)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"<!doctype"))
        {
            let Some(end) = find_bytes(bytes, i + 9, b">") else {
                return false;
            };
            i = end + 1;
            continue;
        }
        let tag_start = i;
        let (next, name_lower, is_closing, self_closing) = match scan_tag(bytes, i + 1) {
            TagScan::Complete {
                next,
                name_lower,
                is_closing,
                self_closing,
            } => (next, name_lower, is_closing, self_closing),
            TagScan::NotATag | TagScan::Unclosed => return false,
        };
        i = next;

        if in_leading_head {
            if !is_closing && name_lower == "html" {
                continue;
            }
            if is_closing && name_lower == "head" {
                in_leading_head = false;
                continue;
            }
            if !is_closing && name_lower == "head" {
                if !self_closing {
                    i = skip_head_element(bytes, i);
                }
                in_leading_head = false;
                continue;
            }
            if !is_closing && is_head_metadata_element(&name_lower) {
                i = skip_head_element(bytes, tag_start);
                in_leading_head = false;
                continue;
            }
            if !is_closing && name_lower == "body" {
                in_leading_head = false;
                in_body = true;
                continue;
            }
            in_leading_head = false;
        }

        if is_closing {
            match name_lower.as_str() {
                "body" | "html" => {
                    in_body = false;
                    saw_body_close = true;
                }
                "img" if img_count == 1 && !saw_body_close => {}
                _ => return false,
            }
            continue;
        }

        if saw_body_close {
            return false;
        }

        match name_lower.as_str() {
            "body" if !in_body && img_count == 0 => {
                in_body = true;
            }
            "meta" => {}
            "img" => {
                img_count += 1;
                if img_count > 1 {
                    return false;
                }
            }
            _ => return false,
        }
    }

    img_count == 1
}
