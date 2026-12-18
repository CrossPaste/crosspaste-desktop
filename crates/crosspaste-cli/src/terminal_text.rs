//! Text from the network shown on the operator's terminal.
//!
//! Peer names and IDs arrive from the LAN and are only length-checked, so printed as is they
//! could carry escape sequences the terminal would act on (OSC 52 writes the clipboard, others
//! retitle or redraw the window) or bidi overrides that make the line read differently. The UI
//! renders text and needs none of this; the interim headless commands print to a terminal.

use std::borrow::Cow;

/// `text` with every control character and bidi formatting character escaped as `\u{..}`.
/// Ordinary Unicode, such as a CJK device name, is kept.
pub fn terminal_safe(text: &str) -> Cow<'_, str> {
    if !text.chars().any(needs_escape) {
        return Cow::Borrowed(text);
    }
    let mut safe = String::with_capacity(text.len());
    for c in text.chars() {
        if needs_escape(c) {
            safe.extend(c.escape_unicode());
        } else {
            safe.push(c);
        }
    }
    Cow::Owned(safe)
}

fn needs_escape(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            // Arabic letter mark, LRM/RLM, the embeddings and overrides, the isolates.
            '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_ordinary_names() {
        for name in [
            "Geek's MacBook",
            "张三的 Mac",
            "Pixel 8a \"work\"",
            "naïve ✓",
        ] {
            assert!(matches!(terminal_safe(name), Cow::Borrowed(n) if n == name));
        }
    }

    #[test]
    fn escapes_terminal_controls() {
        assert_eq!(
            terminal_safe("x\x1b]52;c;aGk=\x07y"),
            "x\\u{1b}]52;c;aGk=\\u{7}y"
        );
        assert_eq!(
            terminal_safe("a\nb\rc\td\u{9b}"),
            "a\\u{a}b\\u{d}c\\u{9}d\\u{9b}"
        );
    }

    #[test]
    fn escapes_bidi_formatting() {
        assert_eq!(terminal_safe("evil\u{202e}gpj.exe"), "evil\\u{202e}gpj.exe");
        assert_eq!(terminal_safe("\u{2066}x\u{2069}"), "\\u{2066}x\\u{2069}");
    }
}
