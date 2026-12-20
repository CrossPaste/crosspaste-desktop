//! Whether a text paste also gets a URL item next to it (`GenerateUrlPlugin`).
//!
//! The desktop's rule is that `java.net.URI(value).toURL()` does not throw; this uses the `url`
//! crate, which implements the WHATWG URL standard, behind the checks the desktop relies on: a
//! protocol whitelist (only the handlers CrossPaste ships), and RFC 2396's character rules, which
//! the crate does not apply because WHATWG percent-encodes what RFC 2396 forbids. The two rules
//! still differ on malformed and exotic input (see `docs/rewrite/divergences/capture.md`).
//! `kotlin_pasteboard_golden.json` `urls` keeps Kotlin's answers, and
//! `kotlin_pasteboard_golden.rs` pins both sides.

use url::Url;

/// The protocols the desktop has a handler for. A text with any other scheme is not a URL item,
/// so `javascript:`, `data:`, `tel:`, and application schemes cannot slip in.
const HANDLED_PROTOCOLS: [&str; 8] = [
    "ftp", "http", "https", "jmod", "jrt", "file", "jar", "mailto",
];

/// RFC 2396 section 2.4.3 "Excluded US-ASCII Characters": the `delims` and `unwise` sets, minus
/// `#` and `%` (checked by [`has_valid_syntax`]) and `[`/`]` (RFC 2732 made them reserved for
/// IPv6 literals).
const EXCLUDED: [char; 9] = ['<', '>', '"', '{', '}', '|', '\\', '^', '`'];

/// The character rules of an RFC 2396 URI reference that the `url` crate does not enforce:
/// whitespace and controls (including the Unicode spaces), the excluded characters, `%` only as
/// the start of a two-hex-digit escape, and at most one `#` (the fragment delimiter).
fn has_valid_syntax(value: &str) -> bool {
    let mut chars = value.chars();
    let mut fragment = false;
    while let Some(c) = chars.next() {
        if c.is_whitespace() || c.is_control() || EXCLUDED.contains(&c) {
            return false;
        }
        match c {
            '%' => {
                let escape = (chars.next(), chars.next());
                if !matches!(escape, (Some(h), Some(l)) if h.is_ascii_hexdigit() && l.is_ascii_hexdigit())
                {
                    return false;
                }
            }
            '#' if fragment => return false,
            '#' => fragment = true,
            _ => {}
        }
    }
    true
}

/// `DesktopUrlUtils.isValidUrl`, close enough for the URL-item heuristic.
pub fn is_valid_url(value: &str) -> bool {
    if !has_valid_syntax(value) {
        return false;
    }
    match Url::parse(value) {
        Ok(url) => HANDLED_PROTOCOLS.contains(&url.scheme()),
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::is_valid_url;

    /// The checks the `url` crate does not make: only the shipped protocols are URLs, and RFC
    /// 2396's character rules hold everywhere (the crate would percent-encode the offenders).
    #[test]
    fn rejects_unhandled_protocols_and_rfc_2396_violations() {
        assert!(!is_valid_url("javascript:alert(1)"));
        assert!(!is_valid_url("data:text/plain,hi"));
        assert!(!is_valid_url("tel:+123456"));
        assert!(!is_valid_url("urn:isbn:0451450523"));
        assert!(!is_valid_url("custom-scheme://x"));
        assert!(!is_valid_url("https://example.com/a b"));
        assert!(!is_valid_url("  https://example.com  "));
        assert!(!is_valid_url("https://example.com/a\u{0}b"));
        assert!(!is_valid_url("https://example.com/{id}"));
        assert!(!is_valid_url("https://example.com/a\"b"));
        assert!(!is_valid_url("http:\\\\example.com\\a"));
        assert!(!is_valid_url("https://example.com/%"));
        assert!(!is_valid_url("https://example.com/%2"));
        assert!(!is_valid_url("https://example.com/%zz"));
        assert!(!is_valid_url("https://example.com/#a#b"));
        assert!(is_valid_url("https://example.com/a%20b"));
        assert!(is_valid_url("https://example.com/?q=[1]#top"));
        assert!(is_valid_url("file:///tmp/a.txt"));
        assert!(is_valid_url("mailto:someone@example.com"));
    }
}
