//! Item constructors that derive `hash`/`size`/`count` (`CreatePasteItemHelper`).

use indexmap::IndexMap;

use super::item::primitive_content;
use super::{
    ColorPasteItem, ExtraInfo, FileInfoTree, FilesPasteItem, HtmlPasteItem, RtfPasteItem,
    TextPasteItem, UrlPasteItem, properties,
};
use crate::codec;
use crate::text::{cmp_utf16, kotlin_trim};

pub fn text(
    identifiers: Vec<String>,
    text: String,
    extra_info: Option<ExtraInfo>,
) -> TextPasteItem {
    TextPasteItem {
        identifiers,
        hash: codec::hash_str(&text),
        size: text.len() as i64,
        text,
        extra_info,
    }
}

pub fn html(
    identifiers: Vec<String>,
    html: String,
    extra_info: Option<ExtraInfo>,
) -> HtmlPasteItem {
    HtmlPasteItem {
        identifiers,
        hash: codec::hash_str(&html),
        size: html.len() as i64,
        html,
        extra_info,
    }
}

pub fn rtf(identifiers: Vec<String>, rtf: String, extra_info: Option<ExtraInfo>) -> RtfPasteItem {
    RtfPasteItem {
        identifiers,
        hash: codec::hash_str(&rtf),
        size: rtf.len() as i64,
        rtf,
        extra_info,
    }
}

/// The URL is trimmed (`normalizeUrl`); `size` also counts the UTF-8 bytes of a `title`.
pub fn url(identifiers: Vec<String>, url: &str, extra_info: Option<ExtraInfo>) -> UrlPasteItem {
    let url = normalize_url(url).to_owned();
    let title_size = extra_info
        .as_ref()
        .and_then(|e| e.get(properties::TITLE))
        .and_then(primitive_content)
        .map_or(0, |title| title.len() as i64);
    UrlPasteItem {
        identifiers,
        hash: codec::hash_str(&url),
        size: url.len() as i64 + title_size,
        url,
        extra_info,
    }
}

/// Surrounding whitespace breaks URL openers, so every stored/opened URL is trimmed.
pub fn normalize_url(url: &str) -> &str {
    kotlin_trim(url)
}

pub fn color(
    identifiers: Vec<String>,
    color: i32,
    extra_info: Option<ExtraInfo>,
) -> ColorPasteItem {
    ColorPasteItem {
        identifiers,
        hash: color.to_string(),
        size: 8,
        color,
        extra_info,
    }
}

/// Files or images item: hash covers child hashes in name order; count/size are summed.
pub fn files(
    identifiers: Vec<String>,
    base_path: Option<String>,
    relative_path_list: Vec<String>,
    file_info_tree_map: IndexMap<String, FileInfoTree>,
    extra_info: Option<ExtraInfo>,
) -> FilesPasteItem {
    let mut names: Vec<&String> = file_info_tree_map.keys().collect();
    names.sort_by(|a, b| cmp_utf16(a, b));
    let hashes: Vec<&str> = names
        .iter()
        .map(|n| file_info_tree_map[*n].hash())
        .collect();
    FilesPasteItem {
        identifiers,
        count: file_info_tree_map
            .values()
            .map(FileInfoTree::count)
            .fold(0i64, i64::saturating_add),
        hash: codec::hash_strings(&hashes),
        size: file_info_tree_map
            .values()
            .map(FileInfoTree::size)
            .fold(0i64, i64::saturating_add),
        base_path: base_path.filter(|path| !path.trim().is_empty()),
        file_info_tree_map,
        relative_path_list,
        extra_info,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn extra(value: serde_json::Value) -> Option<ExtraInfo> {
        value.as_object().cloned()
    }

    #[test]
    fn empty_text_hashes_to_empty_string() {
        let item = text(vec![], String::new(), None);
        assert_eq!(item.hash, "");
        assert_eq!(item.size, 0);
    }

    #[test]
    fn url_size_counts_title_utf8_bytes() {
        let item = url(vec![], "https://a.b", extra(json!({ "title": "标题😀" })));
        assert_eq!(item.size, 11 + 6 + 4);
    }

    #[test]
    fn url_size_ignores_null_title() {
        let item = url(vec![], "https://a.b", extra(json!({ "title": null })));
        assert_eq!(item.size, 11);
    }
}
