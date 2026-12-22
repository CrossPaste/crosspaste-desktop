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

/// Linear pre-check protecting against quadratic html5ever tree construction on oversized or
/// deeply nested HTML documents (including `<noscript>` contents that `expand_noscript` re-parses).
///
/// Tracks `<svg>` / `<math>` foreign content so self-closing SVG/MathML children (e.g. `<path/>`,
/// `<title/>`) neither inflate depth nor swallow the rest of the document via raw-text scanning,
/// while resetting foreign state on HTML5 breakout start tags and never entering foreign state
/// from a self-closing root `<svg/>` / `<math/>`. Outside foreign content, only HTML void
/// elements skip incrementing depth so tags like `<div/>` stay conservatively counted.
pub fn should_use_linear_fallback(html: &str) -> bool {
    if html.len() > MAX_HTML_PARSE_BYTES {
        return true;
    }
    let bytes = html.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    let mut depth: usize = 0;
    let mut foreign_depth: usize = 0;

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
            depth = depth.saturating_sub(1);
            if matches!(name_lower.as_str(), "svg" | "math") {
                foreign_depth = foreign_depth.saturating_sub(1);
            }
            continue;
        }
        if foreign_depth > 0 {
            if is_foreign_breakout_element(&name_lower) {
                foreign_depth = 0;
            } else if self_closing {
                continue;
            }
        }
        if is_raw_text_scan_element(&name_lower) {
            i = find_raw_text_close(bytes, i, &name_lower);
            continue;
        }
        if is_void_element(&name_lower) {
            continue;
        }
        depth += 1;
        if !self_closing && matches!(name_lower.as_str(), "svg" | "math") {
            foreign_depth += 1;
        }
        if depth > MAX_HTML_NESTING_DEPTH {
            return true;
        }
    }
    false
}

/// Skips an explicit `<head>...</head>` block while honoring comments, metadata elements (such as
/// `<script>` containing `"</head>"`), and HTML5 implicit `</head>` closure on the first
/// non-metadata start tag or non-whitespace body text.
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
        if !self_closing
            && matches!(
                name_lower.as_str(),
                "noframes" | "noscript" | "script" | "style" | "template" | "title"
            )
        {
            i = find_raw_text_close(bytes, i, &name_lower);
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

/// Linear `O(N)` plain-text extraction fallback for full HTML documents that exceed
/// [`MAX_HTML_PARSE_BYTES`] or [`MAX_HTML_NESTING_DEPTH`].
///
/// Skips comments, `<head>` metadata (honoring implicit `</head>` closure), and raw-text data
/// elements (`<script>`, `<style>`, `<iframe>`, etc.), breaks lines on `<br>`/`<p>`, decodes
/// basic HTML entities, preserves literal `<` prose (such as `<3`), and trims leading/trailing
/// whitespace.
pub fn extract_plain_text_fallback(html: &str) -> String {
    extract_plain_text_fallback_inner(html, true, true, false)
}

/// Linear `O(N)` plain-text extraction fallback for oversized or deeply nested HTML.
///
/// - `insert_line_breaks`: `true` for raw HTML, `false` for serialized body HTML that already
///   went through [`insert_line_markers`] and `\\n` -> `\n` replacement.
/// - `skip_head`: `true` for full documents so explicit `<head>...</head>` metadata (e.g.
///   `<title>`) is excluded from extracted body text.
/// - `unescape_backslash_n`: `true` only for `get_html_text`'s ksoup-parity fallback paths.
fn extract_plain_text_fallback_inner(
    html: &str,
    insert_line_breaks: bool,
    skip_head: bool,
    unescape_backslash_n: bool,
) -> String {
    let bytes = html.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    let mut text_start = 0;
    let mut out = String::new();

    while i < len {
        if bytes[i] != b'<' {
            i += 1;
            continue;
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
        if !is_closing {
            if skip_head && name_lower == "head" && !self_closing {
                i = skip_head_element(bytes, i);
            } else if is_raw_text_skip_element(&name_lower) {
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
        return Some(extract_plain_text_fallback_inner(html, true, true, true));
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
        return Some(extract_plain_text_fallback_inner(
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
            let fallback_text = extract_plain_text_fallback_inner(&raw_html, true, false, true);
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
}
