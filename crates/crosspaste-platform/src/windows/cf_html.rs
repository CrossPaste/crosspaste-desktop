//! Microsoft HTML Clipboard Format (`HTML Format` / `CF_HTML`) parser and encoder.
//!
//! Implemented directly from the public Microsoft HTML Clipboard Format specification:
//! <https://learn.microsoft.com/en-us/windows/win32/dataxchg/html-clipboard-format>.
//!
//! A `CF_HTML` payload is UTF-8 text consisting of an ASCII description header (`Version:`,
//! `StartHTML:`, `EndHTML:`, `StartFragment:`, `EndFragment:`, optional `StartSelection:`,
//! `EndSelection:`, `SourceURL:`) with byte offsets from the start of the buffer, followed by
//! the HTML context containing `<!--StartFragment-->` and `<!--EndFragment-->`.

const START_FRAGMENT_MARKER: &str = "<!--StartFragment-->";
const END_FRAGMENT_MARKER: &str = "<!--EndFragment-->";

/// Unwraps a Windows `CF_HTML` clipboard payload into its HTML string.
///
/// Prefers the `[StartHTML..EndHTML]` byte range (matching the full HTML document CrossPaste
/// stores across platforms), falling back to `[StartFragment..EndFragment]`, then to the first
/// `<` when a header is malformed, or the raw UTF-8 text when no `CF_HTML` header is present.
pub fn decode_cf_html(raw: &[u8]) -> Option<String> {
    // Windows global memory blocks may include a NUL terminator and allocator padding.
    let end_at_nul = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
    let bytes = &raw[..end_at_nul];
    if bytes.is_empty() {
        return None;
    }

    if starts_with_ignore_ascii_case(bytes, b"Version:") {
        let header = parse_header(bytes);
        if let Some((start_html, end_html)) =
            resolve_offset_range(bytes.len(), header.start_html, header.end_html)
        {
            let html_slice = &bytes[start_html..end_html];
            if html_slice.is_empty() {
                return None;
            }
            // Some Windows sources (e.g. OpenOffice/LibreOffice Writer) indicate the selected
            // fragment solely via `StartFragment`/`EndFragment` byte offsets without embedding
            // `<!--StartFragment-->` / `<!--EndFragment-->` comments in the HTML. Preserve those
            // boundaries as standard CF_HTML comments so re-encoding on paste keeps the exact
            // fragment instead of expanding to the entire document.
            if let Some((start_frag, end_frag)) =
                resolve_offset_range(bytes.len(), header.start_fragment, header.end_fragment)
                && start_frag >= start_html
                && end_frag <= end_html
                && !contains_bytes(html_slice, START_FRAGMENT_MARKER.as_bytes())
                && !contains_bytes(html_slice, END_FRAGMENT_MARKER.as_bytes())
            {
                let rel_start = start_frag - start_html;
                let rel_end = end_frag - start_html;
                let mut with_markers = Vec::with_capacity(
                    html_slice.len() + START_FRAGMENT_MARKER.len() + END_FRAGMENT_MARKER.len(),
                );
                with_markers.extend_from_slice(&html_slice[..rel_start]);
                with_markers.extend_from_slice(START_FRAGMENT_MARKER.as_bytes());
                with_markers.extend_from_slice(&html_slice[rel_start..rel_end]);
                with_markers.extend_from_slice(END_FRAGMENT_MARKER.as_bytes());
                with_markers.extend_from_slice(&html_slice[rel_end..]);
                return Some(String::from_utf8_lossy(&with_markers).into_owned());
            }
            return Some(String::from_utf8_lossy(html_slice).into_owned());
        }

        let fallback = slice_from_offsets(bytes, header.start_fragment, header.end_fragment)
            .or_else(|| bytes.iter().position(|&b| b == b'<').map(|i| &bytes[i..]))
            .unwrap_or(bytes);
        if fallback.is_empty() {
            return None;
        }
        return Some(String::from_utf8_lossy(fallback).into_owned());
    }

    Some(String::from_utf8_lossy(bytes).into_owned())
}

/// Wraps an HTML string into a NUL-terminated Windows `CF_HTML` (`HTML Format`) UTF-8 payload.
pub fn encode_cf_html(html: &str) -> Vec<u8> {
    let has_html_tag = contains_ascii_case_insensitive(html, "<html");
    let has_body_tag = contains_ascii_case_insensitive(html, "<body");
    let has_start_marker = html.contains(START_FRAGMENT_MARKER);
    let has_end_marker = html.contains(END_FRAGMENT_MARKER);

    let (prefix, suffix): (&str, &str) = if has_html_tag {
        ("", "")
    } else if has_body_tag {
        ("<html>", "</html>")
    } else if has_start_marker && has_end_marker {
        ("<html><body>", "</body></html>")
    } else {
        (
            "<html><body><!--StartFragment-->",
            "<!--EndFragment--></body></html>",
        )
    };

    // Fixed-width 10-digit offsets make the header byte length constant (105 bytes for <= 10 GiB).
    let header_len = format_cf_html_header(0, 0, 0, 0).len();
    let start_html = header_len;
    let body_start = start_html + prefix.len();
    let html_bytes = html.as_bytes();
    let end_html = body_start + html_bytes.len() + suffix.len();

    let start_fragment = if let Some(pos) = html.find(START_FRAGMENT_MARKER) {
        body_start + pos + START_FRAGMENT_MARKER.len()
    } else {
        body_start
    };

    let end_fragment = if let Some(pos) = html.find(END_FRAGMENT_MARKER) {
        body_start + pos
    } else {
        body_start + html_bytes.len()
    };

    let header = format_cf_html_header(start_html, end_html, start_fragment, end_fragment);
    debug_assert_eq!(header.len(), header_len);

    let mut out = Vec::with_capacity(end_html + 1);
    out.extend_from_slice(header.as_bytes());
    out.extend_from_slice(prefix.as_bytes());
    out.extend_from_slice(html_bytes);
    out.extend_from_slice(suffix.as_bytes());
    out.push(0); // NUL terminator for CF_HTML clipboard consumers.
    out
}

fn format_cf_html_header(
    start_html: usize,
    end_html: usize,
    start_fragment: usize,
    end_fragment: usize,
) -> String {
    format!(
        "Version:0.9\r\n\
         StartHTML:{start_html:010}\r\n\
         EndHTML:{end_html:010}\r\n\
         StartFragment:{start_fragment:010}\r\n\
         EndFragment:{end_fragment:010}\r\n"
    )
}

#[derive(Default)]
struct CfHtmlHeader {
    start_html: Option<isize>,
    end_html: Option<isize>,
    start_fragment: Option<isize>,
    end_fragment: Option<isize>,
}

fn parse_header(bytes: &[u8]) -> CfHtmlHeader {
    let mut header = CfHtmlHeader::default();
    let mut offset = 0;

    // Scan at most 4 KiB of ASCII header lines; real headers are ~100-300 bytes.
    let limit = bytes.len().min(4096);
    while offset < limit {
        let line_end = bytes[offset..limit]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(limit, |pos| offset + pos);
        let mut line = &bytes[offset..line_end];
        if line.ends_with(b"\r") {
            line = &line[..line.len() - 1];
        }
        offset = (line_end + 1).min(limit);

        if line.is_empty() || line.starts_with(b"<") {
            break;
        }
        let Some(colon) = line.iter().position(|&b| b == b':') else {
            break;
        };
        let key = &line[..colon];
        let value = std::str::from_utf8(&line[colon + 1..]).ok().map(str::trim);
        let Some(value) = value else {
            continue;
        };

        if key.eq_ignore_ascii_case(b"StartHTML") {
            header.start_html = value.parse().ok();
        } else if key.eq_ignore_ascii_case(b"EndHTML") {
            header.end_html = value.parse().ok();
        } else if key.eq_ignore_ascii_case(b"StartFragment") {
            header.start_fragment = value.parse().ok();
        } else if key.eq_ignore_ascii_case(b"EndFragment") {
            header.end_fragment = value.parse().ok();
        }
    }

    header
}

fn resolve_offset_range(
    len: usize,
    start: Option<isize>,
    end: Option<isize>,
) -> Option<(usize, usize)> {
    let start = usize::try_from(start?).ok()?;
    if start >= len {
        return None;
    }
    let end = match end.and_then(|v| usize::try_from(v).ok()) {
        Some(end) if end > start => end.min(len),
        Some(_) => return None,
        None => len,
    };
    Some((start, end))
}

fn slice_from_offsets(bytes: &[u8], start: Option<isize>, end: Option<isize>) -> Option<&[u8]> {
    let (start, end) = resolve_offset_range(bytes.len(), start, end)?;
    Some(&bytes[start..end])
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    haystack.windows(needle.len()).any(|w| w == needle)
}

fn starts_with_ignore_ascii_case(bytes: &[u8], prefix: &[u8]) -> bool {
    bytes
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

fn contains_ascii_case_insensitive(haystack: &str, needle: &str) -> bool {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() {
        return true;
    }
    h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_and_decodes_fragment_with_utf8_offsets() {
        let raw = encode_cf_html("<b>你好 CrossPaste 🎉</b>");
        assert_eq!(raw.last(), Some(&0));

        let text = std::str::from_utf8(&raw[..raw.len() - 1]).unwrap();
        assert!(text.starts_with("Version:0.9\r\nStartHTML:"));

        let decoded = decode_cf_html(&raw).unwrap();
        assert_eq!(
            decoded,
            "<html><body><!--StartFragment--><b>你好 CrossPaste 🎉</b><!--EndFragment--></body></html>"
        );
    }

    #[test]
    fn preserves_existing_full_html_document_on_encode() {
        let doc = "<html><body><!--StartFragment--><p>Hi</p><!--EndFragment--></body></html>";
        let raw = encode_cf_html(doc);
        let decoded = decode_cf_html(&raw).unwrap();
        assert_eq!(decoded, doc);
    }

    #[test]
    fn decodes_fragment_only_cf_html_when_start_html_is_minus_one() {
        let payload = concat!(
            "Version:1.0\r\n",
            "StartHTML:-1\r\n",
            "EndHTML:-1\r\n",
            "StartFragment:0000000089\r\n",
            "EndFragment:0000000099\r\n",
            "<b>abc</b>\0"
        );
        assert_eq!(
            decode_cf_html(payload.as_bytes()).as_deref(),
            Some("<b>abc</b>")
        );
    }

    #[test]
    fn decodes_headerless_html_and_strips_nul_padding() {
        assert_eq!(
            decode_cf_html(b"<div>plain</div>\0\0\0").as_deref(),
            Some("<div>plain</div>")
        );
        assert_eq!(decode_cf_html(b"\0\0"), None);
    }

    #[test]
    fn preserves_offset_only_fragment_selection_across_round_trip() {
        let doc = "<html><body><p>before</p><b>selected</b><p>after</p></body></html>";
        let frag = "<b>selected</b>";
        let header_len = format_cf_html_header(0, 0, 0, 0).len();
        let frag_rel_start = doc.find(frag).unwrap();
        let frag_rel_end = frag_rel_start + frag.len();

        let header = format_cf_html_header(
            header_len,
            header_len + doc.len(),
            header_len + frag_rel_start,
            header_len + frag_rel_end,
        );
        let mut original = Vec::new();
        original.extend_from_slice(header.as_bytes());
        original.extend_from_slice(doc.as_bytes());
        original.push(0);

        let decoded = decode_cf_html(&original).unwrap();
        assert_eq!(
            decoded,
            "<html><body><p>before</p><!--StartFragment--><b>selected</b><!--EndFragment--><p>after</p></body></html>"
        );

        let reencoded = encode_cf_html(&decoded);
        let reencoded_no_nul = &reencoded[..reencoded.len() - 1];
        let reencoded_header = parse_header(reencoded_no_nul);
        let round_trip_frag = slice_from_offsets(
            reencoded_no_nul,
            reencoded_header.start_fragment,
            reencoded_header.end_fragment,
        )
        .unwrap();
        assert_eq!(std::str::from_utf8(round_trip_frag).unwrap(), frag);
    }
}
