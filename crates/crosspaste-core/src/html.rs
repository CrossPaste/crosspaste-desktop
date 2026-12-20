//! Ports of Kotlin `HtmlUtils.getHtmlText` (ksoup: the plain text of an HTML document, used for
//! summaries and the search index; checked against `kotlin_golden.json` `htmlTexts`) and the
//! capture helpers `first_img_src` (`DesktopImageTypePlugin.getImageNameFromHtml`) and
//! `is_single_img_in_body` (`RemoveHtmlImagePlugin.isSingleImgInBody`).
//!
//! The rest of `HtmlUtils` (preview truncation, rich-text sanitizing, charset meta) comes with
//! the UI.

use ego_tree::{NodeId, NodeRef};
use html5ever::driver::{self, ParseOpts};
use html5ever::tendril::TendrilSink;
use html5ever::tokenizer::TokenizerOpts;
use html5ever::tree_builder::TreeBuilderOpts;
use html5ever::{QualName, local_name, ns};
use scraper::{ElementRef, Html, HtmlTreeSink, Node};

use crate::text::kotlin_trim;

/// The `<body>` (or `<frameset>`) of a parsed document, as ksoup's `Document.body()` finds it.
fn body_of(document: &Html) -> Option<ElementRef<'_>> {
    document
        .root_element()
        .children()
        .filter_map(ElementRef::wrap)
        .find(|e| matches!(e.value().name(), "body" | "frameset"))
}

/// Kotlin `Ksoup.parse(html).select("img").first()?.attr("src")`: the `src` of the document's
/// first `<img>` (empty when it has none), as `DesktopImageTypePlugin` names a copied image.
pub fn first_img_src(html: &str) -> Option<String> {
    let document = Html::parse_document(html);
    let selector = scraper::Selector::parse("img").expect("a valid selector");
    document
        .select(&selector)
        .next()
        .map(|img| img.value().attr("src").unwrap_or_default().to_owned())
}

/// Kotlin `RemoveHtmlImagePlugin.isSingleImgInBody`: the body's only element child is an
/// `<img>` (text around it does not count).
pub fn is_single_img_in_body(html: &str) -> bool {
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
/// Kotlin returns `null` only when ksoup throws, which the HTML5 parser never does here, so
/// this always returns `Some`.
pub fn get_html_text(html: &str) -> Option<String> {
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
    let body_html = ElementRef::wrap(document.tree.get(body).unwrap())
        .unwrap()
        .inner_html()
        .replace("\\n", "\n");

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
    let raw: Vec<(NodeId, NodeId, String)> = document
        .tree
        .get(body)
        .unwrap()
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
        document.tree.get_mut(text_node).unwrap().detach();
        let markup = parse_body_fragment(&raw_html);
        let children: Vec<NodeId> = markup.root_element().children().map(|c| c.id()).collect();
        for child in children {
            copy_subtree(&markup, child, document, noscript);
        }
    }
}

fn copy_subtree(from: &Html, node: NodeId, to: &mut Html, parent: NodeId) {
    let source = from.tree.get(node).unwrap();
    let copy = to
        .tree
        .get_mut(parent)
        .unwrap()
        .append(source.value().clone())
        .id();
    let children: Vec<NodeId> = source.children().map(|c| c.id()).collect();
    for child in children {
        copy_subtree(from, child, to, copy);
    }
}

/// Kotlin `select("br").before("\\n")`, then the same for `<p>`.
fn insert_line_markers(document: &mut Html, body: NodeId) {
    let targets: Vec<NodeId> = document
        .tree
        .get(body)
        .unwrap()
        .descendants()
        .filter(|node| matches!(node.value(), Node::Element(e) if matches!(e.name(), "br" | "p")))
        .map(|node| node.id())
        .collect();
    for target in targets {
        document
            .tree
            .get_mut(target)
            .unwrap()
            .insert_before(Node::Text(scraper::node::Text { text: "\\n".into() }));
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
