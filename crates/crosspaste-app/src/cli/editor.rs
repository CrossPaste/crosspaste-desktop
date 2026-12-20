//! In-place CAS content editor for text, HTML, RTF, URL, and color pastes
//! (1:1 port of Kotlin `PasteContentEditor.kt`).

use crosspaste_core::net::url_validity::is_valid_url;
use crosspaste_core::paste::properties;
use crosspaste_core::paste::search_content::create_search_content;
use crosspaste_core::paste::{PasteCollection, PasteData, PasteItem, UrlPasteItem, create, reader};
use crosspaste_storage::paste::{RawPasteSnapshot, SqlPasteDao};

/// Outcome of an in-place content update, matching Kotlin `PasteContentEditor.EditOutcome`.
#[derive(Debug, Clone, PartialEq)]
pub enum EditOutcome {
    Updated {
        new_item: Box<PasteItem>,
        url_changed: bool,
    },
    Conflict,
    NotEditable,
    InvalidContent {
        reason: String,
    },
}

/// Parses `#RRGGBB` or `#RRGGBBAA` (alpha last, matching `reader::to_hex_string`) into ARGB `i32`.
pub fn parse_color_hex(value: &str) -> Option<i32> {
    let trimmed = value.trim();
    let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if hex.len() != 6 && hex.len() != 8 {
        return None;
    }
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let red = u32::from_str_radix(&hex[0..2], 16).ok()?;
    let green = u32::from_str_radix(&hex[2..4], 16).ok()?;
    let blue = u32::from_str_radix(&hex[4..6], 16).ok()?;
    let alpha = if hex.len() == 8 {
        u32::from_str_radix(&hex[6..8], 16).ok()?
    } else {
        0xFF
    };
    Some(((alpha << 24) | (red << 16) | (green << 8) | blue) as i32)
}

/// Updates a paste's content in place with full old-value CAS against the raw stored JSON columns
/// captured in `snapshot`, preserving compatibility with legacy rows (e.g. string `extraInfo`).
pub fn update_content_raw(
    paste_dao: &SqlPasteDao,
    snapshot: &RawPasteSnapshot,
    new_content: &str,
    expected_hash: &str,
) -> Result<EditOutcome, crosspaste_storage::Error> {
    update_content_inner(
        paste_dao,
        &snapshot.paste,
        Some(snapshot),
        new_content,
        expected_hash,
    )
}

/// Updates a paste's content in place with full old-value CAS and companion flavor rebuilding.
pub fn update_content(
    paste_dao: &SqlPasteDao,
    paste_data: &PasteData,
    new_content: &str,
    expected_hash: &str,
) -> Result<EditOutcome, crosspaste_storage::Error> {
    update_content_inner(paste_dao, paste_data, None, new_content, expected_hash)
}

fn update_content_inner(
    paste_dao: &SqlPasteDao,
    paste_data: &PasteData,
    raw_snapshot: Option<&RawPasteSnapshot>,
    new_content: &str,
    expected_hash: &str,
) -> Result<EditOutcome, crosspaste_storage::Error> {
    let Some(main_item) = paste_data.paste_appear_item.as_ref() else {
        return Ok(EditOutcome::NotEditable);
    };
    let (new_main_item, url_changed) = match main_item {
        PasteItem::Text(item) => (
            PasteItem::Text(create::text(
                item.identifiers.clone(),
                new_content.to_owned(),
                item.extra_info.clone(),
            )),
            false,
        ),
        PasteItem::Html(item) => (
            PasteItem::Html(create::html(
                item.identifiers.clone(),
                new_content.to_owned(),
                item.extra_info.clone(),
            )),
            false,
        ),
        PasteItem::Rtf(item) => (
            PasteItem::Rtf(create::rtf(
                item.identifiers.clone(),
                new_content.to_owned(),
                item.extra_info.clone(),
            )),
            false,
        ),
        PasteItem::Url(item) => {
            if !is_valid_url(new_content) {
                return Ok(EditOutcome::InvalidContent {
                    reason: format!("'{new_content}' is not a valid URL."),
                });
            }
            let changed = item.url != new_content;
            (rebuild_url_item(item, new_content), changed)
        }
        PasteItem::Color(item) => {
            let Some(color) = parse_color_hex(new_content) else {
                return Ok(EditOutcome::InvalidContent {
                    reason: format!(
                        "Invalid color '{}'; expected #RRGGBB or #RRGGBBAA.",
                        new_content.trim()
                    ),
                });
            };
            (
                PasteItem::Color(create::color(
                    item.identifiers.clone(),
                    color,
                    item.extra_info.clone(),
                )),
                false,
            )
        }
        PasteItem::Files(_) | PasteItem::Images(_) => return Ok(EditOutcome::NotEditable),
    };

    let old_companions = &paste_data.paste_collection.paste_items;
    let derived_text = reader::get_text(&new_main_item);
    let new_companions: Vec<PasteItem> = old_companions
        .iter()
        .filter_map(|item| match item {
            PasteItem::Text(text_item) => (!derived_text.is_empty()).then(|| {
                PasteItem::Text(create::text(
                    text_item.identifiers.clone(),
                    derived_text.clone(),
                    text_item.extra_info.clone(),
                ))
            }),
            PasteItem::Html(_) | PasteItem::Rtf(_) | PasteItem::Url(_) | PasteItem::Color(_) => {
                None
            }
            PasteItem::Files(_) | PasteItem::Images(_) => Some(item.clone()),
        })
        .collect();

    let old_companions_size: i64 = old_companions.iter().map(PasteItem::size).sum();
    let new_companions_size: i64 = new_companions.iter().map(PasteItem::size).sum();
    let added_size =
        (new_main_item.size() - main_item.size()) + (new_companions_size - old_companions_size);

    let mut search_parts: Vec<String> = Vec::new();
    if let PasteItem::Url(url_item) = &new_main_item
        && let Some(title) = url_item.title()
        && !title.is_empty()
    {
        search_parts.push(title.to_owned());
    }
    if let Some(title) = new_main_item.user_edit_name() {
        let trimmed = title.trim();
        if !trimmed.is_empty() {
            search_parts.push(trimmed.to_owned());
        }
    }
    if let Some(body) = reader::get_search_content(&new_main_item) {
        search_parts.push(body);
    }
    let search_refs: Vec<&str> = search_parts.iter().map(String::as_str).collect();
    let search_content = create_search_content(paste_data.source.as_deref(), search_refs);

    let new_collection = PasteCollection {
        paste_items: new_companions,
    };
    let applied = match raw_snapshot {
        Some(snapshot) => paste_dao.update_paste_content_raw(
            snapshot,
            &new_main_item,
            &new_collection,
            &search_content,
            added_size,
            expected_hash,
        )?,
        None => paste_dao.update_paste_content(
            paste_data,
            &new_main_item,
            &new_collection,
            &search_content,
            added_size,
            expected_hash,
        )?,
    };

    if applied {
        Ok(EditOutcome::Updated {
            new_item: Box::new(new_main_item),
            url_changed,
        })
    } else {
        Ok(EditOutcome::Conflict)
    }
}

fn rebuild_url_item(url_item: &UrlPasteItem, new_url: &str) -> PasteItem {
    let extra_info = url_item.extra_info.as_ref().and_then(|info| {
        if new_url == url_item.url {
            Some(info.clone())
        } else {
            let filtered: serde_json::Map<String, serde_json::Value> = info
                .iter()
                .filter(|(k, _)| {
                    k.as_str() != properties::TITLE && k.as_str() != properties::MARKETING_PATH
                })
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            (!filtered.is_empty()).then_some(filtered)
        }
    });
    PasteItem::Url(create::url(
        url_item.identifiers.clone(),
        new_url,
        extra_info,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_color_hex_with_and_without_alpha() {
        assert_eq!(parse_color_hex("#FF8000"), Some(0xFFFF_8000_u32 as i32));
        assert_eq!(parse_color_hex("#FF800080"), Some(0x80FF_8000_u32 as i32));
        assert_eq!(parse_color_hex("  00ffaa  "), Some(0xFF00_FFAA_u32 as i32));
        assert_eq!(parse_color_hex("#FFF"), None);
        assert_eq!(parse_color_hex("#GGGGGG"), None);
    }
}
