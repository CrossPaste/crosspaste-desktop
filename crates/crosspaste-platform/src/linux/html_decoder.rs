//! Decodes raw Linux clipboard `text/html` bytes into UTF-8 `String`, ported from Kotlin
//! `HtmlClipboardDecoder.kt`.
//!
//! Resolution order (most authoritative first):
//! 1. Leading BOM (`UTF-32BE`, `UTF-32LE`, `UTF-8`, `UTF-16BE`, `UTF-16LE`), stripped.
//! 2. In-document declaration (`<?xml ... encoding="...">` or `<meta ... charset=...>`).
//! 3. `known_charset` from the requested MIME target (e.g. `text/html;charset=UTF-16`), unless
//!    the label is implausible for the raw bytes (for example, AWT/JBR advertising
//!    `text/html;charset=UTF-16` while serving UTF-8 bytes without NULs).
//! 4. Statistical / content detection (`UTF-16` NUL-interleaving check, valid UTF-8, `chardetng`).
//! 5. UTF-8 lossy fallback.

use encoding_rs::Encoding;

/// Maximum prefix length scanned for `<?xml encoding>` / `<meta charset>` declarations.
const DECLARATION_SCAN_LIMIT: usize = 4096;

/// Decodes raw clipboard HTML `bytes` into a UTF-8 string.
pub fn decode(bytes: &[u8], known_charset: Option<&str>) -> String {
    if bytes.is_empty() {
        return String::new();
    }

    // 1. BOM
    if let Some(decoded) = decode_by_bom(bytes) {
        return decoded;
    }

    // 2. In-document declaration (`<?xml ... encoding=...>` or `<meta ... charset=...>`)
    if let Some(label) = extract_declared_charset(bytes)
        && let Some(decoded) = decode_with_label(bytes, &label)
    {
        return decoded;
    }

    // 3. Known charset from MIME parameter, if plausible for these bytes
    if let Some(label) = known_charset
        && is_plausible_label(label, bytes)
        && let Some(decoded) = decode_with_label(bytes, label)
    {
        return decoded;
    }

    // 4. Content detection: BOM-less UTF-16 with NUL-interleaved ASCII prefix
    if let Some(decoded) = decode_bomless_utf16(bytes) {
        return decoded;
    }

    // Valid UTF-8 is the overwhelmingly common default on desktop Linux.
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_owned();
    }

    // Statistical detection for non-UTF-8 legacy encodings (GBK, Shift_JIS, Windows-1252, etc.)
    let mut detector = chardetng::EncodingDetector::new();
    detector.feed(bytes, true);
    let encoding = detector.guess(None, true);
    let (decoded, _, _) = encoding.decode(bytes);
    decoded.into_owned()
}

/// Checks whether `charset_label` can plausibly describe `bytes`.
///
/// Mirrors Kotlin `HtmlClipboardDecoder.isPlausibleLabel`: an HTML payload starts with ASCII
/// (`<` or whitespace; BOMs were already handled), so real UTF-16/UTF-32 bytes carry a NUL in
/// the first two bytes. Rejecting wide-charset labels on NUL-free bytes avoids mojibake when
/// AWT/JBR advertises `text/html;charset=UTF-16` while serving UTF-8.
pub fn is_plausible_label(charset_label: &str, bytes: &[u8]) -> bool {
    let lower = charset_label.trim().to_ascii_lowercase();
    let is_wide = lower.starts_with("utf-16")
        || lower.starts_with("utf16")
        || lower == "unicode"
        || lower.starts_with("utf-32")
        || lower.starts_with("utf32");
    if !is_wide {
        return true;
    }
    bytes.len() < 2 || bytes[0] == 0 || bytes[1] == 0
}

fn decode_by_bom(bytes: &[u8]) -> Option<String> {
    if bytes.starts_with(&[0x00, 0x00, 0xFE, 0xFF]) {
        return Some(decode_utf32(&bytes[4..], true));
    }
    if bytes.starts_with(&[0xFF, 0xFE, 0x00, 0x00]) {
        return Some(decode_utf32(&bytes[4..], false));
    }
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return Some(String::from_utf8_lossy(&bytes[3..]).into_owned());
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        let (decoded, _, _) = encoding_rs::UTF_16BE.decode(&bytes[2..]);
        return Some(decoded.into_owned());
    }
    if bytes.starts_with(&[0xFF, 0xFE]) {
        let (decoded, _, _) = encoding_rs::UTF_16LE.decode(&bytes[2..]);
        return Some(decoded.into_owned());
    }
    None
}

fn decode_bomless_utf16(bytes: &[u8]) -> Option<String> {
    if bytes.len() < 4 || !bytes.len().is_multiple_of(2) {
        return None;
    }
    let b0 = bytes[0];
    let b1 = bytes[1];
    if b0 != 0 && b0.is_ascii() && b1 == 0 {
        let (decoded, _, _) = encoding_rs::UTF_16LE.decode(bytes);
        return Some(decoded.into_owned());
    }
    if b0 == 0 && b1 != 0 && b1.is_ascii() {
        let (decoded, _, _) = encoding_rs::UTF_16BE.decode(bytes);
        return Some(decoded.into_owned());
    }
    None
}

fn decode_with_label(bytes: &[u8], label: &str) -> Option<String> {
    let trimmed = label.trim().to_ascii_lowercase();
    match trimmed.as_str() {
        "utf-32" | "utf-32be" | "utf32" | "utf32be" => return Some(decode_utf32(bytes, true)),
        "utf-32le" | "utf32le" => return Some(decode_utf32(bytes, false)),
        "unicode" | "utf-16" | "utf16" => {
            if let Some(decoded) = decode_bomless_utf16(bytes) {
                return Some(decoded);
            }
            let (decoded, _, _) = encoding_rs::UTF_16LE.decode(bytes);
            return Some(decoded.into_owned());
        }
        _ => {}
    }
    let encoding = Encoding::for_label(trimmed.as_bytes())?;
    let (decoded, _, _) = encoding.decode(bytes);
    Some(decoded.into_owned())
}

fn decode_utf32(bytes: &[u8], big_endian: bool) -> String {
    let mut out = String::with_capacity(bytes.len() / 4);
    for chunk in bytes.as_chunks::<4>().0 {
        let code = if big_endian {
            u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]])
        } else {
            u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]])
        };
        out.push(char::from_u32(code).unwrap_or(char::REPLACEMENT_CHARACTER));
    }
    out
}

/// Scans the leading ASCII prefix for `<?xml ... encoding="...">` or `<meta ... charset=...>`.
fn extract_declared_charset(bytes: &[u8]) -> Option<String> {
    let limit = bytes.len().min(DECLARATION_SCAN_LIMIT);
    // Keep the scanned prefix strictly ASCII (1 byte per char) by mapping non-ASCII bytes to
    // spaces. XML/HTML tag names, attribute names, quotes, and IANA charset labels are all ASCII,
    // and keeping 1:1 byte-to-char indices prevents UTF-8 char-boundary panics when slicing.
    let head: String = bytes[..limit]
        .iter()
        .map(|&b| if b < 0x80 { b as char } else { ' ' })
        .collect();
    let lower = head.to_ascii_lowercase();

    if let Some(enc) = find_xml_encoding(&head, &lower) {
        return Some(enc);
    }
    find_meta_charset(&head, &lower)
}

fn find_xml_encoding(head: &str, lower: &str) -> Option<String> {
    let start = lower.find("<?xml")?;
    let end = lower[start..].find("?>").map(|i| start + i)?;
    let prolog = &head[start..end];
    let prolog_lower = &lower[start..end];
    let enc_idx = prolog_lower.find("encoding")?;
    if enc_idx > 0 && prolog_lower.as_bytes()[enc_idx - 1].is_ascii_alphanumeric() {
        return None;
    }
    extract_attr_value(&prolog[enc_idx + "encoding".len()..], true)
}

fn find_meta_charset(head: &str, lower: &str) -> Option<String> {
    let mut offset = 0;
    while let Some(rel) = lower[offset..].find("<meta") {
        let tag_start = offset + rel;
        let search_end = (tag_start + 256).min(head.len());
        let tag_end = lower[tag_start..search_end]
            .find('>')
            .map(|i| tag_start + i)
            .unwrap_or(search_end);
        let tag = &head[tag_start..tag_end];
        let tag_lower = &lower[tag_start..tag_end];
        if let Some(cs_idx) = tag_lower.find("charset")
            && let Some(val) = extract_attr_value(&tag[cs_idx + "charset".len()..], false)
        {
            return Some(val);
        }
        offset = tag_end.max(tag_start + 5);
    }
    None
}

fn extract_attr_value(after_key: &str, require_quotes: bool) -> Option<String> {
    let rest = after_key.trim_start();
    let rest = rest.strip_prefix('=')?.trim_start();
    let (value_src, quoted) = if let Some(s) = rest.strip_prefix('"') {
        (s, Some('"'))
    } else if let Some(s) = rest.strip_prefix('\'') {
        (s, Some('\''))
    } else if require_quotes {
        return None;
    } else {
        (rest, None)
    };
    let value_src = value_src.trim_start();
    let token: String = value_src
        .chars()
        .take_while(|&c| {
            if let Some(q) = quoted
                && c == q
            {
                return false;
            }
            c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | ':' | '.')
        })
        .collect();
    if token.is_empty() { None } else { Some(token) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_utf8_and_strips_bom() {
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice("<p>你好 CrossPaste</p>".as_bytes());
        assert_eq!(decode(&bytes, None), "<p>你好 CrossPaste</p>");
    }

    #[test]
    fn decodes_utf16_le_and_be_with_bom() {
        let sample = "<p>中文</p>";
        let mut le = vec![0xFF, 0xFE];
        for unit in sample.encode_utf16() {
            le.extend_from_slice(&unit.to_le_bytes());
        }
        assert_eq!(decode(&le, None), sample);

        let mut be = vec![0xFE, 0xFF];
        for unit in sample.encode_utf16() {
            be.extend_from_slice(&unit.to_be_bytes());
        }
        assert_eq!(decode(&be, None), sample);
    }

    #[test]
    fn rejects_lying_utf16_label_on_utf8_bytes() {
        let utf8 = "<p>你好世界</p>".as_bytes();
        assert!(!is_plausible_label("utf-16", utf8));
        assert_eq!(decode(utf8, Some("utf-16")), "<p>你好世界</p>");
    }

    #[test]
    fn honors_meta_charset_gbk_declaration() {
        let (encoded, _, _) = encoding_rs::GBK.encode("<meta charset=\"gbk\"><p>中文测试</p>");
        assert_eq!(
            decode(&encoded, Some("utf-8")),
            "<meta charset=\"gbk\"><p>中文测试</p>"
        );
    }

    #[test]
    fn ignores_charset_text_outside_meta_tag() {
        let html = "<p>Example text mentioning charset=gbk in prose: 你好</p>";
        assert_eq!(decode(html.as_bytes(), None), html);
    }

    #[test]
    fn decodes_bomless_utf16le_when_nul_interleaved() {
        let sample = "<span>Hi 你好</span>";
        let mut bytes = Vec::new();
        for unit in sample.encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        assert_eq!(decode(&bytes, Some("utf-16le")), sample);
        assert_eq!(decode(&bytes, None), sample);
    }

    #[test]
    fn meta_tag_followed_by_non_ascii_bytes_does_not_panic() {
        // Construct payloads with `<meta` followed by multi-byte UTF-8 CJK/emoji text across
        // every odd/even offset around the 256-byte scan window so any char-boundary slicing bug
        // would immediately panic.
        for pad in 0..8 {
            let prefix = " ".repeat(pad);
            let long_cjk = "中文测试🚀".repeat(80);
            let html = format!("{prefix}<meta name=\"desc\" content=\"{long_cjk}\"><p>正文</p>");
            assert_eq!(decode(html.as_bytes(), None), html);
        }

        let utf8_meta = format!(
            "<meta name=\"title\" content=\"{}\" charset=\"utf-8\"><p>你好</p>",
            "测试".repeat(20)
        );
        assert_eq!(decode(utf8_meta.as_bytes(), None), utf8_meta);
    }
}
