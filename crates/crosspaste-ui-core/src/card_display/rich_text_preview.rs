//! Rich-text preview digests, truncation dispatch, HTML preview parsing, and style merging.

use crosspaste_core::codec;

use crate::rich_text::{
    RichTextDocument, RichTextParagraph, RichTextRun, RichTextStyle, parse_html_to_rich_text,
};

use super::text_and_url::{CARD_RICH_TEXT_PREVIEW_MAX_CHARS, CARD_RICH_TEXT_PREVIEW_MAX_LINES};

// =============================================================================
// Rich Text Preview Truncation, Digests, HTML Preview, Style Merge & RTF Helpers
// =============================================================================

pub const RICH_TEXT_PREVIEW_MAX_LINES: u32 = CARD_RICH_TEXT_PREVIEW_MAX_LINES;
pub const RICH_TEXT_PREVIEW_MAX_CHARS: u32 = CARD_RICH_TEXT_PREVIEW_MAX_CHARS;

/// Computes a stable 64-bit uppercase hex digest of rich preview markup so equal-length edits
/// (e.g. `<b>Hello</b>` -> `<i>Hello</i>`) invalidate card body signatures and preview caches.
pub fn compute_rich_text_preview_digest(html: Option<&str>, rtf: Option<&str>) -> String {
    let html_str = html.unwrap_or("");
    let rtf_str = rtf.unwrap_or("");
    if html_str.is_empty() && rtf_str.is_empty() {
        return "0".to_owned();
    }
    let mut payload = Vec::with_capacity(html_str.len() + rtf_str.len() + 1);
    payload.extend_from_slice(html_str.as_bytes());
    payload.push(0);
    payload.extend_from_slice(rtf_str.as_bytes());
    let hex = codec::hash(&payload);
    hex[..16.min(hex.len())].to_ascii_uppercase()
}

/// Computes a stable rich-text preview cache key combining card ID, byte size, and content digest.
pub fn compute_rich_text_preview_cache_key(
    card_id: i64,
    size_bytes: i64,
    html: Option<&str>,
    rtf: Option<&str>,
) -> String {
    format!(
        "{card_id}-{size_bytes}-{}",
        compute_rich_text_preview_digest(html, rtf)
    )
}

/// Truncates a [`RichTextDocument`] to at most `max_lines` paragraphs and `max_chars` UTF-16 code
/// units (matching Windows/macOS preview budgets while never splitting a Unicode scalar / surrogate).
pub fn truncate_rich_text_for_preview(
    document: &RichTextDocument,
    max_lines: usize,
    max_chars: usize,
) -> RichTextDocument {
    let normalized = document.normalized();
    let mut paragraphs = Vec::with_capacity(normalized.paragraphs.len().min(max_lines));
    let mut remaining_chars = max_chars;

    for paragraph in normalized.paragraphs {
        if paragraphs.len() >= max_lines || remaining_chars == 0 {
            break;
        }
        let mut runs = Vec::with_capacity(paragraph.runs.len().min(remaining_chars));
        for run in paragraph.runs {
            if remaining_chars == 0 {
                break;
            }
            if run.text.is_empty() {
                continue;
            }
            let run_utf16_len: usize = run.text.chars().map(char::len_utf16).sum();
            if run_utf16_len <= remaining_chars {
                remaining_chars -= run_utf16_len;
                runs.push(run);
            } else {
                let mut byte_end = 0usize;
                let mut used_utf16 = 0usize;
                for (byte_idx, ch) in run.text.char_indices() {
                    let ch_len = ch.len_utf16();
                    if used_utf16 + ch_len > remaining_chars {
                        break;
                    }
                    used_utf16 += ch_len;
                    byte_end = byte_idx + ch.len_utf8();
                }
                if byte_end > 0 {
                    runs.push(RichTextRun::new(&run.text[..byte_end], run.style));
                }
                remaining_chars = 0;
                break;
            }
        }
        paragraphs.push(RichTextParagraph::new(runs));
        remaining_chars = remaining_chars.saturating_sub(1);
    }

    if paragraphs.is_empty() {
        RichTextDocument::default().normalized()
    } else {
        RichTextDocument { paragraphs }
    }
}

/// Parses HTML into a bounded preview [`RichTextDocument`], returning `None` for blank markup.
pub fn parse_html_preview(
    html: &str,
    max_lines: usize,
    max_chars: usize,
) -> Option<RichTextDocument> {
    if html.trim().is_empty() {
        return None;
    }
    let doc = parse_html_to_rich_text(html);
    let truncated = truncate_rich_text_for_preview(&doc, max_lines, max_chars);
    if truncated.plain_text().trim().is_empty() {
        None
    } else {
        Some(truncated)
    }
}

/// Merges a priority-ordered slice of [`RichTextStyle`] overlays (lowest priority first, highest
/// priority last) into a single [`RichTextStyle`].
pub fn merge_rich_text_styles(styles: &[RichTextStyle]) -> RichTextStyle {
    let mut out = RichTextStyle::default();
    for s in styles {
        if s.bold {
            out.bold = true;
        }
        if s.italic {
            out.italic = true;
        }
        if s.underline {
            out.underline = true;
        }
        if s.strikethrough {
            out.strikethrough = true;
        }
        if let Some(fg) = s.foreground_argb {
            out.foreground_argb = Some(fg);
        }
        if let Some(bg) = s.background_argb {
            out.background_argb = Some(bg);
        }
    }
    out
}

/// Reconstructs a normalized [`RichTextDocument`] from contiguous `(text, style)` segments.
pub fn rich_text_from_styled_segments<'a, I>(segments: I) -> RichTextDocument
where
    I: IntoIterator<Item = (&'a str, RichTextStyle)>,
{
    let runs = segments
        .into_iter()
        .filter(|(text, _)| !text.is_empty())
        .map(|(text, style)| RichTextRun::new(text, style))
        .collect();
    RichTextDocument {
        paragraphs: vec![RichTextParagraph::new(runs)],
    }
    .normalized()
}
