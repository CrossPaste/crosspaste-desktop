//! DOM-based HTML text extraction matching Kotlin `HtmlUtils.getHtmlText` (ksoup).

use ego_tree::{NodeId, NodeRef};
use html5ever::driver::{self, ParseOpts};
use html5ever::tendril::TendrilSink;
use html5ever::tokenizer::TokenizerOpts;
use html5ever::tree_builder::TreeBuilderOpts;
use html5ever::{QualName, local_name, ns};
use scraper::{ElementRef, Html, HtmlTreeSink, Node};

use crate::text::kotlin_trim;

use super::fallback::extract_capture_plain_text_fallback;
use super::scanner::should_use_linear_fallback;

/// Maximum depth copied iteratively when expanding `<noscript>` body fragments.
const MAX_COPY_SUBTREE_DEPTH: usize = 512;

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
