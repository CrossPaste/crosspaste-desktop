//! Linear HTML tag scanner, entity decoding, subtree/head skipping, and nesting-depth guard.

use super::{MAX_HTML_NESTING_DEPTH, MAX_HTML_PARSE_BYTES};

pub(super) fn is_void_element(name_lower: &str) -> bool {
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

pub(super) fn is_raw_text_skip_element(name_lower: &str) -> bool {
    matches!(
        name_lower,
        "script" | "style" | "iframe" | "noembed" | "noframes" | "xmp"
    )
}

fn is_raw_text_scan_element(name_lower: &str) -> bool {
    is_raw_text_skip_element(name_lower) || matches!(name_lower, "textarea" | "title")
}

pub(super) enum TagScan {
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
pub(super) fn scan_tag(bytes: &[u8], start: usize) -> TagScan {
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
pub(super) fn find_raw_text_close(bytes: &[u8], from: usize, tag_name_lower: &str) -> usize {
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

pub(super) fn find_bytes(haystack: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || from + needle.len() > haystack.len() {
        return None;
    }
    haystack[from..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|offset| from + offset)
}

pub(super) fn is_head_metadata_element(name_lower: &str) -> bool {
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

pub(super) fn closes_paragraph(name_lower: &str) -> bool {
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
pub(super) fn skip_omitted_subtree(bytes: &[u8], from: usize, tag_lower: &str) -> usize {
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
pub(super) fn skip_head_element(bytes: &[u8], from: usize) -> usize {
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

pub(super) fn append_decoded_text(out: &mut String, segment: &str) {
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
