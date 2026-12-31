//! Linear `O(N)` plain-text extraction fallbacks for oversized or deeply nested HTML.

use crate::text::kotlin_trim;

use super::scanner::{
    TagScan, append_decoded_text, closes_paragraph, find_bytes, find_raw_text_close,
    is_head_metadata_element, is_raw_text_skip_element, is_void_element, scan_tag,
    skip_head_element, skip_omitted_subtree,
};
#[cfg(doc)]
use super::{MAX_HTML_NESTING_DEPTH, MAX_HTML_PARSE_BYTES};

#[derive(Clone, Copy, PartialEq, Eq)]
enum PendingSep {
    None,
    Space,
    Newline,
}

fn is_rich_text_raw_omitted(name_lower: &str) -> bool {
    matches!(
        name_lower,
        "title" | "script" | "style" | "noscript" | "iframe" | "noembed" | "noframes" | "xmp"
    )
}

fn is_rich_text_container_omitted(name_lower: &str) -> bool {
    matches!(
        name_lower,
        "template" | "picture" | "svg" | "canvas" | "audio" | "video" | "object" | "map"
    )
}

fn is_rich_text_block_element(name_lower: &str) -> bool {
    matches!(
        name_lower,
        "address"
            | "article"
            | "aside"
            | "blockquote"
            | "dd"
            | "details"
            | "dialog"
            | "div"
            | "dl"
            | "dt"
            | "fieldset"
            | "figcaption"
            | "figure"
            | "footer"
            | "form"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "header"
            | "hgroup"
            | "hr"
            | "li"
            | "main"
            | "nav"
            | "ol"
            | "p"
            | "pre"
            | "section"
            | "summary"
            | "table"
            | "tbody"
            | "tfoot"
            | "thead"
            | "tr"
            | "ul"
    )
}

fn is_collapsible_html_ws(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\n' | '\r' | '\x0C')
}

fn flush_pending_sep(
    out: &mut String,
    pending_sep: &mut PendingSep,
    has_output: bool,
    has_line_content: bool,
) {
    match *pending_sep {
        PendingSep::Newline if has_output => out.push('\n'),
        PendingSep::Space if has_line_content => out.push(' '),
        _ => {}
    }
    *pending_sep = PendingSep::None;
}

fn strip_css_important(value: &str) -> &str {
    let trimmed = value.trim();
    if trimmed.len() >= 10
        && let Some(idx) = trimmed.rfind('!')
        && trimmed[idx + 1..].trim().eq_ignore_ascii_case("important")
    {
        return trimmed[..idx].trim_end();
    }
    trimmed
}

fn parse_white_space_pre_from_css(css: &str) -> Option<bool> {
    let mut decoded;
    let source = if css.contains('&') {
        decoded = String::with_capacity(css.len());
        append_decoded_text(&mut decoded, css);
        decoded.as_str()
    } else {
        css
    };
    let mut result = None;
    for part in source.split(';') {
        let Some((name, raw_val)) = part.split_once(':') else {
            continue;
        };
        if !name.trim().eq_ignore_ascii_case("white-space") {
            continue;
        }
        let val = strip_css_important(raw_val).trim();
        if val.eq_ignore_ascii_case("pre")
            || val.eq_ignore_ascii_case("pre-wrap")
            || val.eq_ignore_ascii_case("break-spaces")
        {
            result = Some(true);
        } else if val.eq_ignore_ascii_case("normal") || val.eq_ignore_ascii_case("nowrap") {
            result = Some(false);
        }
    }
    result
}

/// Scans an HTML start tag slice (`<tag ...>`) for an inline `style` attribute declaring CSS
/// `white-space`, returning `Some(true)` for preformatted modes (`pre`, `pre-wrap`, `break-spaces`),
/// `Some(false)` for collapsing modes (`normal`, `nowrap`), or `None` when absent.
fn extract_tag_white_space_pre(tag_slice: &str) -> Option<bool> {
    let bytes = tag_slice.as_bytes();
    let len = bytes.len();
    let mut i = 1; // skip '<'
    while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-' || bytes[i] == b':') {
        i += 1;
    }
    while i < len {
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= len || bytes[i] == b'>' || bytes[i] == b'/' {
            return None;
        }
        let name_start = i;
        while i < len && !bytes[i].is_ascii_whitespace() && !matches!(bytes[i], b'=' | b'>' | b'/')
        {
            i += 1;
        }
        let attr_name = &bytes[name_start..i];
        let is_style = attr_name.eq_ignore_ascii_case(b"style");
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= len || bytes[i] != b'=' {
            continue;
        }
        i += 1; // skip '='
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= len {
            return None;
        }
        let val_str = if bytes[i] == b'"' || bytes[i] == b'\'' {
            let quote = bytes[i];
            i += 1;
            let val_start = i;
            while i < len && bytes[i] != quote {
                i += 1;
            }
            let val = &tag_slice[val_start..i];
            if i < len {
                i += 1;
            }
            val
        } else {
            let val_start = i;
            while i < len && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                i += 1;
            }
            &tag_slice[val_start..i]
        };
        if is_style {
            return parse_white_space_pre_from_css(val_str);
        }
    }
    None
}

fn push_rich_fallback_text(
    out: &mut String,
    segment: &str,
    preformatted: bool,
    has_output: &mut bool,
    has_line_content: &mut bool,
    pending_sep: &mut PendingSep,
) {
    if segment.is_empty() {
        return;
    }
    let mut decoded = String::with_capacity(segment.len());
    append_decoded_text(&mut decoded, segment);
    if decoded.is_empty() {
        return;
    }

    if preformatted {
        flush_pending_sep(out, pending_sep, *has_output, *has_line_content);
        let normalized = decoded.replace("\r\n", "\n").replace('\r', "\n");
        out.push_str(&normalized);
        *has_output = true;
        *has_line_content = !normalized.ends_with('\n');
        return;
    }

    let mut run = String::new();
    for ch in decoded.chars() {
        if is_collapsible_html_ws(ch) {
            if !run.is_empty() {
                flush_pending_sep(out, pending_sep, *has_output, *has_line_content);
                out.push_str(&run);
                run.clear();
                *has_output = true;
                *has_line_content = true;
            }
            if *has_line_content && *pending_sep == PendingSep::None {
                *pending_sep = PendingSep::Space;
            }
        } else {
            run.push(ch);
        }
    }
    if !run.is_empty() {
        flush_pending_sep(out, pending_sep, *has_output, *has_line_content);
        out.push_str(&run);
        *has_output = true;
        *has_line_content = true;
    }
}

/// Linear `O(N)` plain-text extraction fallback for rich-text parsing when HTML exceeds
/// [`MAX_HTML_PARSE_BYTES`] or [`MAX_HTML_NESTING_DEPTH`].
///
/// - Skips comments, explicit and implicit `<head>` metadata (including nested `<template>`), and
///   omitted subtrees matching `crosspaste-ui-core::rich_text` (`<title>`, `<script>`, `<style>`,
///   `<noscript>`, `<template>`, `<svg>`, `<iframe>`, etc.).
/// - Coalesces nested block-element boundaries (`<div>`, `<p>`, `<li>`, headings, `<tr>`, etc.)
///   into a single newline and separates adjacent `<td>`/`<th>` cells with a space.
/// - Preserves `<pre>` whitespace, decodes basic HTML entities, keeps literal `<` prose (such as
///   `<3`), and never unescapes literal `\\n` sequences (preserving Windows paths like `C:\new`).
pub fn extract_rich_text_plain_fallback(html: &str) -> String {
    let bytes = html.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    let mut text_start = 0;
    let mut in_leading_head = true;
    let mut current_pre = false;
    let mut pre_stack: Vec<(String, bool)> = Vec::new();
    let mut has_output = false;
    let mut has_line_content = false;
    let mut pending_sep = PendingSep::None;
    let mut out = String::new();

    while i < len {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        if in_leading_head
            && bytes[text_start..i]
                .iter()
                .any(|b| !b.is_ascii_whitespace())
        {
            in_leading_head = false;
        }
        if bytes[i..].starts_with(b"<!--") {
            push_rich_fallback_text(
                &mut out,
                &html[text_start..i],
                current_pre,
                &mut has_output,
                &mut has_line_content,
                &mut pending_sep,
            );
            i = find_bytes(bytes, i + 4, b"-->")
                .map(|end| end + 3)
                .unwrap_or(len);
            text_start = i;
            continue;
        }
        if i + 1 < len && (bytes[i + 1] == b'!' || bytes[i + 1] == b'?') {
            push_rich_fallback_text(
                &mut out,
                &html[text_start..i],
                current_pre,
                &mut has_output,
                &mut has_line_content,
                &mut pending_sep,
            );
            i = find_bytes(bytes, i + 2, b">")
                .map(|end| end + 1)
                .unwrap_or(len);
            text_start = i;
            continue;
        }
        let tag_start = i;
        let (next, name_lower, is_closing, self_closing) = match scan_tag(bytes, i + 1) {
            TagScan::NotATag => {
                i += 1;
                continue;
            }
            TagScan::Unclosed => break,
            TagScan::Complete {
                next,
                name_lower,
                is_closing,
                self_closing,
            } => (next, name_lower, is_closing, self_closing),
        };
        push_rich_fallback_text(
            &mut out,
            &html[text_start..i],
            current_pre,
            &mut has_output,
            &mut has_line_content,
            &mut pending_sep,
        );
        i = next;
        if in_leading_head {
            if !is_closing && name_lower == "html" {
                text_start = i;
                continue;
            }
            if is_closing && name_lower == "head" {
                in_leading_head = false;
                text_start = i;
                continue;
            }
            if !is_closing && name_lower == "head" && !self_closing {
                i = skip_head_element(bytes, i);
                in_leading_head = false;
                text_start = i;
                continue;
            }
            if !is_closing && is_head_metadata_element(&name_lower) {
                i = skip_head_element(bytes, tag_start);
                in_leading_head = false;
                text_start = i;
                continue;
            }
            in_leading_head = false;
        }
        if !is_closing {
            if is_rich_text_raw_omitted(&name_lower) {
                if !self_closing {
                    i = find_raw_text_close(bytes, i, &name_lower);
                }
            } else if is_rich_text_container_omitted(&name_lower) {
                if !self_closing {
                    i = skip_omitted_subtree(bytes, i, &name_lower);
                }
            } else {
                if !pre_stack.is_empty() && closes_paragraph(&name_lower) {
                    let scan_start = pre_stack.len().saturating_sub(32);
                    let mut p_idx = None;
                    for idx in (scan_start..pre_stack.len()).rev() {
                        let entry_name = pre_stack[idx].0.as_str();
                        if entry_name == "p" {
                            p_idx = Some(idx);
                            break;
                        }
                        if is_rich_text_block_element(entry_name) {
                            break;
                        }
                    }
                    if let Some(idx) = p_idx {
                        let popped = pre_stack.drain(idx..).next();
                        if let Some((_, saved_pre)) = popped {
                            current_pre = saved_pre;
                        }
                    }
                }
                let tag_ws = extract_tag_white_space_pre(&html[tag_start..next]);
                if name_lower == "br" {
                    if has_line_content {
                        pending_sep = PendingSep::Newline;
                        has_line_content = false;
                    } else if has_output {
                        out.push('\n');
                        pending_sep = PendingSep::Newline;
                    }
                } else if name_lower == "pre" {
                    if has_output && !out.ends_with('\n') {
                        pending_sep = PendingSep::Newline;
                    }
                    has_line_content = false;
                    if !self_closing {
                        let next_pre = tag_ws.unwrap_or(true);
                        pre_stack.push((name_lower, current_pre));
                        current_pre = next_pre;
                        if bytes[i..].starts_with(b"\r\n") {
                            i += 2;
                        } else if matches!(bytes.get(i), Some(b'\n' | b'\r')) {
                            i += 1;
                        }
                    }
                } else {
                    if is_rich_text_block_element(&name_lower) {
                        if has_output && !out.ends_with('\n') {
                            pending_sep = PendingSep::Newline;
                        }
                        has_line_content = false;
                    } else if matches!(name_lower.as_str(), "td" | "th")
                        && has_line_content
                        && pending_sep == PendingSep::None
                    {
                        pending_sep = PendingSep::Space;
                    }
                    if !is_void_element(&name_lower) && !self_closing {
                        let next_pre = tag_ws.unwrap_or(current_pre);
                        if current_pre || next_pre {
                            pre_stack.push((name_lower, current_pre));
                            current_pre = next_pre;
                        }
                    }
                }
            }
        } else {
            if !pre_stack.is_empty() {
                let scan_start = pre_stack.len().saturating_sub(32);
                if let Some(idx) = (scan_start..pre_stack.len())
                    .rev()
                    .find(|&idx| pre_stack[idx].0 == name_lower)
                {
                    let popped = pre_stack.drain(idx..).next();
                    if let Some((_, saved_pre)) = popped {
                        current_pre = saved_pre;
                    }
                }
            }
            if name_lower == "pre" || is_rich_text_block_element(&name_lower) {
                if has_output && !out.ends_with('\n') {
                    pending_sep = PendingSep::Newline;
                }
                has_line_content = false;
            }
        }
        text_start = i;
    }
    push_rich_fallback_text(
        &mut out,
        &html[text_start..],
        current_pre,
        &mut has_output,
        &mut has_line_content,
        &mut pending_sep,
    );
    out
}

/// Linear `O(N)` plain-text extraction fallback for capture (`get_html_text` / `expand_noscript`)
/// on oversized or deeply nested HTML.
///
/// - `insert_line_breaks`: `true` for raw HTML, `false` for serialized body HTML that already
///   went through `insert_line_markers` and `\\n` -> `\n` replacement.
/// - `skip_head`: `true` for full documents so explicit and implicit `<head>` metadata (e.g.
///   `<title>`) is excluded from extracted body text.
/// - `unescape_backslash_n`: `true` only for `get_html_text`'s ksoup-parity fallback paths.
pub(super) fn extract_capture_plain_text_fallback(
    html: &str,
    insert_line_breaks: bool,
    skip_head: bool,
    unescape_backslash_n: bool,
) -> String {
    let bytes = html.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    let mut text_start = 0;
    let mut in_leading_head = skip_head;
    let mut out = String::new();

    while i < len {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        if in_leading_head
            && bytes[text_start..i]
                .iter()
                .any(|b| !b.is_ascii_whitespace())
        {
            in_leading_head = false;
        }
        if bytes[i..].starts_with(b"<!--") {
            append_decoded_text(&mut out, &html[text_start..i]);
            i = find_bytes(bytes, i + 4, b"-->")
                .map(|end| end + 3)
                .unwrap_or(len);
            text_start = i;
            continue;
        }
        if i + 1 < len && (bytes[i + 1] == b'!' || bytes[i + 1] == b'?') {
            append_decoded_text(&mut out, &html[text_start..i]);
            i = find_bytes(bytes, i + 2, b">")
                .map(|end| end + 1)
                .unwrap_or(len);
            text_start = i;
            continue;
        }
        let tag_start = i;
        let (next, name_lower, is_closing, self_closing) = match scan_tag(bytes, i + 1) {
            TagScan::NotATag => {
                i += 1;
                continue;
            }
            TagScan::Unclosed => break,
            TagScan::Complete {
                next,
                name_lower,
                is_closing,
                self_closing,
            } => (next, name_lower, is_closing, self_closing),
        };
        append_decoded_text(&mut out, &html[text_start..i]);
        i = next;
        if in_leading_head {
            if !is_closing && name_lower == "html" {
                text_start = i;
                continue;
            }
            if is_closing && name_lower == "head" {
                in_leading_head = false;
                text_start = i;
                continue;
            }
            if !is_closing && name_lower == "head" && !self_closing {
                i = skip_head_element(bytes, i);
                in_leading_head = false;
                text_start = i;
                continue;
            }
            if !is_closing && is_head_metadata_element(&name_lower) {
                i = skip_head_element(bytes, tag_start);
                in_leading_head = false;
                text_start = i;
                continue;
            }
            in_leading_head = false;
        }
        if !is_closing {
            if is_raw_text_skip_element(&name_lower) {
                if !self_closing {
                    i = find_raw_text_close(bytes, i, &name_lower);
                }
            } else if insert_line_breaks && matches!(name_lower.as_str(), "br" | "p") {
                out.push('\n');
            }
        }
        text_start = i;
    }
    append_decoded_text(&mut out, &html[text_start..]);
    if unescape_backslash_n {
        let normalized = out.replace("\\n", "\n");
        kotlin_trim(&normalized).to_owned()
    } else {
        kotlin_trim(&out).to_owned()
    }
}
