//! Shared WebView-free rich-text intermediate representation (`RichTextDocument`) and HTML
//! converter for native desktop editors (`NSTextView`, WinUI `RichEditBox`, GTK `GtkTextView`).
//!
//! Documents are modeled as ordered paragraphs containing ordered styled text runs rather than
//! byte or UTF-16 offset ranges, avoiding UTF-8 / UTF-16 / scalar-index translation mismatches
//! across Rust, AppKit (`NSRange`), WinUI, and GTK.

use crosspaste_core::html::{
    MAX_HTML_PARSE_BYTES, extract_rich_text_plain_fallback, should_use_linear_fallback,
};
use crosspaste_core::paste::color_parser;
use ego_tree::iter::Children;
use html5ever::driver::{self, ParseOpts};
use html5ever::tendril::TendrilSink;
use html5ever::tree_builder::TreeBuilderOpts;
use scraper::{ElementRef, Html, HtmlTreeSink, Node};

/// Inline text styling applied to a [`RichTextRun`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct RichTextStyle {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strikethrough: bool,
    /// Optional foreground text color as `0xAARRGGBB`. `None` inherits the editor's default ink.
    pub foreground_argb: Option<i32>,
    /// Optional highlight/background color as `0xAARRGGBB`. `None` means transparent / unhighlighted.
    pub background_argb: Option<i32>,
}

impl RichTextStyle {
    pub fn is_plain(&self) -> bool {
        !self.bold
            && !self.italic
            && !self.underline
            && !self.strikethrough
            && self.foreground_argb.is_none()
            && self.background_argb.is_none()
    }
}

/// A contiguous run of text sharing one [`RichTextStyle`] within a [`RichTextParagraph`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RichTextRun {
    pub text: String,
    pub style: RichTextStyle,
}

impl RichTextRun {
    pub fn new(text: impl Into<String>, style: RichTextStyle) -> Self {
        Self {
            text: text.into(),
            style,
        }
    }

    pub fn plain(text: impl Into<String>) -> Self {
        Self::new(text, RichTextStyle::default())
    }
}

/// One paragraph (separated from adjacent paragraphs by a line break in native text controls).
///
/// An empty `runs` vector represents a blank line (`<p><br></p>` in serialized HTML).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RichTextParagraph {
    pub runs: Vec<RichTextRun>,
}

impl RichTextParagraph {
    pub fn new(runs: Vec<RichTextRun>) -> Self {
        Self { runs }
    }

    pub fn is_empty(&self) -> bool {
        self.runs.iter().all(|run| run.text.is_empty())
    }
}

/// Ordered-paragraph / ordered-run rich-text document shared across native editors.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RichTextDocument {
    pub paragraphs: Vec<RichTextParagraph>,
}

impl RichTextDocument {
    /// Returns a canonical representation:
    /// - Embedded `\r\n` / `\r` / `\n` inside runs are split into separate paragraphs.
    /// - Zero-length runs are removed.
    /// - Adjacent runs in the same paragraph with identical styles are coalesced.
    /// - Fully transparent colors (`alpha == 0`) are normalized to `None`.
    /// - At least one paragraph is always present (`vec![RichTextParagraph::default()]`).
    pub fn normalized(&self) -> Self {
        let mut out_paragraphs: Vec<RichTextParagraph> = Vec::new();

        for para in &self.paragraphs {
            let mut current_runs: Vec<RichTextRun> = Vec::new();

            for run in &para.runs {
                if run.text.is_empty() {
                    continue;
                }
                let style = normalize_style(run.style);
                let normalized_newlines = run.text.replace("\r\n", "\n").replace('\r', "\n");
                let mut segments = normalized_newlines.split('\n');
                if let Some(first) = segments.next() {
                    push_coalesced_run(&mut current_runs, first, style);
                }
                for next_seg in segments {
                    out_paragraphs.push(RichTextParagraph {
                        runs: std::mem::take(&mut current_runs),
                    });
                    push_coalesced_run(&mut current_runs, next_seg, style);
                }
            }

            out_paragraphs.push(RichTextParagraph { runs: current_runs });
        }

        if out_paragraphs.is_empty() {
            out_paragraphs.push(RichTextParagraph::default());
        }

        Self {
            paragraphs: out_paragraphs,
        }
    }

    /// Extracts plain text with `\n` between paragraphs.
    pub fn plain_text(&self) -> String {
        rich_text_to_plain_text(self)
    }
}

fn normalize_style(mut style: RichTextStyle) -> RichTextStyle {
    if style.foreground_argb.is_some_and(|c| argb_alpha(c) == 0) {
        style.foreground_argb = None;
    }
    if style.background_argb.is_some_and(|c| argb_alpha(c) == 0) {
        style.background_argb = None;
    }
    style
}

fn argb_alpha(argb: i32) -> u8 {
    ((argb as u32) >> 24) as u8
}

fn push_coalesced_run(runs: &mut Vec<RichTextRun>, text: &str, style: RichTextStyle) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = runs.last_mut()
        && last.style == style
    {
        last.text.push_str(text);
        return;
    }
    runs.push(RichTextRun {
        text: text.to_owned(),
        style,
    });
}

/// Elements whose entire subtree holds non-text metadata or embedded resources and is omitted
/// when loading HTML into the rich-text editor.
fn is_omitted_element(tag: &str) -> bool {
    matches!(
        tag,
        "head"
            | "title"
            | "meta"
            | "link"
            | "base"
            | "script"
            | "style"
            | "noscript"
            | "template"
            | "iframe"
            | "noembed"
            | "noframes"
            | "xmp"
            | "img"
            | "picture"
            | "source"
            | "track"
            | "svg"
            | "canvas"
            | "audio"
            | "video"
            | "object"
            | "embed"
            | "param"
            | "map"
            | "area"
            | "colgroup"
            | "col"
    )
}

/// Block-level HTML elements that delimit paragraphs in the flat rich-text editor.
fn is_block_element(tag: &str) -> bool {
    matches!(
        tag,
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

/// Block containers that are purely structural wrappers around other blocks (e.g. `<div>`,
/// `<section>`, `<ul>`). When empty they do not emit a blank paragraph by themselves unless they
/// contain an explicit `<br>` or text.
fn is_paragraph_container(tag: &str) -> bool {
    matches!(
        tag,
        "p" | "pre" | "li" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "blockquote" | "tr"
    )
}

/// Parses clipboard HTML into a normalized [`RichTextDocument`].
///
/// - Preserves paragraph breaks (`<p>`, `<div>`, headings, list items, `<pre>`) and `<br>` line breaks.
/// - Retains text inside unsupported inline/block tags while omitting non-text/resource subtrees
///   (`<script>`, `<style>`, `<img>`, `<svg>`, `<head>`, etc.).
/// - Maps semantic tags (`<b>`, `<strong>`, `<i>`, `<em>`, `<u>`, `<ins>`, `<s>`, `<strike>`,
///   `<del>`, `<font color>`) and inline CSS (`font-weight`, `font-style`, `text-decoration`,
///   `color`, `background-color`) onto [`RichTextStyle`].
/// - Ignores layout-only CSS properties such as `text-indent` safely without failing.
/// - Oversized or deeply nested inputs skip `html5ever` via [`should_use_linear_fallback`] and
///   return normalized plain-text paragraphs from [`extract_rich_text_plain_fallback`].
pub fn parse_html_to_rich_text(html: &str) -> RichTextDocument {
    if should_use_linear_fallback(html) {
        return rich_text_from_plain_text_fallback(html);
    }
    let opts = ParseOpts {
        tree_builder: TreeBuilderOpts {
            // Keep scripting enabled so `<noscript>` is treated consistently as raw omitted data.
            scripting_enabled: true,
            ..Default::default()
        },
        ..Default::default()
    };
    let document = driver::parse_document(HtmlTreeSink::new(Html::new_document()), opts).one(html);

    let root = document
        .root_element()
        .children()
        .filter_map(ElementRef::wrap)
        .find(|el| matches!(el.value().name(), "body" | "frameset"))
        .unwrap_or_else(|| document.root_element());

    let mut builder = DocBuilder::default();
    let initial_style = style_from_element(&root, RichTextStyle::default(), false);
    let initial_pre = element_is_preformatted(&root, false);
    builder.walk_children(root, initial_style, initial_pre);
    builder.finish()
}

fn rich_text_from_plain_text_fallback(html: &str) -> RichTextDocument {
    let text = extract_rich_text_plain_fallback(html);
    RichTextDocument {
        paragraphs: vec![RichTextParagraph::new(vec![RichTextRun::plain(text)])],
    }
    .normalized()
}

#[derive(Default)]
struct DocBuilder {
    paragraphs: Vec<RichTextParagraph>,
    current_runs: Vec<RichTextRun>,
    /// True once inline text/content has been appended to `current_runs` since the last break.
    has_inline_content: bool,
    /// True when the last emitted character in the current paragraph was collapsible ASCII space.
    pending_space: bool,
    /// Style to use if `pending_space` is later materialized before non-space text.
    pending_space_style: RichTextStyle,
    /// Tracks whether the previous token in the current block was a `<br>` (so `<p><br></p>` emits
    /// one blank line rather than two, while `<p>a<br><br>b</p>` keeps the intentional blank line).
    last_was_br: bool,
    /// True if the current paragraph received a trailing `<br>` inside an otherwise-empty block.
    current_block_placeholder_br: bool,
}

struct BlockExitState {
    is_paragraph_container: bool,
    has_no_children: bool,
    para_count_before: usize,
    had_br_placeholder: bool,
}

struct WalkFrame<'a> {
    children: Children<'a, Node>,
    style: RichTextStyle,
    preformatted: bool,
    block_exit: Option<BlockExitState>,
}

impl DocBuilder {
    /// Iteratively walks the DOM subtree using an explicit heap stack (`O(1)` call stack) so
    /// deeply nested HTML within [`should_use_linear_fallback`] limits cannot overflow small
    /// background-thread stacks (such as macOS GCD's 512 KiB worker queues).
    fn walk_children(
        &mut self,
        root: ElementRef<'_>,
        initial_style: RichTextStyle,
        initial_pre: bool,
    ) {
        let mut stack = vec![WalkFrame {
            children: root.children(),
            style: initial_style,
            preformatted: initial_pre,
            block_exit: None,
        }];

        while let Some(frame) = stack.last_mut() {
            let Some(child) = frame.children.next() else {
                let finished = stack.pop().expect("frame just peeked");
                if let Some(exit) = finished.block_exit {
                    if self.has_inline_content {
                        self.commit_paragraph();
                    } else if self.current_block_placeholder_br {
                        // `<p><br></p>` or `<div><br></div>` — represents exactly one blank paragraph.
                        self.paragraphs.push(RichTextParagraph::default());
                        self.current_block_placeholder_br = false;
                        self.last_was_br = false;
                    } else if exit.is_paragraph_container
                        && self.paragraphs.len() == exit.para_count_before
                        && exit.has_no_children
                    {
                        // Explicitly empty `<p></p>` preserves an empty paragraph.
                        self.paragraphs.push(RichTextParagraph::default());
                    } else {
                        self.current_block_placeholder_br = exit.had_br_placeholder;
                    }
                    self.pending_space = false;
                    self.last_was_br = false;
                }
                continue;
            };

            let inherited_style = frame.style;
            let inherited_pre = frame.preformatted;
            match child.value() {
                Node::Text(text) => {
                    self.push_text(text, inherited_style, inherited_pre);
                }
                Node::Element(_) => {
                    let Some(el) = ElementRef::wrap(child) else {
                        continue;
                    };
                    let tag = el.value().name();
                    if is_omitted_element(tag) {
                        continue;
                    }
                    if tag == "br" {
                        self.push_br();
                        continue;
                    }
                    if tag == "hr" {
                        self.flush_open_paragraph();
                        continue;
                    }

                    let next_style = style_from_element(&el, inherited_style, true);
                    let next_pre = element_is_preformatted(&el, inherited_pre);

                    if is_block_element(tag) {
                        self.flush_open_paragraph();
                        let para_count_before = self.paragraphs.len();
                        let had_br_placeholder = self.current_block_placeholder_br;
                        self.current_block_placeholder_br = false;
                        let has_no_children = el.children().next().is_none();
                        stack.push(WalkFrame {
                            children: el.children(),
                            style: next_style,
                            preformatted: next_pre,
                            block_exit: Some(BlockExitState {
                                is_paragraph_container: is_paragraph_container(tag),
                                has_no_children,
                                para_count_before,
                                had_br_placeholder,
                            }),
                        });
                    } else {
                        // Table cells separated by a space when adjacent in the same `<tr>`.
                        if matches!(tag, "td" | "th")
                            && self.has_inline_content
                            && !self.pending_space
                        {
                            self.pending_space = true;
                            self.pending_space_style = inherited_style;
                        }
                        stack.push(WalkFrame {
                            children: el.children(),
                            style: next_style,
                            preformatted: next_pre,
                            block_exit: None,
                        });
                    }
                }
                _ => {}
            }
        }
    }

    fn push_br(&mut self) {
        self.pending_space = false;
        if self.has_inline_content {
            self.commit_paragraph();
            self.last_was_br = true;
            self.current_block_placeholder_br = false;
        } else if self.last_was_br {
            // Second consecutive `<br>` (e.g. `a<br><br>b`) creates an explicit blank line.
            self.paragraphs.push(RichTextParagraph::default());
            self.current_block_placeholder_br = false;
        } else {
            // First `<br>` inside an otherwise empty block (e.g. `<p><br></p>`). Defer committing
            // until either more content/br follows or the block closes.
            self.current_block_placeholder_br = true;
            self.last_was_br = true;
        }
    }

    fn push_text(&mut self, raw: &str, style: RichTextStyle, preformatted: bool) {
        if raw.is_empty() {
            return;
        }

        if preformatted {
            let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
            let mut segments = normalized.split('\n');
            if let Some(first) = segments.next()
                && !first.is_empty()
            {
                self.materialize_pending_space();
                self.current_block_placeholder_br = false;
                self.last_was_br = false;
                push_coalesced_run(&mut self.current_runs, first, style);
                self.has_inline_content = true;
            }
            for seg in segments {
                if self.has_inline_content || self.current_block_placeholder_br {
                    self.commit_paragraph();
                } else {
                    self.paragraphs.push(RichTextParagraph::default());
                }
                self.current_block_placeholder_br = false;
                self.last_was_br = false;
                if !seg.is_empty() {
                    push_coalesced_run(&mut self.current_runs, seg, style);
                    self.has_inline_content = true;
                }
            }
            return;
        }

        let mut buf = String::with_capacity(raw.len());
        let mut saw_non_space = false;

        for ch in raw.chars() {
            if is_collapsible_html_whitespace(ch) {
                if self.has_inline_content || saw_non_space {
                    if !buf.is_empty() {
                        self.materialize_pending_space();
                        self.flush_placeholder_br_if_needed();
                        push_coalesced_run(&mut self.current_runs, &buf, style);
                        buf.clear();
                        self.has_inline_content = true;
                        self.last_was_br = false;
                    }
                    self.pending_space = true;
                    self.pending_space_style = style;
                }
            } else {
                if !saw_non_space {
                    self.materialize_pending_space();
                    self.flush_placeholder_br_if_needed();
                    saw_non_space = true;
                }
                buf.push(ch);
            }
        }

        if !buf.is_empty() {
            self.materialize_pending_space();
            self.flush_placeholder_br_if_needed();
            push_coalesced_run(&mut self.current_runs, &buf, style);
            self.has_inline_content = true;
            self.last_was_br = false;
        }
    }

    fn flush_placeholder_br_if_needed(&mut self) {
        if self.current_block_placeholder_br {
            // E.g. `<div><br>text</div>` — the leading `<br>` produced a blank paragraph before `text`.
            self.paragraphs.push(RichTextParagraph::default());
            self.current_block_placeholder_br = false;
        }
    }

    fn materialize_pending_space(&mut self) {
        if self.pending_space {
            self.pending_space = false;
            if self.has_inline_content {
                push_coalesced_run(&mut self.current_runs, " ", self.pending_space_style);
            }
        }
    }

    fn flush_open_paragraph(&mut self) {
        self.pending_space = false;
        if self.has_inline_content {
            self.commit_paragraph();
        } else if self.current_block_placeholder_br {
            self.paragraphs.push(RichTextParagraph::default());
            self.current_block_placeholder_br = false;
        }
        self.last_was_br = false;
    }

    fn commit_paragraph(&mut self) {
        self.pending_space = false;
        self.has_inline_content = false;
        self.paragraphs.push(RichTextParagraph {
            runs: std::mem::take(&mut self.current_runs),
        });
    }

    fn finish(mut self) -> RichTextDocument {
        self.flush_open_paragraph();
        RichTextDocument {
            paragraphs: self.paragraphs,
        }
        .normalized()
    }
}

/// ASCII whitespace collapsed by HTML normal flow (`\u{00A0}` non-breaking space is preserved).
fn is_collapsible_html_whitespace(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\n' | '\r' | '\x0C')
}

fn element_is_preformatted(el: &ElementRef<'_>, inherited: bool) -> bool {
    let mut pre = inherited || el.value().name() == "pre";
    if let Some(style) = el.value().attr("style") {
        for (prop, val) in parse_inline_css_declarations(style) {
            if prop == "white-space" {
                match val.to_ascii_lowercase().as_str() {
                    "pre" | "pre-wrap" | "break-spaces" => pre = true,
                    "normal" | "nowrap" => pre = false,
                    _ => {}
                }
            }
        }
    }
    pre
}

fn style_from_element(
    el: &ElementRef<'_>,
    inherited: RichTextStyle,
    apply_tag_defaults: bool,
) -> RichTextStyle {
    let mut style = inherited;
    let tag = el.value().name();

    if apply_tag_defaults {
        match tag {
            "b" | "strong" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "th" => {
                style.bold = true;
            }
            "i" | "em" | "cite" | "var" | "dfn" => {
                style.italic = true;
            }
            "u" | "ins" => {
                style.underline = true;
            }
            "s" | "strike" | "del" => {
                style.strikethrough = true;
            }
            "font" => {
                if let Some(color_attr) = el.value().attr("color")
                    && let Some(argb) = parse_non_transparent_color(color_attr)
                {
                    style.foreground_argb = Some(argb);
                }
            }
            _ => {}
        }
    }

    if let Some(inline_style) = el.value().attr("style") {
        apply_inline_css(inline_style, &mut style, tag != "body" && tag != "html");
    }

    normalize_style(style)
}

fn apply_inline_css(css: &str, style: &mut RichTextStyle, allow_background: bool) {
    for (prop, value) in parse_inline_css_declarations(css) {
        match prop.as_str() {
            "font-weight" => {
                let lower = value.to_ascii_lowercase();
                if lower == "bold" || lower == "bolder" {
                    style.bold = true;
                } else if lower == "normal" || lower == "lighter" {
                    style.bold = false;
                } else if let Ok(weight) = lower.parse::<u32>() {
                    style.bold = weight >= 600;
                }
            }
            "font-style" => {
                let lower = value.to_ascii_lowercase();
                if lower.starts_with("italic") || lower.starts_with("oblique") {
                    style.italic = true;
                } else if lower == "normal" {
                    style.italic = false;
                }
            }
            "text-decoration" | "text-decoration-line" => {
                let lower = value.to_ascii_lowercase();
                let tokens: Vec<&str> = lower.split_whitespace().collect();
                if tokens.contains(&"none") {
                    style.underline = false;
                    style.strikethrough = false;
                } else {
                    if tokens.contains(&"underline") {
                        style.underline = true;
                    }
                    if tokens.contains(&"line-through") {
                        style.strikethrough = true;
                    }
                }
            }
            "color" => {
                let lower = value.to_ascii_lowercase();
                if lower == "inherit" || lower == "initial" || lower == "unset" {
                    style.foreground_argb = None;
                } else if let Some(argb) = parse_non_transparent_color(&value) {
                    style.foreground_argb = Some(argb);
                }
            }
            "background-color" if allow_background => {
                let lower = value.to_ascii_lowercase();
                if lower == "transparent"
                    || lower == "none"
                    || lower == "inherit"
                    || lower == "initial"
                {
                    style.background_argb = None;
                } else if let Some(argb) = parse_non_transparent_color(&value) {
                    style.background_argb = Some(argb);
                }
            }
            "background" if allow_background => {
                let lower = value.to_ascii_lowercase();
                if lower == "transparent" || lower == "none" {
                    style.background_argb = None;
                } else if !lower.contains("url(")
                    && !lower.contains("gradient(")
                    && let Some(argb) = parse_non_transparent_color(&value)
                {
                    style.background_argb = Some(argb);
                }
            }
            // Deliberately ignore layout-only properties like `text-indent`, `margin`, `padding`,
            // `font-size`, etc.
            _ => {}
        }
    }
}

fn parse_non_transparent_color(raw: &str) -> Option<i32> {
    let argb = color_parser::to_color(raw.trim())?;
    (argb_alpha(argb) > 0).then_some(argb)
}

fn parse_inline_css_declarations(css: &str) -> Vec<(String, String)> {
    let mut result = Vec::new();
    for part in css.split(';') {
        let Some((name, raw_val)) = part.split_once(':') else {
            continue;
        };
        let prop = name.trim().to_ascii_lowercase();
        if prop.is_empty() {
            continue;
        }
        let val = strip_important(raw_val).trim().to_owned();
        if !val.is_empty() {
            result.push((prop, val));
        }
    }
    result
}

fn strip_important(value: &str) -> &str {
    let trimmed = value.trim();
    if trimmed.len() >= 10
        && let Some(idx) = trimmed.rfind('!')
        && trimmed[idx + 1..].trim().eq_ignore_ascii_case("important")
    {
        return trimmed[..idx].trim_end();
    }
    trimmed
}

/// Returns `true` when a paragraph contains leading/trailing spaces, consecutive spaces, or tabs
/// that normal HTML whitespace collapsing would lose unless emitted with `white-space: pre-wrap`.
fn paragraph_needs_pre_wrap(paragraph: &RichTextParagraph) -> bool {
    let mut prev_space = false;
    let mut saw_any = false;
    let mut ends_with_space = false;

    for run in &paragraph.runs {
        for ch in run.text.chars() {
            if ch == '\t' {
                return true;
            }
            let is_space = ch == ' ';
            if !saw_any && is_space {
                return true;
            }
            if prev_space && is_space {
                return true;
            }
            prev_space = is_space;
            ends_with_space = is_space;
            saw_any = true;
        }
    }

    ends_with_space
}

/// Kotlin `HtmlUtils.PREVIEW_MAX_LINES`: maximum estimated visual lines kept in an HTML card preview.
pub const PREVIEW_MAX_LINES: usize = 20;
/// Kotlin `HtmlUtils.PREVIEW_CHARS_PER_LINE`: estimated characters per visual line for preview truncation.
pub const PREVIEW_CHARS_PER_LINE: usize = 80;
/// Upper byte bound for parsing large clipboard HTML during history snapshot generation.
pub const MAX_HTML_PREVIEW_PARSE_BYTES: usize = MAX_HTML_PARSE_BYTES;

/// Truncates a [`RichTextDocument`] to fit within `max_lines` estimated visual lines at
/// `chars_per_line` characters per line, mirroring Kotlin `HtmlUtils.truncateForPreview`.
pub fn truncate_rich_text_for_preview(
    doc: &RichTextDocument,
    max_lines: usize,
    chars_per_line: usize,
) -> RichTextDocument {
    let chars_per_line = chars_per_line.max(1);
    if max_lines == 0 {
        return RichTextDocument::default().normalized();
    }

    let normalized = doc.normalized();
    let mut out_paragraphs: Vec<RichTextParagraph> = Vec::new();
    let mut used_lines = 0usize;

    for para in &normalized.paragraphs {
        if used_lines >= max_lines {
            break;
        }
        let remaining_lines = max_lines - used_lines;
        let para_chars: usize = para.runs.iter().map(|r| r.text.chars().count()).sum();
        if para_chars == 0 {
            out_paragraphs.push(RichTextParagraph::default());
            used_lines += 1;
            continue;
        }

        let estimated_lines = para_chars.div_ceil(chars_per_line).max(1);
        if estimated_lines <= remaining_lines {
            out_paragraphs.push(para.clone());
            used_lines += estimated_lines;
        } else {
            let mut char_budget = remaining_lines.saturating_mul(chars_per_line);
            let mut truncated_runs = Vec::new();
            for run in &para.runs {
                if char_budget == 0 {
                    break;
                }
                let run_len = run.text.chars().count();
                if run_len <= char_budget {
                    truncated_runs.push(run.clone());
                    char_budget -= run_len;
                } else {
                    let prefix: String = run.text.chars().take(char_budget).collect();
                    if !prefix.is_empty() {
                        truncated_runs.push(RichTextRun::new(prefix, run.style));
                    }
                    char_budget = 0;
                }
            }
            out_paragraphs.push(RichTextParagraph {
                runs: truncated_runs,
            });
            break;
        }
    }

    RichTextDocument {
        paragraphs: out_paragraphs,
    }
    .normalized()
}

/// Produces a compact HTML preview string bounded to `max_output_bytes` (matching Kotlin
/// `HtmlUtils.truncateForPreview`), allowing HTML payloads larger than `16 KiB` (such as styled
/// browser or IDE selections) to keep rich-text card previews instead of degrading to plain text.
///
/// Always checks [`should_use_linear_fallback`] before returning short HTML verbatim so small
/// deeply nested payloads (e.g., 6.7 KiB with 600 nested `<div>`s) never bypass depth protection.
pub fn truncate_html_for_preview(html: &str, max_output_bytes: usize) -> Option<String> {
    if html.is_empty() || max_output_bytes == 0 || should_use_linear_fallback(html) {
        return None;
    }
    if html.len() <= max_output_bytes {
        return Some(html.to_owned());
    }

    let doc = parse_html_to_rich_text(html);
    for (lines, chars_per_line) in [
        (PREVIEW_MAX_LINES, PREVIEW_CHARS_PER_LINE),
        (10, PREVIEW_CHARS_PER_LINE),
        (5, 60),
    ] {
        let truncated = truncate_rich_text_for_preview(&doc, lines, chars_per_line);
        if truncated.plain_text().trim().is_empty() {
            return None;
        }
        let serialized = rich_text_to_html(&truncated);
        if serialized.len() <= max_output_bytes {
            return Some(serialized);
        }
    }
    None
}

/// Serializes a [`RichTextDocument`] into clean, escaped HTML (`<p>...</p>` per paragraph).
///
/// Escapes literal `<`, `>`, and `&` in run text so markup-like text round-trips literally without
/// ever executing or injecting HTML elements. Paragraphs with significant whitespace (leading,
/// trailing, consecutive spaces, or tabs) emit `style="white-space: pre-wrap;"` so code
/// indentation survives save/reload round trips.
pub fn rich_text_to_html(doc: &RichTextDocument) -> String {
    let normalized = doc.normalized();
    let mut out = String::new();

    for paragraph in &normalized.paragraphs {
        if paragraph_needs_pre_wrap(paragraph) {
            out.push_str("<p style=\"white-space: pre-wrap;\">");
        } else {
            out.push_str("<p>");
        }
        if paragraph.is_empty() {
            out.push_str("<br>");
        } else {
            for run in &paragraph.runs {
                if run.text.is_empty() {
                    continue;
                }
                write_styled_run(&mut out, &run.text, run.style);
            }
        }
        out.push_str("</p>");
    }

    out
}

fn write_styled_run(out: &mut String, text: &str, style: RichTextStyle) {
    let has_span = style.foreground_argb.is_some() || style.background_argb.is_some();
    if has_span {
        out.push_str("<span style=\"");
        let mut need_sep = false;
        if let Some(fg) = style.foreground_argb {
            out.push_str("color: ");
            write_css_color(out, fg);
            out.push(';');
            need_sep = true;
        }
        if let Some(bg) = style.background_argb {
            if need_sep {
                out.push(' ');
            }
            out.push_str("background-color: ");
            write_css_color(out, bg);
            out.push(';');
        }
        out.push_str("\">");
    }
    if style.bold {
        out.push_str("<b>");
    }
    if style.italic {
        out.push_str("<i>");
    }
    if style.underline {
        out.push_str("<u>");
    }
    if style.strikethrough {
        out.push_str("<s>");
    }

    escape_html_text(out, text);

    if style.strikethrough {
        out.push_str("</s>");
    }
    if style.underline {
        out.push_str("</u>");
    }
    if style.italic {
        out.push_str("</i>");
    }
    if style.bold {
        out.push_str("</b>");
    }
    if has_span {
        out.push_str("</span>");
    }
}

fn write_css_color(out: &mut String, argb: i32) {
    let [a, r, g, b] = (argb as u32).to_be_bytes();
    if a == 0xFF {
        use std::fmt::Write;
        let _ = write!(out, "#{r:02X}{g:02X}{b:02X}");
    } else {
        use std::fmt::Write;
        let alpha = f64::from(a) / 255.0;
        let _ = write!(out, "rgba({r}, {g}, {b}, {alpha:.3})");
    }
}

fn escape_html_text(out: &mut String, text: &str) {
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
}

/// Extracts plain text from a [`RichTextDocument`] by joining paragraphs with `\n`.
pub fn rich_text_to_plain_text(doc: &RichTextDocument) -> String {
    let normalized = doc.normalized();
    normalized
        .paragraphs
        .iter()
        .map(|p| {
            let mut s = String::new();
            for run in &p.runs {
                s.push_str(&run.text);
            }
            s
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use crosspaste_core::html::get_html_text;

    use super::*;

    fn bold() -> RichTextStyle {
        RichTextStyle {
            bold: true,
            ..Default::default()
        }
    }

    #[test]
    fn preserves_paragraphs_and_line_breaks() {
        let doc = parse_html_to_rich_text("<p>First</p><p>Second<br>Third</p>");
        assert_eq!(doc.paragraphs.len(), 3);
        assert_eq!(rich_text_to_plain_text(&doc), "First\nSecond\nThird");

        let html = rich_text_to_html(&doc);
        assert_eq!(html, "<p>First</p><p>Second</p><p>Third</p>");
        assert_eq!(parse_html_to_rich_text(&html), doc);
    }

    #[test]
    fn preserves_explicit_blank_lines_without_doubling() {
        let doc = parse_html_to_rich_text("<p>A</p><p><br></p><p>B</p>");
        assert_eq!(doc.paragraphs.len(), 3);
        assert_eq!(rich_text_to_plain_text(&doc), "A\n\nB");

        let round_tripped = parse_html_to_rich_text(&rich_text_to_html(&doc));
        assert_eq!(round_tripped, doc);

        let double_br = parse_html_to_rich_text("A<br><br>B");
        assert_eq!(double_br.paragraphs.len(), 3);
        assert_eq!(rich_text_to_plain_text(&double_br), "A\n\nB");
    }

    #[test]
    fn preserves_preformatted_newlines_and_spaces() {
        let doc = parse_html_to_rich_text("<pre>fn main() {\n    println!(\"hi\");\n}</pre>");
        assert_eq!(doc.paragraphs.len(), 3);
        assert_eq!(
            rich_text_to_plain_text(&doc),
            "fn main() {\n    println!(\"hi\");\n}"
        );
    }

    #[test]
    fn preserves_code_indentation_and_inline_styles_across_html_round_trip() {
        let input = "<pre>if ready:\n    <b>run</b>()\n\treturn  1</pre>";
        let doc = parse_html_to_rich_text(input);
        assert_eq!(
            rich_text_to_plain_text(&doc),
            "if ready:\n    run()\n\treturn  1"
        );

        let html = rich_text_to_html(&doc);
        assert_eq!(
            html,
            "<p>if ready:</p><p style=\"white-space: pre-wrap;\">    <b>run</b>()</p><p style=\"white-space: pre-wrap;\">\treturn  1</p>"
        );
        let reloaded = parse_html_to_rich_text(&html);
        assert_eq!(reloaded, doc);
        assert_eq!(
            rich_text_to_plain_text(&reloaded),
            "if ready:\n    run()\n\treturn  1"
        );
    }

    #[test]
    fn escapes_and_round_trips_literal_markup_like_text() {
        let doc =
            parse_html_to_rich_text("<p>Use &lt;b&gt;tags&lt;/b&gt; &amp; a &lt; b &gt; c</p>");
        assert_eq!(rich_text_to_plain_text(&doc), "Use <b>tags</b> & a < b > c");

        let html = rich_text_to_html(&doc);
        assert_eq!(
            html,
            "<p>Use &lt;b&gt;tags&lt;/b&gt; &amp; a &lt; b &gt; c</p>"
        );
        assert_eq!(parse_html_to_rich_text(&html), doc);
        assert_eq!(
            get_html_text(&html).as_deref(),
            Some("Use <b>tags</b> & a < b > c")
        );
    }

    #[test]
    fn omits_non_text_and_resource_elements_while_keeping_unsupported_tag_text() {
        let html = r#"
            <html>
              <head>
                <title>Ignored Title</title>
                <style>body { color: red; }</style>
                <script>alert('xss')</script>
              </head>
              <body>
                <article>
                  <custom-badge>Hello</custom-badge>
                  <img src="https://example.com/a.png" alt="ignored" />
                  <svg><text>ignored svg</text></svg>
                  <script>ignored()</script>
                  <noscript>ignored noscript</noscript>
                  <a href="https://crosspaste.com"><b>CrossPaste</b></a>
                </article>
              </body>
            </html>
        "#;
        let doc = parse_html_to_rich_text(html);
        assert_eq!(doc.paragraphs.len(), 1);
        assert_eq!(
            doc.paragraphs[0].runs,
            vec![
                RichTextRun::plain("Hello "),
                RichTextRun::new("CrossPaste", bold()),
            ]
        );
    }

    #[test]
    fn parses_nested_semantic_tags_and_inline_css_with_resets() {
        let html = r#"
            <p style="text-indent: 2em;">
              <strong style="color: #FF3366; background-color: rgb(255, 255, 0);">
                Bold<span style="font-weight: normal; font-style: italic; text-decoration: underline line-through;">NormalItalicUS</span>
              </strong>
              <span style="text-decoration: underline;"><span style="text-decoration: none;">Plain</span></span>
            </p>
        "#;
        let doc = parse_html_to_rich_text(html);
        assert_eq!(doc.paragraphs.len(), 1);
        let runs = &doc.paragraphs[0].runs;
        assert_eq!(runs.len(), 3);

        assert_eq!(runs[0].text, "Bold");
        assert!(runs[0].style.bold);
        assert!(!runs[0].style.italic);
        assert_eq!(runs[0].style.foreground_argb, Some(0xFFFF_3366_u32 as i32));
        assert_eq!(runs[0].style.background_argb, Some(0xFFFF_FF00_u32 as i32));

        assert_eq!(runs[1].text, "NormalItalicUS");
        assert!(!runs[1].style.bold);
        assert!(runs[1].style.italic);
        assert!(runs[1].style.underline);
        assert!(runs[1].style.strikethrough);
        assert_eq!(runs[1].style.foreground_argb, Some(0xFFFF_3366_u32 as i32));
        assert_eq!(runs[1].style.background_argb, Some(0xFFFF_FF00_u32 as i32));

        assert_eq!(runs[2].text, " Plain");
        assert!(runs[2].style.is_plain());

        // Round trip preserves every style flag and color.
        let serialized = rich_text_to_html(&doc);
        assert_eq!(parse_html_to_rich_text(&serialized), doc);
    }

    #[test]
    fn handles_unicode_emoji_and_cjk_styled_runs_round_trip() {
        let doc = RichTextDocument {
            paragraphs: vec![
                RichTextParagraph::new(vec![
                    RichTextRun::new(
                        "免费核心功能",
                        RichTextStyle {
                            bold: true,
                            foreground_argb: Some(0xFF1A_73E8_u32 as i32),
                            ..Default::default()
                        },
                    ),
                    RichTextRun::plain("：🎉👨‍👩‍👧‍👦 "),
                    RichTextRun::new(
                        "日本語テスト",
                        RichTextStyle {
                            italic: true,
                            underline: true,
                            ..Default::default()
                        },
                    ),
                ]),
                RichTextParagraph::new(vec![RichTextRun::new(
                    "한국어 & <Emoji 🚀>",
                    RichTextStyle {
                        strikethrough: true,
                        background_argb: Some(0x80FF_EB3B_u32 as i32),
                        ..Default::default()
                    },
                )]),
            ],
        };

        let html = rich_text_to_html(&doc);
        let parsed = parse_html_to_rich_text(&html);
        assert_eq!(parsed, doc);
        assert_eq!(
            get_html_text(&html).as_deref(),
            Some("免费核心功能：🎉👨‍👩‍👧‍👦 日本語テスト\n한국어 & <Emoji 🚀>")
        );
    }

    #[test]
    fn round_trips_representative_kotlin_stored_html() {
        let kotlin_html = r#"<html>
 <head>
  <meta charset="UTF-8">
  <meta http-equiv="Content-Type" content="text/html; charset=UTF-8">
 </head>
 <body>
  <strong>免费核心功能</strong>：安装后即可使用。
 </body>
</html>"#;

        let doc = parse_html_to_rich_text(kotlin_html);
        assert_eq!(doc.paragraphs.len(), 1);
        assert_eq!(
            doc.paragraphs[0].runs,
            vec![
                RichTextRun::new("免费核心功能", bold()),
                RichTextRun::plain("：安装后即可使用。"),
            ]
        );
        let out = rich_text_to_html(&doc);
        assert_eq!(out, "<p><b>免费核心功能</b>：安装后即可使用。</p>");
        assert_eq!(
            get_html_text(&out).as_deref(),
            Some("免费核心功能：安装后即可使用。")
        );
    }

    #[test]
    fn normalization_coalesces_adjacent_runs_and_splits_embedded_newlines() {
        let raw = RichTextDocument {
            paragraphs: vec![RichTextParagraph::new(vec![
                RichTextRun::new("Hel", bold()),
                RichTextRun::new("lo\r\nWor", bold()),
                RichTextRun::new("ld", bold()),
                RichTextRun::new("", RichTextStyle::default()),
            ])],
        };

        let normalized = raw.normalized();
        assert_eq!(
            normalized,
            RichTextDocument {
                paragraphs: vec![
                    RichTextParagraph::new(vec![RichTextRun::new("Hello", bold())]),
                    RichTextParagraph::new(vec![RichTextRun::new("World", bold())]),
                ]
            }
        );
    }

    #[test]
    fn body_background_style_does_not_leak_onto_inline_run_highlights() {
        let html = r#"<html><body style="background-color: #1E1E1E; color: #D4D4D4;"><p>const x = <span style="color: #569CD6;">42</span>;</p></body></html>"#;
        let doc = parse_html_to_rich_text(html);
        assert_eq!(doc.paragraphs.len(), 1);
        assert_eq!(doc.paragraphs[0].runs[0].style.background_argb, None);
        assert_eq!(
            doc.paragraphs[0].runs[0].style.foreground_argb,
            Some(0xFFD4_D4D4_u32 as i32)
        );
        assert_eq!(
            doc.paragraphs[0].runs[1].style.foreground_argb,
            Some(0xFF56_9CD6_u32 as i32)
        );
        assert_eq!(doc.paragraphs[0].runs[1].style.background_argb, None);
    }

    #[test]
    fn truncate_html_for_preview_passes_through_small_html_and_truncates_large_styled_html() {
        let small = "<p><b>Hello</b> world</p>";
        assert_eq!(
            truncate_html_for_preview(small, 16_384).as_deref(),
            Some(small)
        );
        assert_eq!(truncate_html_for_preview("", 16_384), None);

        // Construct a >24 KiB styled HTML document (simulating browser/IDE selection).
        let mut large = String::from("<html><body>");
        for i in 0..300 {
            large.push_str(&format!(
                "<p><strong style=\"color: #2563EB;\">Heading {i}</strong> and body text with extra styling content.</p>"
            ));
        }
        large.push_str("</body></html>");
        assert!(large.len() > 16_384);

        let truncated = truncate_html_for_preview(&large, 16_384)
            .expect("large styled HTML should yield a compact rich preview");
        assert!(truncated.len() <= 16_384);
        assert!(truncated.contains("Heading 0"));
        assert!(truncated.contains("<b>"));
        assert!(truncated.contains("#2563EB"));
        assert!(!truncated.contains("Heading 299"));
    }

    fn run_on_512k_stack<F, R>(f: F) -> R
    where
        F: FnOnce() -> R + Send + 'static,
        R: Send + 'static,
    {
        std::thread::Builder::new()
            .stack_size(512 * 1024)
            .spawn(f)
            .expect("spawn 512 KiB stack thread")
            .join()
            .expect("512 KiB stack thread completed without panic or overflow")
    }

    #[test]
    fn iterative_doc_builder_preserves_empty_blocks_table_cells_pre_and_nested_blocks() {
        let empty_cases = parse_html_to_rich_text(
            "<p>A</p><p></p><div></div><p><span></span></p><div><br></div><div><br>B</div><p>C</p><hr><p>D</p>",
        );
        assert_eq!(rich_text_to_plain_text(&empty_cases), "A\n\n\n\nB\nC\nD");

        let table = parse_html_to_rich_text(
            "<table><tr><td>A</td><th>B</th><td>C</td></tr><tr><td>D</td></tr></table>",
        );
        assert_eq!(table.paragraphs.len(), 2);
        assert_eq!(
            table.paragraphs[0].runs,
            vec![
                RichTextRun::plain("A "),
                RichTextRun::new("B", bold()),
                RichTextRun::plain(" C"),
            ]
        );
        assert_eq!(table.paragraphs[1].runs, vec![RichTextRun::plain("D")]);

        let pre_override = parse_html_to_rich_text(
            "<pre>  a<span style=\"white-space: normal;\">  b  </span>  c</pre>",
        );
        // Trailing collapsible whitespace from the `white-space: normal` span materializes as one
        // space before the resumed `<pre>` text (`"  "` preserved after it -> 3 spaces total).
        assert_eq!(rich_text_to_plain_text(&pre_override), "  a b   c");

        let mixed = parse_html_to_rich_text("<div>before<p>inner</p>after</div>");
        assert_eq!(rich_text_to_plain_text(&mixed), "before\ninner\nafter");
    }

    #[test]
    fn truncate_html_for_preview_skips_pathologically_deep_nesting() {
        let small_deep = format!("{}ok{}", "<div>".repeat(600), "</div>".repeat(600));
        assert!(small_deep.len() <= 16_384);
        assert_eq!(truncate_html_for_preview(&small_deep, 16_384), None);

        let large_deep = format!(
            "{}{}{}",
            "<div>".repeat(600),
            "x".repeat(20_000),
            "</div>".repeat(600)
        );
        assert!(large_deep.len() > 16_384);
        assert_eq!(truncate_html_for_preview(&large_deep, 16_384), None);

        let oversized = format!("<p>{}</p>", "x".repeat(MAX_HTML_PARSE_BYTES + 1));
        assert_eq!(truncate_html_for_preview(&oversized, 16_384), None);
    }

    #[test]
    fn deep_nesting_within_threshold_parses_with_styles_on_512k_stack() {
        for depth in [400usize, 500usize] {
            let small = format!(
                "{}<p><strong style=\"color: #2563EB;\">Nested {depth}</strong></p>{}",
                "<div>".repeat(depth),
                "</div>".repeat(depth)
            );
            assert!(small.len() <= 16_384);
            assert!(!should_use_linear_fallback(&small));

            let large = format!(
                "{}<p><strong style=\"color: #2563EB;\">Nested {depth}</strong> {}</p>{}",
                "<div>".repeat(depth),
                "x".repeat(20_000),
                "</div>".repeat(depth)
            );
            assert!(large.len() > 16_384);
            assert!(!should_use_linear_fallback(&large));

            run_on_512k_stack(move || {
                let doc = parse_html_to_rich_text(&small);
                assert_eq!(doc.paragraphs.len(), 1);
                assert_eq!(
                    doc.paragraphs[0].runs,
                    vec![RichTextRun::new(
                        format!("Nested {depth}"),
                        RichTextStyle {
                            bold: true,
                            foreground_argb: Some(0xFF25_63EB_u32 as i32),
                            ..Default::default()
                        },
                    )]
                );

                let preview = crate::card_display::parse_html_preview(&small, 12, 600)
                    .expect("within-threshold deep HTML preview");
                assert_eq!(preview.paragraphs[0].runs, doc.paragraphs[0].runs);

                assert!(truncate_html_for_preview(&small, 16_384).is_some());
                let truncated = truncate_html_for_preview(&large, 16_384)
                    .expect("large within-threshold deep HTML should truncate");
                assert!(truncated.len() <= 16_384);
                assert!(truncated.contains(&format!("Nested {depth}")));
                assert!(truncated.contains("#2563EB"));
            });
        }
    }

    #[test]
    fn over_threshold_and_oversized_html_fall_back_linearly_on_512k_stack() {
        let head = r#"<html><head><title>Hidden Head</title><script>var s="</head>";</script></head><body>"#;
        let body = "<script>secret()</script><style>.x{color:red}</style><p>I <3 Rust</p><p>Path C:\\new &amp; ok</p>";
        let cases = [
            format!(
                "{head}{}{body}{}</body></html>",
                "<div>".repeat(600),
                "</div>".repeat(600)
            ),
            format!(
                "{head}{}{body}{}</body></html>",
                "<div>".repeat(2_000),
                "</div>".repeat(2_000)
            ),
            format!(
                "{head}<!--{}-->{body}</body></html>",
                "x".repeat(MAX_HTML_PARSE_BYTES + 1)
            ),
        ];

        for html in cases {
            assert!(should_use_linear_fallback(&html));
            run_on_512k_stack(move || {
                let doc = parse_html_to_rich_text(&html);
                assert_eq!(
                    doc,
                    RichTextDocument {
                        paragraphs: vec![
                            RichTextParagraph::new(vec![RichTextRun::plain("I <3 Rust")]),
                            RichTextParagraph::new(vec![RichTextRun::plain(r"Path C:\new & ok")]),
                        ],
                    }
                );
                let plain = rich_text_to_plain_text(&doc);
                assert!(!plain.contains("Hidden Head"));
                assert!(!plain.contains("secret()"));
                assert!(!plain.contains("color:red"));

                let preview = crate::card_display::parse_html_preview(&html, 12, 600)
                    .expect("fallback HTML preview");
                assert_eq!(
                    rich_text_to_plain_text(&preview),
                    "I <3 Rust\nPath C:\\new & ok"
                );
                assert_eq!(truncate_html_for_preview(&html, 16_384), None);
            });
        }
    }

    #[test]
    fn inline_svg_with_many_self_closing_paths_does_not_degrade() {
        let paths = "<path d=\"M0 0L1 1\"/>".repeat(520);
        let small = format!("<svg>{paths}</svg><p><b>Chart &copy; 2026</b></p>");
        let large = format!(
            "<svg>{paths}</svg><p><b>Chart &copy; 2026</b> {}</p>",
            "a".repeat(20_000)
        );
        assert!(small.len() <= 16_384);
        assert!(large.len() > 16_384 && large.len() < MAX_HTML_PARSE_BYTES);

        for svg_html in [small, large] {
            assert!(!should_use_linear_fallback(&svg_html));
            let doc = parse_html_to_rich_text(&svg_html);
            assert!(doc.paragraphs[0].runs[0].style.bold);
            assert_eq!(doc.paragraphs[0].runs[0].text, "Chart © 2026");

            let preview = crate::card_display::parse_html_preview(&svg_html, 12, 600)
                .expect("inline SVG HTML preview");
            assert!(preview.paragraphs[0].runs[0].style.bold);
            assert_eq!(preview.paragraphs[0].runs[0].text, "Chart © 2026");

            assert!(truncate_html_for_preview(&svg_html, 16_384).is_some());
        }
    }

    #[test]
    fn shallow_unclosed_list_items_and_self_closing_svg_roots_stay_on_dom_path() {
        let cases = [
            format!("<ul>{}</ul><p><b>Keep</b></p>", "<li>row".repeat(520)),
            format!("{}<p><b>Keep</b></p>", "<svg/>".repeat(520)),
        ];
        for html in cases {
            assert!(!should_use_linear_fallback(&html));
            let doc = parse_html_to_rich_text(&html);
            let last = doc.paragraphs.last().expect("keep paragraph");
            assert_eq!(last.runs, vec![RichTextRun::new("Keep", bold())]);

            let preview = crate::card_display::parse_html_preview(&html, 12, 600)
                .expect("preview should stay available");
            if html.starts_with("<ul>") {
                assert_eq!(preview.paragraphs.len(), 12);
                assert_eq!(preview.paragraphs[0].runs, vec![RichTextRun::plain("row")]);
            } else {
                assert!(
                    preview
                        .paragraphs
                        .iter()
                        .flat_map(|p| &p.runs)
                        .any(|r| r.text == "Keep" && r.style.bold)
                );
            }
            assert!(truncate_html_for_preview(&html, 16_384).is_some());
        }
    }

    #[test]
    fn rich_text_fallback_preserves_blocks_cells_crlf_and_omits_implicit_head_and_hidden_subtrees()
    {
        let style_pad = format!("<style>/*{}*/</style>", "x".repeat(MAX_HTML_PARSE_BYTES));

        let table = format!(
            "{style_pad}<table><tr><td>12</td><td>34</td></tr><tr><td>56</td><td>78</td></tr></table>"
        );
        assert_eq!(
            rich_text_to_html(&parse_html_to_rich_text(&table)),
            "<p>12 34</p><p>56 78</p>"
        );

        let blocks = format!(
            "{style_pad}<div>First</div><div>Second</div><ul><li>One</li><li>Two</li></ul>"
        );
        assert_eq!(
            rich_text_to_html(&parse_html_to_rich_text(&blocks)),
            "<p>First</p><p>Second</p><p>One</p><p>Two</p>"
        );

        let hidden = format!(
            "<html><title>Report</title>{style_pad}<body>\
             <template>draft<template>nested</template></template>\
             <noscript>disabled</noscript>\
             <svg><text>svg</text></svg>\
             <p>Body</p></body></html>"
        );
        assert_eq!(
            rich_text_to_html(&parse_html_to_rich_text(&hidden)),
            "<p>Body</p>"
        );

        let crlf_pre = format!("{style_pad}<pre>one\r\ntwo\r\nthree</pre>");
        assert_eq!(
            rich_text_to_html(&parse_html_to_rich_text(&crlf_pre)),
            "<p>one</p><p>two</p><p>three</p>"
        );
    }

    #[test]
    fn rich_text_fallback_keeps_unclosed_colgroup_tables_pre_wrap_and_omits_foreign_object() {
        let mut table_rows = String::new();
        for i in 0..27_000 {
            table_rows.push_str(&format!("<tr><td>{i}</td></tr>"));
        }
        let unclosed_colgroup = format!(
            "<p>Before</p><table><colgroup><col><tbody>{table_rows}</tbody></table><p>After</p>"
        );
        assert!(unclosed_colgroup.len() > MAX_HTML_PARSE_BYTES);
        let table_doc = parse_html_to_rich_text(&unclosed_colgroup);
        assert_eq!(table_doc.paragraphs.len(), 27_002);
        assert_eq!(
            table_doc.paragraphs[0].runs,
            vec![RichTextRun::plain("Before")]
        );
        assert_eq!(
            table_doc.paragraphs[27_001].runs,
            vec![RichTextRun::plain("After")]
        );

        let filler = format!("<p>{}</p>", "x".repeat(MAX_HTML_PARSE_BYTES));
        let editor_html = format!(
            "{filler}<p>if ready:</p><p style=\"white-space: pre-wrap;\">    <b>run</b>()</p><p style=\"white-space: pre-wrap;\">\treturn  1</p>"
        );
        let reparsed = parse_html_to_rich_text(&editor_html);
        let reserialized = rich_text_to_html(&reparsed);
        assert!(reserialized.ends_with(
            "<p>if ready:</p><p style=\"white-space: pre-wrap;\">    run()</p><p style=\"white-space: pre-wrap;\">\treturn  1</p>"
        ));

        let style_pad = format!("<style>/*{}*/</style>", "x".repeat(MAX_HTML_PARSE_BYTES));
        let pre_normal_override = format!(
            "{style_pad}<pre>  a<span style=\"white-space: normal;\">  b  </span>  c</pre>"
        );
        assert_eq!(
            rich_text_to_plain_text(&parse_html_to_rich_text(&pre_normal_override)),
            "  a b   c"
        );

        let implicit_p_close =
            format!("{style_pad}<p style=\"white-space: pre-wrap;\">    code<p>  normal");
        assert_eq!(
            rich_text_to_plain_text(&parse_html_to_rich_text(&implicit_p_close)),
            "    code\nnormal"
        );

        let svg_fo = format!(
            "{style_pad}<svg><foreignObject><p>hidden</p></foreignObject></svg><p>Visible</p>"
        );
        assert_eq!(
            rich_text_to_html(&parse_html_to_rich_text(&svg_fo)),
            "<p>Visible</p>"
        );
    }
}
