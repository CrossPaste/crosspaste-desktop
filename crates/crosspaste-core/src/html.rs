//! Ports of Kotlin `HtmlUtils.getHtmlText` (ksoup: the plain text of an HTML document, used for
//! summaries and the search index; checked against `kotlin_golden.json` `htmlTexts`) and the
//! capture helpers `first_img_src` (`DesktopImageTypePlugin.getImageNameFromHtml`) and
//! `is_single_img_in_body` (`RemoveHtmlImagePlugin.isSingleImgInBody`).
//!
//! The rest of `HtmlUtils` (preview truncation, rich-text sanitizing, charset meta) comes with
//! the UI.

use std::sync::OnceLock;

use ego_tree::{NodeId, NodeRef};
use html5ever::driver::{self, ParseOpts};
use html5ever::tendril::TendrilSink;
use html5ever::tokenizer::TokenizerOpts;
use html5ever::tree_builder::TreeBuilderOpts;
use html5ever::{QualName, local_name, ns};
use scraper::{ElementRef, Html, HtmlTreeSink, Node};

use crate::text::kotlin_trim;

/// Inputs larger than this use the linear fallback instead of html5ever DOM tree construction
/// (which is quadratic in nesting depth).
pub const MAX_HTML_PARSE_BYTES: usize = 512 * 1024;
/// Maximum estimated open-element nesting depth allowed for full DOM parsing.
pub const MAX_HTML_NESTING_DEPTH: usize = 512;
/// Maximum depth copied iteratively when expanding `<noscript>` body fragments.
const MAX_COPY_SUBTREE_DEPTH: usize = 512;

/// The `<body>` (or `<frameset>`) of a parsed document, as ksoup's `Document.body()` finds it.
fn body_of(document: &Html) -> Option<ElementRef<'_>> {
    document
        .root_element()
        .children()
        .filter_map(ElementRef::wrap)
        .find(|e| matches!(e.value().name(), "body" | "frameset"))
}

fn is_void_element(name_lower: &str) -> bool {
    matches!(
        name_lower,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

fn is_raw_text_skip_element(name_lower: &str) -> bool {
    matches!(
        name_lower,
        "script" | "style" | "iframe" | "noembed" | "noframes" | "xmp"
    )
}

fn is_raw_text_scan_element(name_lower: &str) -> bool {
    is_raw_text_skip_element(name_lower) || matches!(name_lower, "textarea" | "title")
}

enum TagScan {
    /// `<` was not followed by an ASCII-alphabetic tag name; treat `<` as literal text.
    NotATag,
    /// A tag name started, but no closing `>` exists before EOF.
    Unclosed,
    Complete {
        next: usize,
        name_lower: String,
        is_closing: bool,
        self_closing: bool,
    },
}

/// Scans a `<...>` tag starting right after `<` (at byte index `start`) while honoring quoted
/// attribute values. Requires tag names to start with an ASCII letter so prose such as `<3` is
/// never mistaken for markup.
fn scan_tag(bytes: &[u8], start: usize) -> TagScan {
    let len = bytes.len();
    if start >= len {
        return TagScan::NotATag;
    }
    let mut i = start;
    let is_closing = bytes[i] == b'/';
    if is_closing {
        i += 1;
    }
    let name_start = i;
    if i >= len || !bytes[i].is_ascii_alphabetic() {
        return TagScan::NotATag;
    }
    i += 1;
    while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-' || bytes[i] == b':') {
        i += 1;
    }
    let Ok(name_raw) = std::str::from_utf8(&bytes[name_start..i]) else {
        return TagScan::NotATag;
    };
    let name_lower = name_raw.to_ascii_lowercase();

    let mut quote: Option<u8> = None;
    let mut last_non_ws: u8 = 0;
    while i < len {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' | b'\'' => {
                quote = Some(b);
                last_non_ws = b;
            }
            b'>' => {
                let self_closing = !is_closing && last_non_ws == b'/';
                return TagScan::Complete {
                    next: i + 1,
                    name_lower,
                    is_closing,
                    self_closing,
                };
            }
            b if !b.is_ascii_whitespace() => {
                last_non_ws = b;
            }
            _ => {}
        }
        i += 1;
    }
    TagScan::Unclosed
}

/// Finds the byte index right after the matching `</tag_name>` (case-insensitive) starting from `from`.
fn find_raw_text_close(bytes: &[u8], from: usize, tag_name_lower: &str) -> usize {
    let len = bytes.len();
    let tag_bytes = tag_name_lower.as_bytes();
    let mut i = from;
    while i + 2 + tag_bytes.len() <= len {
        if bytes[i] == b'<' && bytes[i + 1] == b'/' {
            let candidate_start = i + 2;
            let candidate_end = candidate_start + tag_bytes.len();
            if bytes[candidate_start..candidate_end].eq_ignore_ascii_case(tag_bytes) {
                let mut j = candidate_end;
                while j < len && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < len && (bytes[j] == b'>' || bytes[j] == b'/') {
                    while j < len && bytes[j] != b'>' {
                        j += 1;
                    }
                    return (j + 1).min(len);
                }
            }
        }
        i += 1;
    }
    len
}

fn find_bytes(haystack: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || from + needle.len() > haystack.len() {
        return None;
    }
    haystack[from..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|offset| from + offset)
}

fn is_head_metadata_element(name_lower: &str) -> bool {
    matches!(
        name_lower,
        "base"
            | "basefont"
            | "bgsound"
            | "link"
            | "meta"
            | "noframes"
            | "noscript"
            | "script"
            | "style"
            | "template"
            | "title"
    )
}

/// HTML5 start tags that break out of foreign content (`<svg>` / `<math>`) back to the HTML
/// namespace (HTML Living Standard §13.2.6.4.22, treating `<font>` conservatively as a breakout
/// tag without inspecting attributes).
fn is_foreign_breakout_element(name_lower: &str) -> bool {
    matches!(
        name_lower,
        "b" | "big"
            | "blockquote"
            | "body"
            | "br"
            | "center"
            | "code"
            | "dd"
            | "div"
            | "dl"
            | "dt"
            | "em"
            | "embed"
            | "font"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "head"
            | "hr"
            | "i"
            | "img"
            | "li"
            | "listing"
            | "menu"
            | "meta"
            | "nobr"
            | "ol"
            | "p"
            | "pre"
            | "ruby"
            | "s"
            | "small"
            | "span"
            | "strong"
            | "sub"
            | "sup"
            | "table"
            | "tt"
            | "u"
            | "ul"
            | "var"
    )
}

fn is_foreign_html_integration_point(name_lower: &str) -> bool {
    matches!(
        name_lower,
        "foreignobject" | "desc" | "title" | "annotation-xml" | "mi" | "mo" | "mn" | "ms" | "mtext"
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OpenTag {
    ForeignRoot,
    ForeignChild,
    HtmlIntegrationPoint,
    ListContainer,
    ListItem,
    DescList,
    DescItem,
    Paragraph,
    Table,
    TableSection,
    TableRow,
    TableCell,
    Select,
    OptGroup,
    Option,
    /// Non-special inline tags plus `div`/`address` (HTML5 `<li>`/`<dd>`/`<p>` walk-through set).
    Transparent,
    /// Other special HTML elements (e.g. `<section>`, `<article>`, `<body>`, `<template>`) that
    /// bound implicit `<li>`/`<dd>` closure.
    Special,
}

fn classify_open_tag(name_lower: &str, in_foreign: bool) -> OpenTag {
    if matches!(name_lower, "svg" | "math") {
        return OpenTag::ForeignRoot;
    }
    if in_foreign {
        return if is_foreign_html_integration_point(name_lower) {
            OpenTag::HtmlIntegrationPoint
        } else {
            OpenTag::ForeignChild
        };
    }
    match name_lower {
        "ul" | "ol" | "menu" => OpenTag::ListContainer,
        "li" => OpenTag::ListItem,
        "dl" => OpenTag::DescList,
        "dt" | "dd" => OpenTag::DescItem,
        "p" => OpenTag::Paragraph,
        "table" => OpenTag::Table,
        "thead" | "tbody" | "tfoot" => OpenTag::TableSection,
        "tr" => OpenTag::TableRow,
        "td" | "th" => OpenTag::TableCell,
        "select" => OpenTag::Select,
        "optgroup" => OpenTag::OptGroup,
        "option" => OpenTag::Option,
        "a" | "abbr" | "address" | "b" | "bdi" | "bdo" | "big" | "cite" | "code" | "data"
        | "del" | "dfn" | "div" | "em" | "font" | "i" | "ins" | "kbd" | "label" | "mark"
        | "nobr" | "q" | "rb" | "rp" | "rt" | "rtc" | "ruby" | "s" | "samp" | "small" | "span"
        | "strike" | "strong" | "sub" | "sup" | "time" | "tt" | "u" | "var" => OpenTag::Transparent,
        _ => OpenTag::Special,
    }
}

fn closes_paragraph(name_lower: &str) -> bool {
    matches!(
        name_lower,
        "address"
            | "article"
            | "aside"
            | "blockquote"
            | "details"
            | "dialog"
            | "dd"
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
            | "main"
            | "menu"
            | "nav"
            | "ol"
            | "p"
            | "pre"
            | "section"
            | "summary"
            | "table"
            | "ul"
    )
}

#[derive(Default)]
struct NestingTracker {
    stack: Vec<OpenTag>,
    /// Tracks active foreign (`true`) vs HTML integration point (`false`) scopes.
    namespace_stack: Vec<bool>,
    open_integration_points: usize,
    open_lists: usize,
    open_li: usize,
    open_desc_lists: usize,
    open_dd_dt: usize,
    open_p: usize,
    open_tables: usize,
    open_table_sections: usize,
    open_table_rows: usize,
    open_table_cells: usize,
    open_selects: usize,
    open_optgroups: usize,
    open_options: usize,
}

impl NestingTracker {
    fn depth(&self) -> usize {
        self.stack.len()
    }

    fn in_foreign_content(&self) -> bool {
        self.namespace_stack.last().copied().unwrap_or(false)
    }

    fn adjust_count(&mut self, tag: OpenTag, add: bool) {
        let counter = match tag {
            OpenTag::HtmlIntegrationPoint => &mut self.open_integration_points,
            OpenTag::ListContainer => &mut self.open_lists,
            OpenTag::ListItem => &mut self.open_li,
            OpenTag::DescList => &mut self.open_desc_lists,
            OpenTag::DescItem => &mut self.open_dd_dt,
            OpenTag::Paragraph => &mut self.open_p,
            OpenTag::Table => &mut self.open_tables,
            OpenTag::TableSection => &mut self.open_table_sections,
            OpenTag::TableRow => &mut self.open_table_rows,
            OpenTag::TableCell => &mut self.open_table_cells,
            OpenTag::Select => &mut self.open_selects,
            OpenTag::OptGroup => &mut self.open_optgroups,
            OpenTag::Option => &mut self.open_options,
            OpenTag::ForeignRoot
            | OpenTag::ForeignChild
            | OpenTag::Transparent
            | OpenTag::Special => {
                return;
            }
        };
        if add {
            *counter += 1;
        } else {
            *counter = counter.saturating_sub(1);
        }
    }

    fn push(&mut self, tag: OpenTag) {
        match tag {
            OpenTag::ForeignRoot => self.namespace_stack.push(true),
            OpenTag::HtmlIntegrationPoint => self.namespace_stack.push(false),
            _ => {}
        }
        self.adjust_count(tag, true);
        self.stack.push(tag);
    }

    fn pop(&mut self) -> Option<OpenTag> {
        let tag = self.stack.pop()?;
        if matches!(tag, OpenTag::ForeignRoot | OpenTag::HtmlIntegrationPoint) {
            self.namespace_stack.pop();
        }
        self.adjust_count(tag, false);
        Some(tag)
    }

    fn pop_non_boundary(&mut self) {
        if !matches!(
            self.stack.last(),
            Some(OpenTag::ForeignRoot | OpenTag::HtmlIntegrationPoint)
        ) {
            self.pop();
        }
    }

    fn exit_foreign_scope(&mut self) {
        if self.in_foreign_content() {
            self.pop_through_if_found(OpenTag::ForeignRoot, |t| t == OpenTag::ForeignChild);
        }
    }

    fn pop_through_if_found(
        &mut self,
        target: OpenTag,
        can_cross: impl Fn(OpenTag) -> bool,
    ) -> bool {
        let mut found_idx = None;
        for (idx, &tag) in self.stack.iter().enumerate().rev() {
            if tag == target {
                found_idx = Some(idx);
                break;
            }
            if !can_cross(tag) {
                break;
            }
        }
        if let Some(idx) = found_idx {
            while self.stack.len() > idx {
                self.pop();
            }
            true
        } else {
            false
        }
    }

    fn close_tag(&mut self, name_lower: &str) {
        match name_lower {
            "svg" | "math" => {
                if self.in_foreign_content() {
                    self.pop_through_if_found(OpenTag::ForeignRoot, |t| t == OpenTag::ForeignChild);
                }
            }
            name if is_foreign_html_integration_point(name) => {
                if self.open_integration_points > 0 && !self.in_foreign_content() {
                    self.pop_through_if_found(OpenTag::HtmlIntegrationPoint, |t| {
                        t != OpenTag::ForeignRoot
                    });
                }
            }
            "ul" | "ol" | "menu" if self.open_lists > 0 => {
                if !self.pop_through_if_found(OpenTag::ListContainer, |t| {
                    matches!(
                        t,
                        OpenTag::ListItem | OpenTag::Paragraph | OpenTag::Transparent
                    )
                }) {
                    self.pop_non_boundary();
                }
            }
            "dl" if self.open_desc_lists > 0 => {
                if !self.pop_through_if_found(OpenTag::DescList, |t| {
                    matches!(
                        t,
                        OpenTag::DescItem | OpenTag::Paragraph | OpenTag::Transparent
                    )
                }) {
                    self.pop_non_boundary();
                }
            }
            "li" if self.open_li > 0 => {
                if !self.pop_through_if_found(OpenTag::ListItem, |t| {
                    matches!(t, OpenTag::Paragraph | OpenTag::Transparent)
                }) {
                    self.pop_non_boundary();
                }
            }
            "dt" | "dd" if self.open_dd_dt > 0 => {
                if !self.pop_through_if_found(OpenTag::DescItem, |t| {
                    matches!(t, OpenTag::Paragraph | OpenTag::Transparent)
                }) {
                    self.pop_non_boundary();
                }
            }
            "table" if self.open_tables > 0 => {
                if !self.pop_through_if_found(OpenTag::Table, |t| {
                    !matches!(t, OpenTag::ForeignRoot | OpenTag::HtmlIntegrationPoint)
                }) {
                    self.pop_non_boundary();
                }
            }
            "thead" | "tbody" | "tfoot" if self.open_table_sections > 0 => {
                if !self.pop_through_if_found(OpenTag::TableSection, |t| {
                    !matches!(
                        t,
                        OpenTag::Table | OpenTag::ForeignRoot | OpenTag::HtmlIntegrationPoint
                    )
                }) {
                    self.pop_non_boundary();
                }
            }
            "tr" if self.open_table_rows > 0 => {
                if !self.pop_through_if_found(OpenTag::TableRow, |t| {
                    !matches!(
                        t,
                        OpenTag::Table
                            | OpenTag::TableSection
                            | OpenTag::ForeignRoot
                            | OpenTag::HtmlIntegrationPoint
                    )
                }) {
                    self.pop_non_boundary();
                }
            }
            "td" | "th" if self.open_table_cells > 0 => {
                if !self.pop_through_if_found(OpenTag::TableCell, |t| {
                    !matches!(
                        t,
                        OpenTag::Table
                            | OpenTag::TableSection
                            | OpenTag::TableRow
                            | OpenTag::ForeignRoot
                            | OpenTag::HtmlIntegrationPoint
                    )
                }) {
                    self.pop_non_boundary();
                }
            }
            "select" if self.open_selects > 0 => {
                if !self.pop_through_if_found(OpenTag::Select, |t| {
                    matches!(
                        t,
                        OpenTag::Option | OpenTag::OptGroup | OpenTag::Transparent
                    )
                }) {
                    self.pop_non_boundary();
                }
            }
            _ => {
                self.pop_non_boundary();
            }
        }
    }

    fn apply_implicit_closure(&mut self, name_lower: &str) {
        if self.open_p > 0 && closes_paragraph(name_lower) {
            self.pop_through_if_found(OpenTag::Paragraph, |t| t == OpenTag::Transparent);
        }
        match name_lower {
            "li" if self.open_li > 0 => {
                self.pop_through_if_found(OpenTag::ListItem, |t| {
                    matches!(t, OpenTag::Transparent | OpenTag::Paragraph)
                });
            }
            "dt" | "dd" if self.open_dd_dt > 0 => {
                self.pop_through_if_found(OpenTag::DescItem, |t| {
                    matches!(t, OpenTag::Transparent | OpenTag::Paragraph)
                });
            }
            "td" | "th" if self.open_table_cells > 0 => {
                self.pop_through_if_found(OpenTag::TableCell, |t| {
                    !matches!(
                        t,
                        OpenTag::Table
                            | OpenTag::TableSection
                            | OpenTag::TableRow
                            | OpenTag::ForeignRoot
                            | OpenTag::HtmlIntegrationPoint
                    )
                });
            }
            "tr" if self.open_table_rows > 0 => {
                self.pop_through_if_found(OpenTag::TableRow, |t| {
                    !matches!(
                        t,
                        OpenTag::Table
                            | OpenTag::TableSection
                            | OpenTag::ForeignRoot
                            | OpenTag::HtmlIntegrationPoint
                    )
                });
            }
            "thead" | "tbody" | "tfoot" if self.open_table_sections > 0 => {
                self.pop_through_if_found(OpenTag::TableSection, |t| {
                    !matches!(
                        t,
                        OpenTag::Table | OpenTag::ForeignRoot | OpenTag::HtmlIntegrationPoint
                    )
                });
            }
            "option" if self.open_options > 0 => {
                if self.stack.last() == Some(&OpenTag::Option) {
                    self.pop();
                }
            }
            "optgroup" if self.open_optgroups > 0 || self.open_options > 0 => {
                if self.stack.last() == Some(&OpenTag::Option) {
                    self.pop();
                }
                if self.stack.last() == Some(&OpenTag::OptGroup) {
                    self.pop();
                }
            }
            _ => {}
        }
    }
}

/// Linear pre-check protecting against quadratic html5ever tree construction on oversized or
/// deeply nested HTML documents (including `<noscript>` contents that `expand_noscript` re-parses).
///
/// Uses a bounded open-element tracker to handle HTML5 implicit sibling closures (`<li>`, `<dt>`,
/// `<dd>`, `<p>`, table sections/rows/cells, `<option>`, `<optgroup>`) and `<svg>` / `<math>`
/// foreign-content rules so self-closing foreign roots (`<svg/>`, `<math/>`), self-closing SVG/MathML
/// children (`<path/>`, `<title/>`), and shallow unclosed sibling lists never falsely trigger
/// fallback, while non-void HTML tags like `<div/>` stay conservatively counted.
pub fn should_use_linear_fallback(html: &str) -> bool {
    if html.len() > MAX_HTML_PARSE_BYTES {
        return true;
    }
    let bytes = html.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    let mut tracker = NestingTracker::default();

    while i < len {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        if bytes[i..].starts_with(b"<!--") {
            i = find_bytes(bytes, i + 4, b"-->")
                .map(|end| end + 3)
                .unwrap_or(len);
            continue;
        }
        if i + 1 < len && (bytes[i + 1] == b'!' || bytes[i + 1] == b'?') {
            i = find_bytes(bytes, i + 2, b">")
                .map(|end| end + 1)
                .unwrap_or(len);
            continue;
        }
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
        i = next;
        if is_closing {
            tracker.close_tag(&name_lower);
            continue;
        }
        if tracker.in_foreign_content() {
            if is_foreign_breakout_element(&name_lower) {
                tracker.exit_foreign_scope();
            } else if self_closing {
                continue;
            }
        }
        if is_raw_text_scan_element(&name_lower)
            && !(tracker.in_foreign_content() && name_lower == "title")
        {
            i = find_raw_text_close(bytes, i, &name_lower);
            continue;
        }
        if is_void_element(&name_lower) {
            continue;
        }
        if self_closing && matches!(name_lower.as_str(), "svg" | "math") {
            continue;
        }
        if !tracker.in_foreign_content() {
            tracker.apply_implicit_closure(&name_lower);
        }
        let tag = classify_open_tag(&name_lower, tracker.in_foreign_content());
        tracker.push(tag);
        if tracker.depth() > MAX_HTML_NESTING_DEPTH {
            return true;
        }
    }
    false
}

/// Linearly skips the contents of an omitted container element (`<template>`, `<svg>`, `<picture>`,
/// etc.), tracking nested same-name open/close tags, comments, and raw-text elements. For `<svg>`,
/// exits right before any HTML5 breakout start tag.
fn skip_omitted_subtree(bytes: &[u8], from: usize, tag_lower: &str) -> usize {
    let len = bytes.len();
    let mut i = from;
    let mut nest_depth: usize = 1;
    let is_svg = tag_lower == "svg";
    let mut svg_integration_depth: usize = 0;
    while i < len {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        if bytes[i..].starts_with(b"<!--") {
            i = find_bytes(bytes, i + 4, b"-->")
                .map(|end| end + 3)
                .unwrap_or(len);
            continue;
        }
        if i + 1 < len && (bytes[i + 1] == b'!' || bytes[i + 1] == b'?') {
            i = find_bytes(bytes, i + 2, b">")
                .map(|end| end + 1)
                .unwrap_or(len);
            continue;
        }
        let tag_start = i;
        let (next, name_lower, is_closing, self_closing) = match scan_tag(bytes, i + 1) {
            TagScan::NotATag => {
                i += 1;
                continue;
            }
            TagScan::Unclosed => return len,
            TagScan::Complete {
                next,
                name_lower,
                is_closing,
                self_closing,
            } => (next, name_lower, is_closing, self_closing),
        };
        if is_svg
            && !is_closing
            && svg_integration_depth == 0
            && is_foreign_breakout_element(&name_lower)
        {
            return tag_start;
        }
        i = next;
        if is_closing {
            if is_svg
                && matches!(name_lower.as_str(), "foreignobject" | "desc")
                && svg_integration_depth > 0
            {
                svg_integration_depth -= 1;
                continue;
            }
            if name_lower == tag_lower && (!is_svg || svg_integration_depth == 0 || nest_depth > 1)
            {
                nest_depth -= 1;
                if nest_depth == 0 {
                    return i;
                }
            }
            continue;
        }
        if !self_closing && is_raw_text_scan_element(&name_lower) {
            i = find_raw_text_close(bytes, i, &name_lower);
            continue;
        }
        if is_svg && !self_closing && matches!(name_lower.as_str(), "foreignobject" | "desc") {
            svg_integration_depth += 1;
            continue;
        }
        if !self_closing && name_lower == tag_lower {
            nest_depth += 1;
        }
    }
    len
}

/// Skips an explicit or implicit `<head>` metadata block while honoring comments, metadata
/// elements (including nested `<template>` and `<script>` containing `"</head>"`), and HTML5
/// implicit `</head>` closure on the first non-metadata start tag or non-whitespace body text.
fn skip_head_element(bytes: &[u8], from: usize) -> usize {
    let len = bytes.len();
    let mut i = from;
    while i < len {
        if bytes[i] != b'<' {
            if bytes[i].is_ascii_whitespace() {
                i += 1;
                continue;
            }
            return i;
        }
        if bytes[i..].starts_with(b"<!--") {
            i = find_bytes(bytes, i + 4, b"-->")
                .map(|end| end + 3)
                .unwrap_or(len);
            continue;
        }
        if i + 1 < len && (bytes[i + 1] == b'!' || bytes[i + 1] == b'?') {
            i = find_bytes(bytes, i + 2, b">")
                .map(|end| end + 1)
                .unwrap_or(len);
            continue;
        }
        let tag_start = i;
        let (next, name_lower, is_closing, self_closing) = match scan_tag(bytes, i + 1) {
            TagScan::NotATag => return tag_start,
            TagScan::Unclosed => return len,
            TagScan::Complete {
                next,
                name_lower,
                is_closing,
                self_closing,
            } => (next, name_lower, is_closing, self_closing),
        };
        if is_closing {
            if name_lower == "head" {
                return next;
            }
            if matches!(name_lower.as_str(), "body" | "br" | "html") {
                return tag_start;
            }
            i = next;
            continue;
        }
        if !is_head_metadata_element(&name_lower) {
            return tag_start;
        }
        i = next;
        if !self_closing {
            if name_lower == "template" {
                i = skip_omitted_subtree(bytes, i, "template");
            } else if matches!(
                name_lower.as_str(),
                "noframes" | "noscript" | "script" | "style" | "title"
            ) {
                i = find_raw_text_close(bytes, i, &name_lower);
            }
        }
    }
    len
}

fn decode_basic_entity(entity: &str) -> Option<char> {
    if let Some(num) = entity
        .strip_prefix("#x")
        .or_else(|| entity.strip_prefix("#X"))
    {
        let code = u32::from_str_radix(num, 16).ok()?;
        return char::from_u32(code);
    }
    if let Some(num) = entity.strip_prefix('#') {
        let code = num.parse::<u32>().ok()?;
        return char::from_u32(code);
    }
    match entity {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "nbsp" => Some('\u{00A0}'),
        _ => None,
    }
}

fn append_decoded_text(out: &mut String, segment: &str) {
    let mut rest = segment;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after_amp = &rest[amp + 1..];
        let scan_limit = after_amp.len().min(13);
        if let Some(semi) = after_amp.as_bytes()[..scan_limit]
            .iter()
            .position(|&b| b == b';')
            && semi > 0
            && let Some(ch) = decode_basic_entity(&after_amp[..semi])
        {
            out.push(ch);
            rest = &after_amp[semi + 1..];
            continue;
        }
        out.push('&');
        rest = after_amp;
    }
    out.push_str(rest);
}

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
///   went through [`insert_line_markers`] and `\\n` -> `\n` replacement.
/// - `skip_head`: `true` for full documents so explicit and implicit `<head>` metadata (e.g.
///   `<title>`) is excluded from extracted body text.
/// - `unescape_backslash_n`: `true` only for `get_html_text`'s ksoup-parity fallback paths.
fn extract_capture_plain_text_fallback(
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

/// Kotlin's steps, in two parses:
///
/// 1. Parse the document, put a literal `\n` (backslash, n) text node before every `<br>` and
///    `<p>`, and serialize the `<body>` (or `<frameset>`, as ksoup's `body()` returns).
/// 2. Turn every backslash-n of that HTML into a line break, parse it again as a body fragment
///    (`Ksoup.clean`), keep the text nodes, and trim.
///
/// Both parses matter: the second one drops a line break right after `<pre>` again, so a
/// leading `<br>` or blank line in a `<pre>` disappears, as in Kotlin. A backslash-n typed in
/// the text becomes a line break too, but not one split across elements (`a\<b>n</b>`). Script
/// contents and the like are data, not text, and are dropped (see [`is_data_element`]).
///
/// Oversized or deeply nested inputs fall back to linear plain-text extraction so capture
/// workers never stall on quadratic html5ever tree construction or overflow the stack.
///
/// Kotlin returns `null` only when ksoup throws, which the HTML5 parser never does here, so
/// this always returns `Some`.
pub fn get_html_text(html: &str) -> Option<String> {
    if should_use_linear_fallback(html) {
        return Some(extract_capture_plain_text_fallback(html, true, true, true));
    }
    let mut document = driver::parse_document(
        HtmlTreeSink::new(Html::new_document()),
        ParseOpts {
            tokenizer: keep_bom(),
            ..Default::default()
        },
    )
    .one(html);
    let Some(body) = document.root_element().children().find(
        |node| matches!(node.value(), Node::Element(e) if matches!(e.name(), "body" | "frameset")),
    ) else {
        return Some(String::new());
    };
    let body = body.id();
    expand_noscript(&mut document, body);
    insert_line_markers(&mut document, body);
    let Some(body_node) = document.tree.get(body) else {
        return Some(String::new());
    };
    let Some(body_el) = ElementRef::wrap(body_node) else {
        return Some(String::new());
    };
    let body_html = body_el.inner_html().replace("\\n", "\n");
    if should_use_linear_fallback(&body_html) {
        return Some(extract_capture_plain_text_fallback(
            &body_html, false, false, false,
        ));
    }

    let fragment = parse_body_fragment(&body_html);
    let mut text = String::new();
    for node in fragment.root_element().descendants() {
        if let Node::Text(t) = node.value()
            && !node.ancestors().any(is_data_element)
        {
            text.push_str(t);
        }
    }
    Some(kotlin_trim(&text).to_owned())
}

/// ksoup parses `<noscript>` content in the head as raw text (dropped with the head) but in
/// the body as markup. html5ever, with scripting on as here, reads both as raw text, so the
/// body's raw `<noscript>` text is parsed again as markup in place.
fn expand_noscript(document: &mut Html, body: NodeId) {
    let Some(body_node) = document.tree.get(body) else {
        return;
    };
    let raw: Vec<(NodeId, NodeId, String)> = body_node
        .descendants()
        .filter_map(|node| {
            let Node::Text(text) = node.value() else {
                return None;
            };
            let parent = node.parent()?;
            matches!(parent.value(), Node::Element(e) if e.name.ns == ns!(html) && e.name() == "noscript")
                .then(|| (parent.id(), node.id(), text.to_string()))
        })
        .collect();
    for (noscript, text_node, raw_html) in raw {
        if let Some(mut node_mut) = document.tree.get_mut(text_node) {
            node_mut.detach();
        }
        if should_use_linear_fallback(&raw_html) {
            let fallback_text = extract_capture_plain_text_fallback(&raw_html, true, false, true);
            if !fallback_text.is_empty()
                && let Some(mut ns_mut) = document.tree.get_mut(noscript)
            {
                ns_mut.append(Node::Text(scraper::node::Text {
                    text: fallback_text.into(),
                }));
            }
            continue;
        }
        let markup = parse_body_fragment(&raw_html);
        let children: Vec<NodeId> = markup.root_element().children().map(|c| c.id()).collect();
        for child in children {
            copy_subtree(&markup, child, document, noscript);
        }
    }
}

/// Iteratively copies a DOM subtree up to [`MAX_COPY_SUBTREE_DEPTH`] levels deep so malformed
/// nested `<noscript>` fragments can never overflow the call stack.
fn copy_subtree(from: &Html, root: NodeId, to: &mut Html, target_parent: NodeId) {
    let mut stack: Vec<(NodeId, NodeId, usize)> = vec![(root, target_parent, 0)];
    while let Some((src_id, dst_parent, depth)) = stack.pop() {
        if depth > MAX_COPY_SUBTREE_DEPTH {
            continue;
        }
        let Some(source) = from.tree.get(src_id) else {
            continue;
        };
        let cloned_value = source.value().clone();
        let children: Vec<NodeId> = source.children().map(|c| c.id()).collect();
        let Some(mut parent_mut) = to.tree.get_mut(dst_parent) else {
            continue;
        };
        let copy_id = parent_mut.append(cloned_value).id();
        if depth < MAX_COPY_SUBTREE_DEPTH {
            for child_id in children.into_iter().rev() {
                stack.push((child_id, copy_id, depth + 1));
            }
        }
    }
}

/// Kotlin `select("br").before("\\n")`, then the same for `<p>`.
fn insert_line_markers(document: &mut Html, body: NodeId) {
    let Some(body_node) = document.tree.get(body) else {
        return;
    };
    let targets: Vec<NodeId> = body_node
        .descendants()
        .filter(|node| matches!(node.value(), Node::Element(e) if matches!(e.name(), "br" | "p")))
        .map(|node| node.id())
        .collect();
    for target in targets {
        if let Some(mut node_mut) = document.tree.get_mut(target) {
            node_mut.insert_before(Node::Text(scraper::node::Text { text: "\\n".into() }));
        }
    }
}

/// `Jsoup.parseBodyFragment`, with `<noscript>` read as markup as ksoup does in a body.
/// ksoup keeps a leading byte-order mark as text; html5ever drops it unless told not to.
fn keep_bom() -> TokenizerOpts {
    TokenizerOpts {
        discard_bom: false,
        ..Default::default()
    }
}

fn parse_body_fragment(html: &str) -> Html {
    let opts = ParseOpts {
        tokenizer: keep_bom(),
        tree_builder: TreeBuilderOpts {
            scripting_enabled: false,
            ..Default::default()
        },
    };
    driver::parse_fragment(
        HtmlTreeSink::new(Html::new_fragment()),
        opts,
        QualName::new(None, ns!(html), local_name!("body")),
        Vec::new(),
        false,
    )
    .one(html)
}

/// Whether ksoup holds the element's content as data, which `Safelist.none()` drops with the
/// whole subtree: HTML `script`, `style`, `iframe`, `noembed`, `noframes`, and `xmp`, and SVG
/// `script` (ksoup's `TagSet`). SVG and MathML `style` and MathML `script` hold text.
fn is_data_element(node: NodeRef<Node>) -> bool {
    let Node::Element(element) = node.value() else {
        return false;
    };
    let name = element.name();
    if element.name.ns == ns!(svg) {
        return name == "script";
    }
    is_html_like(node)
        && matches!(
            name,
            "script" | "style" | "iframe" | "noembed" | "noframes" | "xmp"
        )
}

/// An HTML element, or a MathML one inside `<annotation-xml encoding="text/html">` (or
/// `application/xhtml+xml`): an HTML integration point, where ksoup parses HTML but html5ever
/// keeps MathML elements.
fn is_html_like(node: NodeRef<Node>) -> bool {
    let Node::Element(element) = node.value() else {
        return false;
    };
    if element.name.ns == ns!(html) {
        return true;
    }
    if element.name.ns != ns!(mathml) {
        return false;
    }
    for ancestor in node.ancestors() {
        let Node::Element(a) = ancestor.value() else {
            continue;
        };
        if a.name.ns == ns!(html) {
            return false;
        }
        if a.name.ns == ns!(mathml)
            && a.name() == "annotation-xml"
            && a.attr("encoding").is_some_and(|e| {
                e.eq_ignore_ascii_case("text/html")
                    || e.eq_ignore_ascii_case("application/xhtml+xml")
            })
        {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ksoup keeps a leading byte-order mark as a text node before the first block (checked
    /// against Kotlin, `kotlin_pasteboard_golden.json` `html_bom`).
    #[test]
    fn a_leading_byte_order_mark_is_text() {
        assert_eq!(
            get_html_text("\u{FEFF}<p>bom</p>").as_deref(),
            Some("\u{FEFF}\nbom")
        );
    }

    #[test]
    fn keeps_text_and_breaks_lines_at_br_and_p() {
        assert_eq!(
            get_html_text("<p>a <b>b</b></p><p>c<br>d</p>").as_deref(),
            Some("a b\nc\nd")
        );
    }

    #[test]
    fn frameset_text_is_empty() {
        assert_eq!(
            get_html_text("<frameset><frame></frameset>").as_deref(),
            Some("")
        );
    }

    #[test]
    fn deeply_nested_divs_and_noscript_use_linear_fallback_without_overflow() {
        let nested_divs = format!(
            "{}hello nested{}",
            "<div>".repeat(2_000),
            "</div>".repeat(2_000)
        );
        assert_eq!(get_html_text(&nested_divs).as_deref(), Some("hello nested"));
        assert_eq!(first_img_src(&nested_divs), None);
        assert!(!is_single_img_in_body(&nested_divs));

        let nested_noscript = format!(
            "<body><noscript>{}inside noscript{}</noscript></body>",
            "<div>".repeat(2_000),
            "</div>".repeat(2_000)
        );
        assert_eq!(
            get_html_text(&nested_noscript).as_deref(),
            Some("inside noscript")
        );
    }

    #[test]
    fn oversized_html_fallback_strips_data_elements_breaks_lines_and_decodes_entities() {
        let filler = "a".repeat(MAX_HTML_PARSE_BYTES);
        let html = format!(
            "<p>{filler}</p><script>secret()</script><style>.x{{color:red}}</style>\
             <p>one &amp; two<br>three &lt;four&gt; &#65; &#x42;&nbsp;&quot;ok&quot;</p>"
        );
        let text = get_html_text(&html).expect("fallback text");
        assert!(text.contains(&filler));
        assert!(!text.contains("secret()"));
        assert!(!text.contains("color:red"));
        assert!(text.ends_with("one & two\nthree <four> A B\u{00A0}\"ok\""));
        assert_eq!(first_img_src(&html), None);
        assert!(!is_single_img_in_body(&html));
    }

    #[test]
    fn fallback_handles_self_closing_non_void_tags_prose_lt_head_and_serialized_newlines() {
        // Non-void `<div/>` inside `<noscript>` stays open in HTML5 parsing (even after `<svg/>`,
        // `<math/>`, or `<svg><title/></svg>`), so it must trigger the linear fallback instead of
        // truncating text.
        for prefix in ["", "<svg/>", "<math/>", "<svg><title/></svg>"] {
            let noscript_self_closing = format!(
                "<body><noscript>{prefix}{}Summary</noscript></body>",
                "<div/>".repeat(514)
            );
            assert_eq!(
                get_html_text(&noscript_self_closing).as_deref(),
                Some("Summary"),
                "prefix={prefix:?}"
            );
        }

        // Inline SVG with many sibling self-closing `<path/>` children must stay on the normal
        // DOM path so entities decode and `first_img_src` still finds images.
        let svg_chart = format!(
            "<svg>{}</svg><p>Chart &copy; 2026</p><img src=\"picture.png\">",
            "<path d=\"M0 0L1 1\"/>".repeat(520)
        );
        assert!(svg_chart.len() < MAX_HTML_PARSE_BYTES);
        assert_eq!(get_html_text(&svg_chart).as_deref(), Some("Chart © 2026"));
        assert_eq!(first_img_src(&svg_chart).as_deref(), Some("picture.png"));

        // Serialized body HTML exceeding 512 KiB after inserting line markers must not double
        // newlines during fallback extraction.
        let repeated_br = "row<br>".repeat(66_000);
        assert!(repeated_br.len() < MAX_HTML_PARSE_BYTES);
        let br_text = get_html_text(&repeated_br).expect("fallback br text");
        assert_eq!(br_text.matches('\n').count(), 65_999);

        // Literal `<3` in oversized HTML must be preserved as prose instead of parsed as a tag.
        let comment = format!("<!--{}-->", "x".repeat(MAX_HTML_PARSE_BYTES));
        let prose_lt = format!("{comment}<p>I <3 Rust</p><p>Next</p>");
        assert_eq!(get_html_text(&prose_lt).as_deref(), Some("I <3 Rust\nNext"));

        // Explicit `<head>` metadata (e.g. `<title>`) must be excluded on document fallback.
        let doc_with_head = format!(
            "<html><head><title>Report</title><script>var s=\"</head>\";</script></head><body>{comment}Summary</body></html>"
        );
        assert_eq!(get_html_text(&doc_with_head).as_deref(), Some("Summary"));

        // Implicit `</head>` closed by the first non-metadata element or body text must preserve
        // all following content.
        let implicit_head_paras = format!(
            "<html><head><title>Report</title>{}</html>",
            "<p>Summary</p>".repeat(40_000)
        );
        assert!(implicit_head_paras.len() > MAX_HTML_PARSE_BYTES);
        let implicit_text = get_html_text(&implicit_head_paras).expect("implicit head text");
        assert_eq!(implicit_text.matches("Summary").count(), 40_000);
        assert!(!implicit_text.contains("Report"));

        let implicit_head_text =
            format!("<html><head><title>Report</title><meta charset='utf-8'>Leading {comment}Body");
        assert_eq!(
            get_html_text(&implicit_head_text).as_deref(),
            Some("Leading Body")
        );
    }

    #[test]
    fn fallback_stays_linear_on_many_ampersands_and_unclosed_tags() {
        let amps = format!(
            "<!--{}-->{}",
            "x".repeat(MAX_HTML_PARSE_BYTES),
            "&".repeat(50_000)
        );
        let amps_text = get_html_text(&amps).expect("ampersand fallback");
        assert_eq!(amps_text.len(), 50_000);

        let unclosed = format!(
            "<!--{}-->hello {}",
            "x".repeat(MAX_HTML_PARSE_BYTES),
            "<div ".repeat(5_000)
        );
        let unclosed_text = get_html_text(&unclosed).expect("unclosed tag fallback");
        assert!(unclosed_text.starts_with("hello "));
    }

    #[test]
    fn shallow_siblings_and_self_closing_foreign_roots_do_not_trigger_fallback() {
        let unclosed_list = format!(
            "<ul>{}</ul><p>Styled</p><img src=\"a.png\">",
            "<li>row".repeat(520)
        );
        assert!(!should_use_linear_fallback(&unclosed_list));
        assert_eq!(first_img_src(&unclosed_list).as_deref(), Some("a.png"));

        let unclosed_paras = format!("{}<img src=\"p.png\">", "<p>row".repeat(520));
        assert!(!should_use_linear_fallback(&unclosed_paras));
        assert_eq!(first_img_src(&unclosed_paras).as_deref(), Some("p.png"));

        let unclosed_table = format!(
            "<table>{}</table><img src=\"t.png\">",
            "<tr><td>a<td>b".repeat(520)
        );
        assert!(!should_use_linear_fallback(&unclosed_table));
        assert_eq!(first_img_src(&unclosed_table).as_deref(), Some("t.png"));

        for foreign_root in ["<svg/>", "<math/>"] {
            let siblings = format!("{}<p>Text</p><img src=\"f.png\">", foreign_root.repeat(520));
            assert!(!should_use_linear_fallback(&siblings), "{foreign_root}");
            assert_eq!(first_img_src(&siblings).as_deref(), Some("f.png"));
        }

        // Genuine nested structures and non-void `<div/>` must still trigger fallback.
        assert!(should_use_linear_fallback(&"<ul><li>".repeat(300)));
        assert!(should_use_linear_fallback(&"<li><section>".repeat(300)));
        assert!(should_use_linear_fallback(&"<div/>".repeat(514)));
    }

    #[test]
    fn capture_fallback_skips_implicit_head_metadata_while_keeping_body_noscript() {
        let style_pad = format!("<style>/*{}*/</style>", "x".repeat(MAX_HTML_PARSE_BYTES));
        let doc_html = format!("<html><title>Report</title>{style_pad}<body>Summary</body></html>");
        assert_eq!(get_html_text(&doc_html).as_deref(), Some("Summary"));

        let fragment_html = format!("<title>Report</title>{style_pad}<p>Summary</p>");
        assert_eq!(get_html_text(&fragment_html).as_deref(), Some("Summary"));

        let body_noscript = format!(
            "<html><title>Report</title>{style_pad}<body><noscript>inside</noscript></body></html>"
        );
        assert_eq!(get_html_text(&body_noscript).as_deref(), Some("inside"));
    }

    #[test]
    fn svg_foreign_object_and_breakout_preserve_enclosing_depth() {
        let nested_fo = format!(
            "{}Deep text{}",
            "<div><svg><foreignObject><div></div></foreignObject></svg>".repeat(600),
            "</div>".repeat(600)
        );
        assert!(should_use_linear_fallback(&nested_fo));
        let wrapped_noscript = format!("<body><noscript>{nested_fo}</noscript></body>");
        assert_eq!(
            get_html_text(&wrapped_noscript).as_deref(),
            Some("Deep text")
        );

        let shallow_fo = format!(
            "{}<img src=\"fo.png\">",
            "<svg><foreignObject><div>a</div></foreignObject></svg>".repeat(520)
        );
        assert!(!should_use_linear_fallback(&shallow_fo));
        assert_eq!(first_img_src(&shallow_fo).as_deref(), Some("fo.png"));

        let breakout_stray_close = "<div><svg><div></svg>".repeat(600);
        assert!(should_use_linear_fallback(&breakout_stray_close));
    }
}

#[cfg(test)]
mod img_tests {
    use super::*;

    #[test]
    fn the_first_img_src() {
        assert_eq!(
            first_img_src("<p>x</p><img src=\"a/b.png\"><img src=\"c.png\">").as_deref(),
            Some("a/b.png")
        );
        assert_eq!(
            first_img_src(
                "<div><a href=\"x\"><IMG SRC='https://e.com/p.jpg?a=1&amp;b=2'></a></div>"
            )
            .as_deref(),
            Some("https://e.com/p.jpg?a=1&b=2")
        );
        assert_eq!(
            first_img_src("<img alt=x><img src=\"second.png\">").as_deref(),
            Some(""),
            "Kotlin checks only the first <img>, even when its src is missing"
        );
        assert_eq!(first_img_src("<img src=\"\">").as_deref(), Some(""));
        assert_eq!(first_img_src("<svg><image href=\"a.png\"/></svg>"), None);
        assert_eq!(first_img_src("<p>none</p>"), None);
        assert_eq!(first_img_src(""), None);
    }

    #[test]
    fn a_single_img_in_the_body() {
        assert!(is_single_img_in_body("<img src=\"a.png\">"));
        assert!(is_single_img_in_body(
            "<html><head><meta charset='utf-8'></head><body><!-- c --> text <IMG src=\"a.png\"> </body></html>"
        ));
        assert!(!is_single_img_in_body("<p><img src=\"a.png\"></p>"));
        assert!(!is_single_img_in_body("<img src=a><img src=b>"));
        assert!(!is_single_img_in_body("<img src=a><br>"));
        assert!(!is_single_img_in_body("<p>text</p>"));
        assert!(!is_single_img_in_body("<frameset><frame></frameset>"));
        assert!(!is_single_img_in_body(""));
    }

    #[test]
    fn image_only_html_wrapper_preserves_direct_text_and_detects_oversized_data_urls() {
        assert!(is_image_only_html_wrapper("<img src=\"a.png\">"));
        assert!(is_image_only_html_wrapper(
            "<meta charset='utf-8'><img src=\"https://example.com/a.png\" alt=\"a > b\"/>"
        ));
        assert!(is_image_only_html_wrapper(
            "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><style>img{}</style></head>\
             <body><!--StartFragment--><img src=\"https://example.com/a.png\"><!--EndFragment--></body></html>"
        ));
        assert!(is_image_only_html_wrapper(
            "<meta charset='utf-8'><style>img{max-width:100%}</style><img src=\"data:image/png;base64,AAAA\">"
        ));
        assert!(!is_image_only_html_wrapper(
            "<meta charset='utf-8'><style>img{}</style>caption<img src=\"a.png\">"
        ));

        // Oversized embedded data-URL single-image HTML (>512 KiB) must still be recognized.
        let large_data_img = format!(
            "<html><body><!--StartFragment--><img src=\"data:image/png;base64,{}\"><!--EndFragment--></body></html>",
            "A".repeat(MAX_HTML_PARSE_BYTES + 256 * 1024)
        );
        assert!(large_data_img.len() > MAX_HTML_PARSE_BYTES);
        assert!(is_image_only_html_wrapper(&large_data_img));

        // Direct text nodes or other elements around <img> are real HTML content, not wrappers.
        assert!(!is_image_only_html_wrapper("caption<img src=\"a.png\">"));
        assert!(!is_image_only_html_wrapper("<img src=\"a.png\">caption"));
        assert!(!is_image_only_html_wrapper(
            "<html><body><!-- c --> text <IMG src=\"a.png\"> </body></html>"
        ));
        assert!(!is_image_only_html_wrapper(
            "<p>caption</p><img src=\"a.png\">"
        ));
        assert!(!is_image_only_html_wrapper("<img src=a><img src=b>"));
        assert!(!is_image_only_html_wrapper("<img src=\"a.png\""));
        assert!(!is_image_only_html_wrapper(
            "<img src=\"a.png\"><!-- unclosed"
        ));
        assert!(!is_image_only_html_wrapper(""));
    }
}
