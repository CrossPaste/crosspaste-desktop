//! The last segment of a URI reference's path, as Kotlin `DesktopImageTypePlugin` names an image
//! copied from a web page: `java.net.URI(src).path` with the trailing slash removed, after the
//! last `/`. Implemented from RFC 2396 and RFC 2732, which `java.net.URI` follows: a reference
//! that is not RFC 2396/2732 syntax (a space, an excluded character, `[`/`]` outside an IPv6
//! authority or query/fragment, a bad escape) has no name, an opaque URI (`data:`, `mailto:`) has
//! no path, and escapes in the path are decoded as UTF-8.

/// RFC 2396 section 2.4.3 `delims` and `unwise`, minus `%` and `#` (checked in [`is_valid`]);
/// RFC 2732 allows `[` and `]` in an IPv6 authority, query, or fragment, so [`uri_path`] checks
/// them per component.
const EXCLUDED: [char; 9] = ['<', '>', '"', '{', '}', '|', '\\', '^', '`'];

/// Characters `java.net.URI` rejects anywhere: controls, spaces (including the Unicode space
/// separators), and the excluded ones; `%` must start a two-hex-digit escape, and there is at
/// most one `#`.
fn is_valid(value: &str) -> bool {
    let mut chars = value.chars();
    let mut fragment = false;
    while let Some(c) = chars.next() {
        if c.is_control() || c.is_whitespace() || EXCLUDED.contains(&c) {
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

/// The scheme's length, when `value` starts with `alpha *( alpha | digit | "+" | "-" | "." ) ":"`.
fn scheme_len(value: &str) -> Option<usize> {
    let colon = value.find(':')?;
    let scheme = &value[..colon];
    let mut chars = scheme.chars();
    let first = chars.next()?;
    (first.is_ascii_alphabetic()
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')))
    .then_some(colon)
}

fn percent_decode(path: &str) -> String {
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(byte) = path
                .get(i + 1..i + 3)
                .and_then(|hex| u8::from_str_radix(hex, 16).ok())
        {
            out.push(byte);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// RFC 2732 allows `[` and `]` in an authority only around an IPv6 literal host (after optional
/// `userinfo@` and before optional `:port`), with an optional `%25zone` scope id.
fn has_valid_authority_brackets(authority: &str) -> bool {
    if !authority.contains(['[', ']']) {
        return true;
    }
    let (userinfo, host_port) = authority.rsplit_once('@').unwrap_or(("", authority));
    if userinfo.contains(['[', ']']) {
        return false;
    }
    let Some(rest) = host_port.strip_prefix('[') else {
        return false;
    };
    let Some((ipv6, port_part)) = rest.split_once(']') else {
        return false;
    };
    if ipv6.contains('[') || port_part.contains(['[', ']']) {
        return false;
    }
    if let Some(port) = port_part.strip_prefix(':') {
        if !port.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
    } else if !port_part.is_empty() {
        return false;
    }
    let addr = match ipv6.split_once("%25") {
        Some((addr, zone)) if !zone.is_empty() => addr,
        Some(_) => return false,
        None => ipv6,
    };
    addr.parse::<std::net::Ipv6Addr>().is_ok()
}

/// `java.net.URI(value).getPath()`, or `None` for an invalid or opaque URI.
pub fn uri_path(value: &str) -> Option<String> {
    if !is_valid(value) {
        return None;
    }
    let mut rest = value;
    if let Some(len) = scheme_len(value) {
        rest = &value[len + 1..];
        if !rest.starts_with('/') {
            return None;
        }
    }
    let rest = rest.split('#').next().unwrap_or_default();
    let rest = rest.split('?').next().unwrap_or_default();
    let path = match rest.strip_prefix("//") {
        Some(authority_and_path) => {
            let (authority, path) = match authority_and_path.find('/') {
                Some(slash) => (&authority_and_path[..slash], &authority_and_path[slash..]),
                None => (authority_and_path, ""),
            };
            if !has_valid_authority_brackets(authority) {
                return None;
            }
            path
        }
        None => rest,
    };
    if path.contains(['[', ']']) {
        return None;
    }
    Some(percent_decode(path))
}

/// Kotlin `getLastPathSegment`.
pub fn last_path_segment(value: &str) -> Option<String> {
    let path = uri_path(value)?;
    let path = path.strip_suffix('/').unwrap_or(&path);
    if path.is_empty() || path == "/" {
        return None;
    }
    Some(path.rsplit('/').next().unwrap_or(path).to_owned())
}

/// Converts an absolute local file path to a `file://` URL string (matching Kotlin
/// `File.toURI().toURL()`). Returns `None` for relative or non-representable paths.
pub fn file_path_to_url(path: &std::path::Path) -> Option<String> {
    url::Url::from_file_path(path).ok().map(String::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn last_segments() {
        for (src, expected) in [
            ("https://example.com/a/photo.jpg?x=1", Some("photo.jpg")),
            ("https://example.com/a.png?next=/b/c.jpg", Some("a.png")),
            ("https://example.com/a.png#frag/ment.jpg?x=1", Some("a.png")),
            ("https://example.com/pictures/cat", Some("cat")),
            ("https://example.com/j/k/", Some("k")),
            ("https://example.com/l/a%3Ab%7Cc.png", Some("a:b|c.png")),
            ("https://example.com/l/a%2Fb.png", Some("b.png")),
            ("https://example.com/a%5B1%5D.png", Some("a[1].png")),
            ("https://example.com/%E4%BD%A0.png", Some("你.png")),
            ("http://[::1]/a.png", Some("a.png")),
            ("http://[::1]:8080/dir/a.png", Some("a.png")),
            ("http://user@[::1]:8080/a.png", Some("a.png")),
            ("http://[fe80::1%25en0]/a.png", Some("a.png")),
            ("//[::1]/a.png", Some("a.png")),
            ("//example.com/dir/pic.webp", Some("pic.webp")),
            ("file:///Users/a/b.png", Some("b.png")),
            ("m/n.png", Some("n.png")),
            ("n.png#frag", Some("n.png")),
            ("/root.png", Some("root.png")),
            ("https://example.com/a.png?q=[1]#f[1]", Some("a.png")),
            ("https://example.com/a[1].png", None),
            ("/a[1].png", None),
            ("http://[::1]x/a.png", None),
            ("http://[bad]/a.png", None),
            ("http://u[1]@[::1]/a.png", None),
            ("data:image/png;base64,AAAA", None),
            ("mailto:someone@example.com", None),
            ("javascript:void(0)", None),
            ("urn:isbn:0451450523", None),
            ("https://exa mple.com/o p.png", None),
            ("https://example.com/\u{00A0}.png", None),
            ("https://example.com/\x00.png", None),
            ("https://example.com", None),
            ("https://example.com/", None),
            ("//example.com", None),
            ("//example.com/", None),
            ("/", None),
            ("", None),
            ("https://example.com/a%zz.png", None),
            ("https://example.com/a%2", None),
            ("https://example.com/a%", None),
            ("https://example.com/a.png#1#2", None),
            ("https://example.com/a|b.png", None),
        ] {
            assert_eq!(last_path_segment(src).as_deref(), expected, "{src}");
        }
    }

    #[test]
    fn uri_paths_distinguish_empty_root_and_opaque() {
        assert_eq!(uri_path("https://example.com").as_deref(), Some(""));
        assert_eq!(uri_path("https://example.com/").as_deref(), Some("/"));
        assert_eq!(
            uri_path("file:/tmp/a%20b.png").as_deref(),
            Some("/tmp/a b.png")
        );
        assert_eq!(uri_path("data:text/plain,hi"), None);
    }
}
