//! Port of Kotlin `DefaultPasteItemReader` (with the `PasteItemReader` interface, which has no
//! other desktop implementation): the plain text, search text, and summary of a paste item.
//! `getPreviewHtml` and `getRaw` come with the UI.

use super::{ColorPasteItem, FilesPasteItem, PasteItem};
use crate::{html, rtf};

/// Plain text: markup parsed for HTML and RTF (empty when it does not parse), the value for
/// text, URLs, and colors, and the file names for files and images.
pub fn get_text(item: &PasteItem) -> String {
    match item {
        PasteItem::Html(item) => html::get_html_text(&item.html).unwrap_or_default(),
        PasteItem::Rtf(item) => rtf::get_text(&item.rtf).unwrap_or_default(),
        PasteItem::Text(item) => item.text.clone(),
        PasteItem::Url(item) => item.url.clone(),
        PasteItem::Color(item) => to_hex_string(item),
        PasteItem::Files(item) | PasteItem::Images(item) => file_names(item),
    }
}

/// The words the search index stores for the item, lowercased except for colors. `None` when
/// HTML or RTF does not parse.
pub fn get_search_content(item: &PasteItem) -> Option<String> {
    match item {
        PasteItem::Html(item) => html::get_html_text(&item.html).map(|t| t.to_lowercase()),
        PasteItem::Rtf(item) => rtf::get_text(&item.rtf).map(|t| t.to_lowercase()),
        PasteItem::Text(item) => Some(item.text.to_lowercase()),
        PasteItem::Url(item) => Some(item.url.to_lowercase()),
        PasteItem::Color(item) => Some(to_hex_string(item)),
        PasteItem::Files(item) | PasteItem::Images(item) => Some(
            item.file_info_tree_map
                .keys()
                .map(|name| name.to_lowercase())
                .collect::<Vec<_>>()
                .join(" "),
        ),
    }
}

pub fn get_summary(item: &PasteItem) -> String {
    get_text(item)
}

/// Content exactly as stored: HTML and RTF keep their source markup, all other types return
/// [`get_summary`] (Kotlin `PasteItemReader.getRaw`).
pub fn get_raw(item: &PasteItem) -> String {
    match item {
        PasteItem::Html(item) => item.html.clone(),
        PasteItem::Rtf(item) => item.rtf.clone(),
        _ => get_summary(item),
    }
}

/// Kotlin `PasteColor.toHexString`: `#RRGGBBAA`, uppercase.
pub fn to_hex_string(item: &ColorPasteItem) -> String {
    let [alpha, red, green, blue] = item.color.to_be_bytes();
    format!("#{red:02X}{green:02X}{blue:02X}{alpha:02X}")
}

fn file_names(item: &FilesPasteItem) -> String {
    item.relative_path_list
        .iter()
        .map(|path| {
            if item.base_path.is_some() {
                path.rsplit('/').next().unwrap_or(path)
            } else {
                path.rsplit(['/', '\\']).next().unwrap_or(path)
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paste::create;

    #[test]
    fn color_hex_puts_alpha_last() {
        let item = create::color(Vec::new(), 0x80FF_8000_u32 as i32, None);
        assert_eq!(to_hex_string(&item), "#FF800080");
    }

    #[test]
    fn text_search_content_is_lowercased() {
        let item = PasteItem::Text(create::text(Vec::new(), "Hello World".into(), None));
        assert_eq!(get_search_content(&item).as_deref(), Some("hello world"));
        assert_eq!(get_summary(&item), "Hello World");
        assert_eq!(get_raw(&item), "Hello World");
    }

    #[test]
    fn raw_preserves_html_and_rtf_markup() {
        let html = PasteItem::Html(create::html(
            Vec::new(),
            "<p>Hello <b>World</b></p>".into(),
            None,
        ));
        assert_eq!(get_raw(&html), "<p>Hello <b>World</b></p>");
        assert_eq!(get_summary(&html), "Hello World");

        let rtf = PasteItem::Rtf(create::rtf(Vec::new(), r"{\rtf1 Hello}".into(), None));
        assert_eq!(get_raw(&rtf), r"{\rtf1 Hello}");
    }

    #[test]
    fn file_summary_strips_both_posix_and_windows_path_prefixes() {
        let item = PasteItem::Files(create::files(
            Vec::new(),
            None,
            vec![
                "peer/2026-12-08/1/report.pdf".into(),
                r"peer\2026-12-08\2\说明.txt".into(),
            ],
            Default::default(),
            None,
        ));
        assert_eq!(get_summary(&item), "report.pdf, 说明.txt");
    }

    #[test]
    fn reference_file_summary_preserves_literal_backslashes_in_filenames() {
        let item = PasteItem::Files(create::files(
            Vec::new(),
            Some("/tmp/downloads".into()),
            vec![r"client\invoice.pdf".into(), r"vendor\invoice.pdf".into()],
            Default::default(),
            None,
        ));
        assert_eq!(
            get_summary(&item),
            r"client\invoice.pdf, vendor\invoice.pdf"
        );
    }
}
