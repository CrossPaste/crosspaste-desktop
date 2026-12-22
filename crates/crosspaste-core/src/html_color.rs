//! Port of Kotlin `HtmlColorUtils.getBackgroundColor` (app `utils`): the background color an
//! HTML paste item records in its `background` extra info. Checked against
//! `kotlin_pasteboard_golden.json` `htmlBackgrounds`.
//!
//! Kotlin parses with ksoup, whose tree builder has no scripting switch. It holds a `<noscript>`
//! in the head as raw text, as this does with scripting on, and `Document.body()` appends an
//! empty body when the parse made none. Two ksoup quirks remain: it parses a `<noscript>` inside
//! `<body>` as markup, and it keeps a `<main>` or `<dialog>` inside an open `<p>` where the HTML
//! parsing spec closes it, so a malformed document can select a different element (see the
//! divergences in docs/rewrite/divergences/capture.md).

use std::collections::HashSet;

use ego_tree::NodeRef;
use html5ever::driver::{self, ParseOpts};
use html5ever::tendril::TendrilSink;
use html5ever::tree_builder::TreeBuilderOpts;
use scraper::{Html, HtmlTreeSink, Node};

use crate::paste::color_parser::{parse_hex_color, to_color};
use crate::text::{is_kotlin_whitespace, java_is_letter, kotlin_trim};

/// The background color of the document as an ARGB integer: the body's, else that of its only
/// content child or main container, else that of an ancestor of the body.
pub fn get_background_color(html: &str) -> Option<i32> {
    if crate::html::should_use_linear_fallback(html) {
        return None;
    }
    let opts = ParseOpts {
        tree_builder: TreeBuilderOpts {
            scripting_enabled: true,
            ..Default::default()
        },
        ..Default::default()
    };
    // `should_use_linear_fallback` guards html5ever's quadratic tree construction against both
    // oversized (> 512 KiB) and deeply nested (> 512 open elements) HTML documents.
    let document = driver::parse_document(HtmlTreeSink::new(Html::new_document()), opts).one(html);
    let root = document.root_element();
    // ksoup `body()`: the first `body` or `frameset` child of `html`.
    let body = element_children(*root)
        .into_iter()
        .find(|child| matches!(tag_name(child), "body" | "frameset"));
    let Some(body) = body else {
        // ksoup's `Document.body()` appends an empty body to `html` when the parse made none, so
        // the walk is the one an empty body would make: its only element ancestor is `html`.
        return color_from_element(&root);
    };

    if let Some(color) = color_from_element(&body) {
        return Some(color);
    }
    let direct: Vec<_> = element_children(body)
        .into_iter()
        .filter(|child| !matches!(tag_name(child), "script" | "style" | "noscript"))
        .collect();
    match direct.len() {
        0 => {}
        1 => {
            if let Some(color) = color_from_element(&direct[0]) {
                return Some(color);
            }
        }
        _ => {
            if let Some(color) = find_main_container(&direct).and_then(|e| color_from_element(&e)) {
                return Some(color);
            }
        }
    }
    // ksoup `parents()`: the ancestor elements, nearest first.
    body.ancestors()
        .filter(|node| node.value().is_element())
        .find_map(|node| color_from_element(&node))
}

type Element<'a> = NodeRef<'a, Node>;

fn element_children(node: Element<'_>) -> Vec<Element<'_>> {
    node.children()
        .filter(|child| child.value().is_element())
        .collect()
}

fn tag_name<'a>(node: &Element<'a>) -> &'a str {
    node.value().as_element().map_or("", |e| e.name())
}

/// ksoup `attr(name)`: the value, or `""` when absent.
fn attr<'a>(node: &Element<'a>, name: &str) -> &'a str {
    node.value()
        .as_element()
        .and_then(|e| e.attr(name))
        .unwrap_or("")
}

fn find_main_container<'a>(elements: &[Element<'a>]) -> Option<Element<'a>> {
    const CLASSES: [&str; 6] = ["container", "wrapper", "main", "app", "root", "content"];
    elements
        .iter()
        .find(|element| {
            let tag = tag_name(element);
            matches!(tag, "main" | "article")
                || matches!(attr(element, "id"), "app" | "root" | "container" | "wrapper" | "main")
                // ksoup `classNames()`: the class attribute split on `\s+`.
                || attr(element, "class")
                    .split(|c: char| is_java_space(c))
                    .any(|class| CLASSES.contains(&class))
                || (tag == "div" && has_full_width_style(element))
        })
        .or_else(|| elements.iter().find(|element| tag_name(element) == "div"))
        .copied()
}

fn has_full_width_style(element: &Element<'_>) -> bool {
    let style = attr(element, "style");
    contains_property_value(style, "width:", "100%")
        || contains_property_value(style, "min-height:", "100vh")
        || contains_property_value(style, "height:", "100vh")
}

/// Kotlin `style.contains(Regex("width:\\s*100%"))` and the like.
fn contains_property_value(style: &str, property: &str, value: &str) -> bool {
    style.match_indices(property).any(|(index, _)| {
        style[index + property.len()..]
            .trim_start_matches(is_java_space)
            .starts_with(value)
    })
}

fn color_from_element(element: &Element<'_>) -> Option<i32> {
    let style = attr(element, "style");
    if !style.is_empty()
        && let Some(color) = background_from_style(style)
    {
        return Some(color);
    }
    let bgcolor = attr(element, "bgcolor");
    if bgcolor.is_empty() {
        None
    } else {
        parse_color(bgcolor)
    }
}

/// `background-color` wins over the `background` shorthand; only the shorthand may hold a
/// gradient.
fn background_from_style(style: &str) -> Option<i32> {
    let declarations = parse_declarations(style);
    let find = |name: &str| {
        declarations
            .iter()
            .find(|(property, _)| property == name)
            .map(|(_, value)| value.as_str())
    };
    if let Some(value) = find("background-color") {
        return color_from_value(value, false);
    }
    find("background").and_then(|value| color_from_value(value, true))
}

/// An inline style as lowercase property and value, the first declaration of a property
/// winning. Comments are blanked, `;` splits only at the top level, and a trailing
/// `!important` is dropped.
fn parse_declarations(style: &str) -> Vec<(String, String)> {
    let mut declarations: Vec<(String, String)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for declaration in split_top_level(&strip_comments(style), |c| c == ';') {
        let Some(colon) = declaration.find(':') else {
            continue;
        };
        if colon == 0 {
            continue;
        }
        let property = kotlin_trim(&declaration[..colon]).to_lowercase();
        let value = kotlin_trim(&strip_important(&declaration[colon + 1..])).to_owned();
        if property.is_empty() || value.is_empty() {
            continue;
        }
        // Kotlin's `distinctBy { it.first }` keeps the first occurrence in linear time.
        if seen.insert(property.clone()) {
            declarations.push((property, value));
        }
    }
    declarations
}

/// `/\*.*?\*/` (dot matching newlines) replaced by a space.
fn strip_comments(style: &str) -> String {
    let mut out = String::with_capacity(style.len());
    let mut rest = style;
    while let Some(start) = rest.find("/*") {
        let Some(end) = rest[start + 2..].find("*/") else {
            break;
        };
        out.push_str(&rest[..start]);
        out.push(' ');
        rest = &rest[start + 2 + end + 2..];
    }
    out.push_str(rest);
    out
}

/// `\s*!\s*important\s*$`, ignoring case (Kotlin adds Unicode case folding), removed. Java's
/// `$` also matches before a final line terminator, which stays.
fn strip_important(value: &str) -> String {
    let terminator = ["\r\n", "\n", "\r", "\u{85}", "\u{2028}", "\u{2029}"]
        .into_iter()
        .find(|t| value.ends_with(t))
        .map_or(0, str::len);
    for end in [value.len(), value.len() - terminator] {
        if let Some(start) = important_start(&value[..end]) {
            return format!("{}{}", &value[..start], &value[end..]);
        }
    }
    value.to_owned()
}

/// Where a `\s*!\s*important\s*` ending `value` starts.
fn important_start(value: &str) -> Option<usize> {
    let trimmed = value.trim_end_matches(is_java_space);
    let chars: Vec<(usize, char)> = trimmed.char_indices().collect();
    const WORD: &str = "important";
    if chars.len() < WORD.len() {
        return None;
    }
    let tail = &chars[chars.len() - WORD.len()..];
    let matches_word = tail
        .iter()
        .zip(WORD.chars())
        .all(|(&(_, c), expected)| java_equals_ignore_case(c, expected));
    if !matches_word {
        return None;
    }
    let before = trimmed[..tail[0].0].trim_end_matches(is_java_space);
    let rest = before.strip_suffix('!')?;
    Some(rest.trim_end_matches(is_java_space).len())
}

/// Java `CASE_INSENSITIVE | UNICODE_CASE` against an ASCII letter: equal after simple upper or
/// lower case mapping, so `İ` and `ı` match `i`.
fn java_equals_ignore_case(c: char, ascii: char) -> bool {
    let upper = ascii.to_ascii_uppercase();
    c == ascii
        || c == upper
        || (ascii == 'i' && matches!(c, '\u{0130}' | '\u{0131}'))
        || (ascii == 'k' && c == '\u{212A}')
        || (ascii == 's' && c == '\u{017F}')
}

/// Java `\s`.
fn is_java_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r')
}

/// The first color of a background value: layers are painted front to back, so the first
/// layer with a color is the one seen.
fn color_from_value(value: &str, allow_gradient: bool) -> Option<i32> {
    split_top_level(value, |c| c == ',')
        .into_iter()
        .find_map(|layer| color_from_layer(&layer, allow_gradient))
}

fn color_from_layer(layer: &str, allow_gradient: bool) -> Option<i32> {
    for token in split_top_level(layer, is_kotlin_whitespace) {
        let name = token.split('(').next().unwrap_or("").to_lowercase();
        if name == "url" {
            continue;
        }
        if allow_gradient && name.contains("gradient") && token.ends_with(')') {
            let open = token.find('(').map_or(0, |i| i + 1);
            let arguments = &token[open..token.len() - 1];
            if let Some(color) = split_top_level(arguments, |c| c == ',')
                .into_iter()
                .find_map(|argument| color_from_layer(&argument, false))
            {
                return Some(color);
            }
            continue;
        }
        if let Some(color) = parse_color(&token) {
            return Some(color);
        }
    }
    None
}

/// `parseColor`: a `#` hex color, or a token starting with a letter as `ColorParser.toColor`
/// reads it.
fn parse_color(token: &str) -> Option<i32> {
    let value = kotlin_trim(token).to_lowercase();
    let first = value.chars().next()?;
    if first == '#' {
        parse_hex_color(&value)
    } else if java_is_letter(first) {
        to_color(&value)
    } else {
        None
    }
}

/// Splits on separators outside parentheses and quotes, dropping blank parts. Unbalanced input
/// is tolerated.
fn split_top_level(text: &str, is_separator: impl Fn(char) -> bool) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    let flush = |current: &mut String, parts: &mut Vec<String>| {
        let part = kotlin_trim(current);
        if !part.is_empty() {
            parts.push(part.to_owned());
        }
        current.clear();
    };
    for c in text.chars() {
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                }
            }
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == '(' => depth += 1,
            None if c == ')' => depth = depth.saturating_sub(1),
            None if depth == 0 && is_separator(c) => {
                flush(&mut current, &mut parts);
                continue;
            }
            None => {}
        }
        current.push(c);
    }
    flush(&mut current, &mut parts);
    parts
}

#[cfg(test)]
mod tests {
    use super::get_background_color;

    /// ksoup holds a `<noscript>` in the head as raw text, so the markup inside it is never an
    /// element. The second case pins `Document.body()`: ksoup appends an empty body to `html`,
    /// whose only element ancestor is `html` itself. Both results come from running the real
    /// Kotlin `HtmlColorUtils` on ksoup 0.2.6.
    #[test]
    fn noscript_content_is_raw_text() {
        assert_eq!(
            get_background_color(
                "<noscript><div style=\"background-color: red\">x</div></noscript>"
            ),
            None
        );
        assert_eq!(
            get_background_color(
                "<html style=\"background-color: red\"><noscript><div style=\"background-color: blue\">x</div></noscript></html>",
            ),
            Some(-65536)
        );
    }

    /// `parseDeclarations` keeps the first declaration of a property (kotlin_pasteboard_golden
    /// `htmlBackgrounds`, checked against Kotlin).
    #[test]
    fn the_first_declaration_of_a_property_wins() {
        assert_eq!(
            get_background_color(
                "<body style=\"background-color: red; background-color: blue\">x</body>"
            ),
            Some(-65536)
        );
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
    fn guards_deep_and_oversized_html_on_512k_stack_without_false_positive_on_svg() {
        let within_threshold = format!(
            "<body style=\"background-color: #112233\">{}ok{}</body>",
            "<div>".repeat(400),
            "</div>".repeat(400)
        );
        let deep_600 = format!(
            "<body style=\"background-color: #112233\">{}ok{}</body>",
            "<div>".repeat(600),
            "</div>".repeat(600)
        );
        let deep_2000 = format!(
            "<body style=\"background-color: #112233\">{}ok{}</body>",
            "<div>".repeat(2_000),
            "</div>".repeat(2_000)
        );
        let oversized = format!(
            "<body style=\"background-color: #112233\">{}</body>",
            "a".repeat(crate::html::MAX_HTML_PARSE_BYTES + 1)
        );
        let inline_svg = format!(
            "<body style=\"background-color: #1E1E1E\"><svg>{}</svg><p>Chart</p></body>",
            "<path d=\"M0 0L1 1\"/>".repeat(520)
        );

        run_on_512k_stack(move || {
            assert_eq!(
                get_background_color(&within_threshold),
                Some(0xFF11_2233_u32 as i32)
            );
            assert_eq!(get_background_color(&deep_600), None);
            assert_eq!(get_background_color(&deep_2000), None);
            assert_eq!(get_background_color(&oversized), None);
            assert_eq!(
                get_background_color(&inline_svg),
                Some(0xFF1E_1E1E_u32 as i32)
            );
        });
    }
}
