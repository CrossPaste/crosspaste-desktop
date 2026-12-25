//! Bounded RTF preview truncation, default font-size injection, and RTF-to-RichText parsing.

use std::collections::HashMap;

use encoding_rs::Encoding;

use crate::rich_text::{RichTextDocument, RichTextParagraph, RichTextRun, RichTextStyle};

pub const RICH_TEXT_MAX_RTF_INPUT_BYTES: u32 = 2 * 1024 * 1024;
pub const RTF_PREVIEW_MAX_HEADER_BYTES: u32 = 64 * 1024;
pub const RTF_PREVIEW_MAX_OUTPUT_BYTES: u32 = 48 * 1024;
const RTF_PREVIEW_FAST_PATH_BYTES: usize = 16 * 1024;

// =============================================================================
// Bounded RTF Preview Truncator & Font-Size Injector (ported from macOS `RtfPreviewTruncator`)
// =============================================================================

const RTF_HEADER_DESTINATIONS: &[&str] = &[
    "fonttbl",
    "colortbl",
    "expandedcolortbl",
    "stylesheet",
    "listtable",
    "listoverridetable",
    "revtbl",
    "rsidtbl",
    "generator",
    "filetbl",
    "pgdsctbl",
];

const RTF_SKIPPED_DESTINATIONS: &[&str] = &[
    "pict",
    "object",
    "shppict",
    "nonshppict",
    "themedata",
    "colorschememapping",
    "datastore",
    "latentstyles",
    "mmathpr",
    "xmlnstbl",
    "header",
    "footer",
    "headerl",
    "headerr",
    "headerf",
    "footerl",
    "footerr",
    "footerf",
    "info",
    "listpicture",
];

const RTF_LINE_BREAK_WORDS: &[&str] = &["par", "line", "row", "page", "column"];

const RTF_VISIBLE_SYMBOL_WORDS: &[&str] = &[
    "tab",
    "emdash",
    "endash",
    "lquote",
    "rquote",
    "ldblquote",
    "rdblquote",
    "bullet",
];

const RTF_HEADER_CHARSET_WORDS: &[&str] = &["ansi", "mac", "pc", "pca", "ansicpg", "deff", "uc"];

/// Returns whether an RTF payload explicitly declares a font table (`\fonttbl`).
pub fn rtf_has_explicit_font_table(rtf: &str) -> bool {
    rtf.contains("\\fonttbl")
}

/// Injects a document-default `\fs<halfPoints>` right after the RTF header prefix (and after
/// `\plain` resets in the body) so runs without an explicit `\fs` inherit `font_size` while any
/// explicit `\fs<N>` overrides it according to standard RTF scoping rules.
pub fn inject_rtf_default_font_size(rtf: &str, font_size: f64) -> String {
    let half_points = (font_size * 2.0).round().max(2.0) as i32;
    let fs_tag = format!("\\fs{half_points}");
    let fs_bytes = fs_tag.as_bytes();
    let bytes = rtf.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() + 64);

    let mut i = 0usize;
    let mut depth = 0usize;
    let mut injected_root_default = false;
    let mut saw_rtf_header = false;

    while i < bytes.len() {
        let b = bytes[i];
        if b == b'{' {
            if saw_rtf_header && !injected_root_default && depth == 1 {
                out.extend_from_slice(fs_bytes);
                injected_root_default = true;
            }
            if depth >= 1
                && let Some((dest_word, _)) = peek_rtf_group_destination(bytes, i + 1)
                && contains_ascii_ci(RTF_HEADER_DESTINATIONS, dest_word)
                && let Some(after_group) = skip_rtf_balanced_group(bytes, i)
            {
                out.extend_from_slice(&bytes[i..after_group]);
                i = after_group;
                continue;
            }
            depth += 1;
            out.push(b);
            i += 1;
            continue;
        }

        if b == b'}' {
            depth = depth.saturating_sub(1);
            out.push(b);
            i += 1;
            continue;
        }

        if b == b'\\' && i + 1 < bytes.len() {
            let next = bytes[i + 1];
            if next.is_ascii_alphabetic() {
                let word_start = i + 1;
                let mut j = word_start;
                while j < bytes.len() && bytes[j].is_ascii_alphabetic() {
                    j += 1;
                }
                let word = std::str::from_utf8(&bytes[word_start..j]).unwrap_or("");
                let param_start = j;
                if j < bytes.len() && bytes[j] == b'-' {
                    j += 1;
                }
                while j < bytes.len() && bytes[j].is_ascii_digit() {
                    j += 1;
                }
                let param_bytes = &bytes[param_start..j];
                let had_space_delimiter = j < bytes.len() && bytes[j] == b' ';
                let token_end = if had_space_delimiter { j + 1 } else { j };

                if word.eq_ignore_ascii_case("bin")
                    && let Some(after_bin) =
                        skip_rtf_binary_payload(param_bytes, token_end, bytes.len())
                {
                    out.extend_from_slice(&bytes[i..after_bin]);
                    i = after_bin;
                    continue;
                }

                if word.eq_ignore_ascii_case("rtf") && depth == 1 {
                    saw_rtf_header = true;
                    out.extend_from_slice(&bytes[i..token_end]);
                    i = token_end;
                    continue;
                }

                if saw_rtf_header && !injected_root_default && depth == 1 {
                    if contains_ascii_ci(RTF_HEADER_CHARSET_WORDS, word) {
                        out.extend_from_slice(&bytes[i..token_end]);
                        i = token_end;
                        continue;
                    }
                    out.extend_from_slice(fs_bytes);
                    injected_root_default = true;
                }

                if word.eq_ignore_ascii_case("plain") {
                    out.extend_from_slice(&bytes[i..j]);
                    out.extend_from_slice(fs_bytes);
                    if had_space_delimiter
                        || (token_end < bytes.len()
                            && !matches!(bytes[token_end], b'\\' | b'{' | b'}'))
                    {
                        out.push(b' ');
                    }
                    i = token_end;
                    continue;
                }

                out.extend_from_slice(&bytes[i..token_end]);
                i = token_end;
                continue;
            }

            if saw_rtf_header && !injected_root_default && depth == 1 {
                out.extend_from_slice(fs_bytes);
                injected_root_default = true;
            }
            out.push(b);
            out.push(next);
            i += 2;
            continue;
        }

        if saw_rtf_header && !injected_root_default && depth == 1 && !b.is_ascii_whitespace() {
            out.extend_from_slice(fs_bytes);
            out.push(b' ');
            injected_root_default = true;
        }

        out.push(b);
        i += 1;
    }

    String::from_utf8_lossy(&out).into_owned()
}

/// Produces a compact, syntactically balanced RTF document bounded to `max_lines` / `max_chars`
/// while preserving header font/color tables (up to [`RTF_PREVIEW_MAX_HEADER_BYTES`]) separately
/// from the body budget (`max_bytes`), and skipping heavy binary destinations (`\pict`, `\object`).
pub fn truncate_rtf_for_preview(
    rtf: &str,
    max_lines: usize,
    max_chars: usize,
    max_bytes: usize,
) -> Option<String> {
    let bytes = rtf.as_bytes();
    if bytes.is_empty() || bytes.len() > RICH_TEXT_MAX_RTF_INPUT_BYTES as usize {
        return None;
    }

    let mut start = 0usize;
    while start < bytes.len() && bytes[start].is_ascii_whitespace() {
        start += 1;
    }
    if start >= bytes.len() || bytes[start] != b'{' {
        return None;
    }

    if bytes.len() <= RTF_PREVIEW_FAST_PATH_BYTES
        && !rtf.contains("\\pict")
        && !rtf.contains("\\object")
        && !rtf.contains("\\bin")
    {
        return Some(rtf.to_owned());
    }

    let font_encodings = parse_rtf_font_encodings(rtf);
    #[derive(Clone, Copy)]
    struct RtfTruncateState {
        uc_skip: usize,
        font_encoding: Option<&'static Encoding>,
    }
    let mut state_stack: Vec<RtfTruncateState> = Vec::new();
    let mut state = RtfTruncateState {
        uc_skip: 1,
        font_encoding: None,
    };
    let mut doc_encoding: Option<&'static Encoding> = Some(encoding_rs::WINDOWS_1252);
    let mut default_font_encoding: Option<&'static Encoding> = None;
    let mut skip_fallback = 0usize;
    let mut pending_high_surrogate_mark: Option<usize> = None;

    let max_header_bytes = RTF_PREVIEW_MAX_HEADER_BYTES as usize;
    let max_total_bytes = max_header_bytes.saturating_add(max_bytes);
    let mut out = Vec::with_capacity(bytes.len().min(max_bytes.saturating_add(256)));

    let mut i = start;
    let mut depth = 0usize;
    let mut visible_chars = 0usize;
    let mut line_count = 0usize;
    let mut header_bytes = 0usize;
    let mut body_start_out_count: Option<usize> = None;
    let mut truncated_early = false;

    while i < bytes.len() {
        if out.len() >= max_total_bytes {
            truncated_early = true;
            break;
        }
        if let Some(body_start) = body_start_out_count {
            let body_bytes = out.len() - body_start;
            if body_bytes >= max_bytes {
                truncated_early = true;
                break;
            }
            if skip_fallback == 0
                && pending_high_surrogate_mark.is_none()
                && (line_count >= max_lines || visible_chars >= max_chars)
            {
                truncated_early = true;
                break;
            }
        } else if out.len() > max_header_bytes {
            return None;
        }

        let b = bytes[i];
        if b == b'{' {
            if depth >= 1
                && let Some((dest_word, is_ignorable)) = peek_rtf_group_destination(bytes, i + 1)
            {
                let is_header = contains_ascii_ci(RTF_HEADER_DESTINATIONS, dest_word);
                if contains_ascii_ci(RTF_SKIPPED_DESTINATIONS, dest_word)
                    || (is_ignorable && !is_header)
                {
                    let after_group = skip_rtf_balanced_group(bytes, i)?;
                    if skip_fallback > 0 {
                        if out.len() + 2 > max_total_bytes {
                            truncated_early = true;
                            break;
                        }
                        out.extend_from_slice(b"{}");
                        skip_fallback = 0;
                    }
                    pending_high_surrogate_mark = None;
                    i = after_group;
                    continue;
                }
                if depth == 1 && is_header {
                    let after_group = skip_rtf_balanced_group(bytes, i)?;
                    header_bytes += after_group - i;
                    if header_bytes > max_header_bytes {
                        return None;
                    }
                    out.extend_from_slice(&bytes[i..after_group]);
                    skip_fallback = 0;
                    pending_high_surrogate_mark = None;
                    i = after_group;
                    continue;
                }
            }
            skip_fallback = 0;
            pending_high_surrogate_mark = None;
            state_stack.push(state);
            depth += 1;
            out.push(b);
            i += 1;
            continue;
        }

        if b == b'}' {
            if depth == 0 {
                return None;
            }
            skip_fallback = 0;
            pending_high_surrogate_mark = None;
            if let Some(prev) = state_stack.pop() {
                state = prev;
            }
            depth -= 1;
            out.push(b);
            i += 1;
            if depth == 0 {
                break;
            }
            continue;
        }

        if b == b'\\' {
            if i + 1 >= bytes.len() {
                break;
            }
            let next = bytes[i + 1];
            if matches!(next, b'\\' | b'{' | b'}') {
                body_start_out_count.get_or_insert(out.len());
                if out.len() + 2 > max_total_bytes {
                    truncated_early = true;
                    break;
                }
                out.push(b);
                out.push(next);
                if skip_fallback > 0 {
                    skip_fallback -= 1;
                } else {
                    pending_high_surrogate_mark = None;
                    visible_chars += 1;
                }
                i += 2;
                continue;
            }
            if next == b'\'' {
                body_start_out_count.get_or_insert(out.len());
                let end = (i + 4).min(bytes.len());
                if skip_fallback > 0 {
                    if out.len() + (end - i) > max_total_bytes {
                        truncated_early = true;
                        break;
                    }
                    out.extend_from_slice(&bytes[i..end]);
                    skip_fallback -= 1;
                    i = end;
                    continue;
                }
                pending_high_surrogate_mark = None;
                let active_enc = state.font_encoding.or(doc_encoding);
                let seq_end = scan_rtf_multibyte_hex_sequence(bytes, i, active_enc);
                let seq_len = seq_end - i;
                let body_start = body_start_out_count.unwrap_or(out.len());
                if out.len() + seq_len > max_total_bytes
                    || (out.len() - body_start) + seq_len > max_bytes
                {
                    truncated_early = true;
                    break;
                }
                out.extend_from_slice(&bytes[i..seq_end]);
                visible_chars += 1;
                i = seq_end;
                continue;
            }
            if matches!(next, b'\n' | b'\r') {
                body_start_out_count.get_or_insert(out.len());
                pending_high_surrogate_mark = None;
                skip_fallback = 0;
                out.push(b);
                out.push(next);
                i += 2;
                if next == b'\r' && i < bytes.len() && bytes[i] == b'\n' {
                    out.push(bytes[i]);
                    i += 1;
                }
                line_count += 1;
                continue;
            }
            if next.is_ascii_alphabetic() {
                let word_start = i + 1;
                let mut j = word_start;
                while j < bytes.len() && bytes[j].is_ascii_alphabetic() {
                    j += 1;
                }
                let word = std::str::from_utf8(&bytes[word_start..j]).unwrap_or("");
                let param_start = j;
                if j < bytes.len() && bytes[j] == b'-' {
                    j += 1;
                }
                while j < bytes.len() && bytes[j].is_ascii_digit() {
                    j += 1;
                }
                let param_bytes = &bytes[param_start..j];
                if j < bytes.len() && bytes[j] == b' ' {
                    j += 1;
                }

                if word.eq_ignore_ascii_case("bin") {
                    let after_bin = skip_rtf_binary_payload(param_bytes, j, bytes.len())?;
                    if skip_fallback > 0 {
                        if out.len() + 1 > max_total_bytes {
                            truncated_early = true;
                            break;
                        }
                        out.push(b'?');
                        skip_fallback -= 1;
                    }
                    i = after_bin;
                    continue;
                }

                let parsed_param = std::str::from_utf8(param_bytes)
                    .ok()
                    .and_then(|s| s.parse::<i32>().ok());
                let token_len = j - i;

                if word.eq_ignore_ascii_case("u") {
                    let body_start = *body_start_out_count.get_or_insert(out.len());
                    if out.len() + token_len > max_total_bytes
                        || (out.len() - body_start) + token_len > max_bytes
                    {
                        truncated_early = true;
                        break;
                    }
                    let unit = parsed_param.map(|n| n as i16 as u16);
                    let is_high = unit.is_some_and(|u| (0xD800..=0xDBFF).contains(&u));
                    let is_low = unit.is_some_and(|u| (0xDC00..=0xDFFF).contains(&u));
                    if is_high {
                        pending_high_surrogate_mark = Some(out.len());
                    } else if is_low && pending_high_surrogate_mark.take().is_some() {
                        visible_chars += 1;
                    } else {
                        pending_high_surrogate_mark = None;
                        visible_chars += 1;
                    }
                    out.extend_from_slice(&bytes[i..j]);
                    i = j;
                    skip_fallback = state.uc_skip;
                    continue;
                }

                if out.len() + token_len > max_total_bytes {
                    truncated_early = true;
                    break;
                }
                out.extend_from_slice(&bytes[i..j]);
                i = j;

                if word.eq_ignore_ascii_case("uc") {
                    if let Some(n) = parsed_param
                        && n >= 0
                    {
                        state.uc_skip = n as usize;
                    }
                } else if word.eq_ignore_ascii_case("ansicpg") {
                    if let Some(cp) = parsed_param {
                        doc_encoding = rtf_codepage_to_encoding(cp);
                    }
                } else if word.eq_ignore_ascii_case("mac") {
                    doc_encoding = Some(encoding_rs::MACINTOSH);
                } else if word.eq_ignore_ascii_case("ansi") {
                    doc_encoding = Some(encoding_rs::WINDOWS_1252);
                } else if word.eq_ignore_ascii_case("deff") {
                    if let Some(fid) = parsed_param {
                        default_font_encoding = font_encodings.get(&fid).copied();
                        if state.font_encoding.is_none() {
                            state.font_encoding = default_font_encoding;
                        }
                    }
                } else if word.eq_ignore_ascii_case("f") {
                    if let Some(fid) = parsed_param {
                        state.font_encoding = font_encodings.get(&fid).copied();
                    }
                } else if word.eq_ignore_ascii_case("plain") {
                    state.font_encoding = default_font_encoding;
                } else if contains_ascii_ci(RTF_LINE_BREAK_WORDS, word) {
                    body_start_out_count.get_or_insert(out.len());
                    pending_high_surrogate_mark = None;
                    line_count += 1;
                } else if contains_ascii_ci(RTF_VISIBLE_SYMBOL_WORDS, word) {
                    body_start_out_count.get_or_insert(out.len());
                    pending_high_surrogate_mark = None;
                    visible_chars += 1;
                }
                continue;
            }

            if out.len() + 2 > max_total_bytes {
                truncated_early = true;
                break;
            }
            out.push(b);
            out.push(next);
            if skip_fallback > 0 {
                skip_fallback -= 1;
            } else if matches!(next, b'~' | b'_' | b'-') {
                body_start_out_count.get_or_insert(out.len());
                pending_high_surrogate_mark = None;
                visible_chars += 1;
            }
            i += 2;
            continue;
        }

        if matches!(b, b'\n' | b'\r') {
            out.push(b);
            i += 1;
            continue;
        }

        let ch_len = if b < 0x80 {
            1
        } else {
            rtf.get(i..)
                .and_then(|s| s.chars().next())
                .map_or(1, char::len_utf8)
        };
        let body_start = *body_start_out_count.get_or_insert(out.len());
        if out.len() + ch_len > max_total_bytes
            || (skip_fallback == 0 && (out.len() - body_start) + ch_len > max_bytes)
        {
            truncated_early = true;
            break;
        }
        out.extend_from_slice(&bytes[i..i + ch_len]);
        if skip_fallback > 0 {
            skip_fallback -= 1;
        } else {
            pending_high_surrogate_mark = None;
            visible_chars += 1;
        }
        i += ch_len;
    }

    if truncated_early && let Some(mark) = pending_high_surrogate_mark {
        out.truncate(mark);
    }

    if visible_chars == 0 {
        return None;
    }

    while depth > 0 {
        out.push(b'}');
        depth -= 1;
    }

    Some(String::from_utf8_lossy(&out).into_owned())
}

fn parse_rtf_hex_escape(bytes: &[u8], i: usize) -> Option<u8> {
    if i + 3 >= bytes.len() || bytes[i] != b'\\' || bytes[i + 1] != b'\'' {
        return None;
    }
    let hex = std::str::from_utf8(&bytes[i + 2..i + 4]).ok()?;
    u8::from_str_radix(hex, 16).ok()
}

/// Scans one complete `\'hh` character sequence in `bytes` starting at `i` so multibyte encodings
/// (GBK, Shift_JIS, Big5, EUC-KR, GB18030, UTF-8) are never truncated mid-character.
fn scan_rtf_multibyte_hex_sequence(
    bytes: &[u8],
    i: usize,
    encoding: Option<&'static Encoding>,
) -> usize {
    let first_end = (i + 4).min(bytes.len());
    let Some(first_byte) = parse_rtf_hex_escape(bytes, i) else {
        return first_end;
    };
    let Some(enc) = encoding else {
        return first_end;
    };
    if enc.is_single_byte() {
        return first_end;
    }

    let mut needed_trail = if enc == encoding_rs::UTF_8 {
        match first_byte {
            0xC2..=0xDF => 1,
            0xE0..=0xEF => 2,
            0xF0..=0xF4 => 3,
            _ => 0,
        }
    } else if enc == encoding_rs::SHIFT_JIS {
        if matches!(first_byte, 0x81..=0x9F | 0xE0..=0xFC) {
            1
        } else {
            0
        }
    } else if first_byte >= 0x81 {
        1
    } else {
        0
    };

    let mut pos = first_end;
    let mut last_byte_end = first_end;
    let mut second_byte: Option<u8> = None;
    let mut consumed_trail = 0usize;
    while consumed_trail < needed_trail && pos < bytes.len() {
        while pos < bytes.len() && matches!(bytes[pos], b'\r' | b'\n') {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }
        if let Some(b) = parse_rtf_hex_escape(bytes, pos) {
            if consumed_trail == 0 {
                second_byte = Some(b);
            }
            pos += 4;
            last_byte_end = pos;
        } else if enc != encoding_rs::UTF_8
            && bytes[pos] == b'\\'
            && pos + 1 < bytes.len()
            && matches!(bytes[pos + 1], b'\\' | b'{' | b'}')
        {
            if consumed_trail == 0 {
                second_byte = Some(bytes[pos + 1]);
            }
            pos += 2;
            last_byte_end = pos;
        } else if enc != encoding_rs::UTF_8 && !matches!(bytes[pos], b'{' | b'}' | b'\\') {
            if consumed_trail == 0 {
                second_byte = Some(bytes[pos]);
            }
            pos += 1;
            last_byte_end = pos;
        } else {
            break;
        }
        consumed_trail += 1;
        if consumed_trail == 1
            && enc == encoding_rs::GB18030
            && second_byte.is_some_and(|b| (0x30..=0x39).contains(&b))
        {
            needed_trail = 3;
        }
    }
    last_byte_end
}

fn pending_hex_needs_trail_byte(bytes: &[u8], enc: &'static Encoding) -> bool {
    if bytes.is_empty() || enc.is_single_byte() || enc == encoding_rs::UTF_8 {
        return false;
    }
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        let is_lead = if enc == encoding_rs::SHIFT_JIS {
            matches!(b, 0x81..=0x9F | 0xE0..=0xFC)
        } else {
            b >= 0x81
        };
        if !is_lead {
            i += 1;
            continue;
        }
        if i + 1 >= bytes.len() {
            return true;
        }
        let b2 = bytes[i + 1];
        if enc == encoding_rs::GB18030 && (0x30..=0x39).contains(&b2) {
            if i + 3 >= bytes.len() {
                return true;
            }
            i += 4;
        } else {
            i += 2;
        }
    }
    false
}

fn contains_ascii_ci(list: &[&str], word: &str) -> bool {
    list.iter().any(|&item| item.eq_ignore_ascii_case(word))
}

fn peek_rtf_group_destination(bytes: &[u8], index: usize) -> Option<(&str, bool)> {
    let mut i = index;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if i + 1 >= bytes.len() || bytes[i] != b'\\' {
        return None;
    }
    let mut is_ignorable = false;
    if bytes[i + 1] == b'*' {
        is_ignorable = true;
        i += 2;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i + 1 >= bytes.len() || bytes[i] != b'\\' {
            return Some(("", true));
        }
    }
    if !bytes[i + 1].is_ascii_alphabetic() {
        return is_ignorable.then_some(("", true));
    }
    let start = i + 1;
    let mut j = start;
    while j < bytes.len() && bytes[j].is_ascii_alphabetic() {
        j += 1;
    }
    let word = std::str::from_utf8(&bytes[start..j]).ok()?;
    Some((word, is_ignorable))
}

fn skip_rtf_balanced_group(bytes: &[u8], open_brace_index: usize) -> Option<usize> {
    if open_brace_index >= bytes.len() || bytes[open_brace_index] != b'{' {
        return None;
    }
    let mut depth = 0usize;
    let mut i = open_brace_index;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' {
            if i + 1 >= bytes.len() {
                return None;
            }
            let next = bytes[i + 1];
            if next.is_ascii_alphabetic() {
                let word_start = i + 1;
                let mut j = word_start;
                while j < bytes.len() && bytes[j].is_ascii_alphabetic() {
                    j += 1;
                }
                let is_bin = bytes[word_start..j].eq_ignore_ascii_case(b"bin");
                let param_start = j;
                if j < bytes.len() && bytes[j] == b'-' {
                    j += 1;
                }
                while j < bytes.len() && bytes[j].is_ascii_digit() {
                    j += 1;
                }
                let param_bytes = &bytes[param_start..j];
                if j < bytes.len() && bytes[j] == b' ' {
                    j += 1;
                }
                if is_bin {
                    i = skip_rtf_binary_payload(param_bytes, j, bytes.len())?;
                    continue;
                }
                i = j;
                continue;
            }
            i += 2;
            continue;
        }
        if b == b'{' {
            depth += 1;
        } else if b == b'}' {
            depth -= 1;
            if depth == 0 {
                return Some(i + 1);
            }
        }
        i += 1;
    }
    None
}

fn skip_rtf_binary_payload(param_bytes: &[u8], index: usize, total_count: usize) -> Option<usize> {
    if param_bytes.is_empty() {
        return Some(index);
    }
    let s = std::str::from_utf8(param_bytes).ok()?;
    let count: usize = s.parse().ok()?;
    let end = index.checked_add(count)?;
    if end <= total_count { Some(end) } else { None }
}

// =============================================================================
// Lightweight WebKit-free RTF -> RichTextDocument Parser (ported from Linux `card_helpers.rs`)
// =============================================================================

/// Lightweight WebKit-free RTF -> [`RichTextDocument`] parser for RTF Paste Card previews.
///
/// Supports group-scoped formatting (`\b`, `\i`, `\ul`, `\strike`, `\plain`), `\colortbl`
/// foreground/background colors (`\cfN`, `\highlightN`, `\cbN`), paragraphs (`\par`, `\line`,
/// `\tab`), Unicode escapes (`\uN` including UTF-16 surrogate pairs), explicit code pages
/// (`\ansicpgN`, `\mac`, `\fonttbl` `\fcharsetM`/`\cpgM` + `\fN`) decoded via `encoding_rs`,
/// and skips non-text destinations (`fonttbl`, `colortbl`, `stylesheet`, `info`, `pict`, `\*`).
pub fn parse_rtf_to_rich_text(rtf: &str) -> Option<RichTextDocument> {
    let bytes = rtf.as_bytes();
    if bytes.is_empty() || !rtf.trim_start().starts_with('{') {
        return None;
    }

    let color_table = parse_rtf_color_table(rtf);
    let font_encodings = parse_rtf_font_encodings(rtf);

    #[derive(Clone, Copy)]
    struct RtfState {
        style: RichTextStyle,
        uc_skip: usize,
        skip_group: bool,
        font_encoding: Option<&'static Encoding>,
    }

    let mut stack: Vec<RtfState> = Vec::new();
    let mut state = RtfState {
        style: RichTextStyle::default(),
        uc_skip: 1,
        skip_group: false,
        font_encoding: None,
    };

    let mut paragraphs: Vec<RichTextParagraph> = Vec::new();
    let mut current_runs: Vec<RichTextRun> = Vec::new();
    let mut i = 0usize;
    let mut skip_chars_after_unicode = 0usize;
    let mut pending_high_surrogate: Option<u16> = None;
    let mut doc_encoding: Option<&'static Encoding> = Some(encoding_rs::WINDOWS_1252);
    let mut pending_hex_bytes: Vec<u8> = Vec::new();
    let mut pending_hex_style = RichTextStyle::default();
    let mut pending_hex_enc: Option<&'static Encoding> = Some(encoding_rs::WINDOWS_1252);

    let push_str = |runs: &mut Vec<RichTextRun>, text: &str, style: RichTextStyle| {
        if text.is_empty() {
            return;
        }
        if let Some(last) = runs.last_mut()
            && last.style == style
        {
            last.text.push_str(text);
        } else {
            runs.push(RichTextRun::new(text, style));
        }
    };

    let flush_hex = |hex_bytes: &mut Vec<u8>,
                     hex_style: RichTextStyle,
                     hex_enc: Option<&'static Encoding>,
                     runs: &mut Vec<RichTextRun>|
     -> bool {
        if hex_bytes.is_empty() {
            return true;
        }
        let Some(enc) = hex_enc else {
            if hex_bytes.iter().any(|&b| b >= 0x80) {
                return false;
            }
            let ascii: String = hex_bytes.iter().map(|&b| char::from(b)).collect();
            push_str(runs, &ascii, hex_style);
            hex_bytes.clear();
            return true;
        };
        let (decoded, _) = enc.decode_without_bom_handling(hex_bytes);
        push_str(runs, &decoded, hex_style);
        hex_bytes.clear();
        true
    };

    while i < bytes.len() {
        let b = bytes[i];
        match b {
            b'{' => {
                if !flush_hex(
                    &mut pending_hex_bytes,
                    pending_hex_style,
                    pending_hex_enc,
                    &mut current_runs,
                ) {
                    return None;
                }
                skip_chars_after_unicode = 0;
                stack.push(state);
                i += 1;
            }
            b'}' => {
                if !flush_hex(
                    &mut pending_hex_bytes,
                    pending_hex_style,
                    pending_hex_enc,
                    &mut current_runs,
                ) {
                    return None;
                }
                skip_chars_after_unicode = 0;
                if let Some(prev) = stack.pop() {
                    state = prev;
                }
                i += 1;
            }
            b'\r' | b'\n' => {
                i += 1;
            }
            b'\\' => {
                i += 1;
                if i >= bytes.len() {
                    break;
                }
                let next = bytes[i];
                match next {
                    b'\\' | b'{' | b'}' => {
                        if !state.skip_group
                            && skip_chars_after_unicode == 0
                            && pending_hex_enc.is_some_and(|enc| {
                                pending_hex_needs_trail_byte(&pending_hex_bytes, enc)
                            })
                        {
                            pending_hex_bytes.push(next);
                            i += 1;
                            continue;
                        }
                        if !flush_hex(
                            &mut pending_hex_bytes,
                            pending_hex_style,
                            pending_hex_enc,
                            &mut current_runs,
                        ) {
                            return None;
                        }
                        if !state.skip_group {
                            if skip_chars_after_unicode > 0 {
                                skip_chars_after_unicode -= 1;
                            } else {
                                pending_high_surrogate = None;
                                let ch = next as char;
                                push_str(&mut current_runs, &ch.to_string(), state.style);
                            }
                        }
                        i += 1;
                    }
                    b'*' => {
                        if !flush_hex(
                            &mut pending_hex_bytes,
                            pending_hex_style,
                            pending_hex_enc,
                            &mut current_runs,
                        ) {
                            return None;
                        }
                        state.skip_group = true;
                        i += 1;
                    }
                    b'~' => {
                        if !flush_hex(
                            &mut pending_hex_bytes,
                            pending_hex_style,
                            pending_hex_enc,
                            &mut current_runs,
                        ) {
                            return None;
                        }
                        if !state.skip_group {
                            pending_high_surrogate = None;
                            push_str(&mut current_runs, "\u{00A0}", state.style);
                        }
                        i += 1;
                    }
                    b'_' => {
                        if !flush_hex(
                            &mut pending_hex_bytes,
                            pending_hex_style,
                            pending_hex_enc,
                            &mut current_runs,
                        ) {
                            return None;
                        }
                        if !state.skip_group {
                            pending_high_surrogate = None;
                            push_str(&mut current_runs, "-", state.style);
                        }
                        i += 1;
                    }
                    b'\'' => {
                        if i + 2 < bytes.len() {
                            if !state.skip_group {
                                if skip_chars_after_unicode > 0 {
                                    skip_chars_after_unicode -= 1;
                                } else if let Ok(hex_str) =
                                    std::str::from_utf8(&bytes[i + 1..i + 3])
                                    && let Ok(val) = u8::from_str_radix(hex_str, 16)
                                {
                                    pending_high_surrogate = None;
                                    let active_enc = state.font_encoding.or(doc_encoding);
                                    if !pending_hex_bytes.is_empty()
                                        && (pending_hex_style != state.style
                                            || pending_hex_enc != active_enc)
                                        && !flush_hex(
                                            &mut pending_hex_bytes,
                                            pending_hex_style,
                                            pending_hex_enc,
                                            &mut current_runs,
                                        )
                                    {
                                        return None;
                                    }
                                    if pending_hex_bytes.is_empty() {
                                        pending_hex_style = state.style;
                                        pending_hex_enc = active_enc;
                                    }
                                    pending_hex_bytes.push(val);
                                }
                            }
                            i += 3;
                        } else {
                            i += 1;
                        }
                    }
                    b if b.is_ascii_alphabetic() => {
                        if !flush_hex(
                            &mut pending_hex_bytes,
                            pending_hex_style,
                            pending_hex_enc,
                            &mut current_runs,
                        ) {
                            return None;
                        }
                        let word_start = i;
                        while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                            i += 1;
                        }
                        let word = std::str::from_utf8(&bytes[word_start..i]).unwrap_or("");

                        let param_start = i;
                        let mut neg = false;
                        if i < bytes.len() && bytes[i] == b'-' {
                            neg = true;
                            i += 1;
                        }
                        let num_start = i;
                        while i < bytes.len() && bytes[i].is_ascii_digit() {
                            i += 1;
                        }
                        let param_bytes = &bytes[param_start..i];
                        let param: Option<i32> = if i > num_start {
                            std::str::from_utf8(&bytes[num_start..i])
                                .ok()
                                .and_then(|s| s.parse::<i32>().ok())
                                .map(|v| if neg { -v } else { v })
                        } else {
                            None
                        };
                        if i < bytes.len() && bytes[i] == b' ' {
                            i += 1;
                        }

                        if word == "bin" {
                            i = skip_rtf_binary_payload(param_bytes, i, bytes.len())?;
                            if !state.skip_group {
                                skip_chars_after_unicode =
                                    skip_chars_after_unicode.saturating_sub(1);
                            }
                            continue;
                        }

                        if matches!(
                            word,
                            "fonttbl"
                                | "colortbl"
                                | "stylesheet"
                                | "info"
                                | "pict"
                                | "header"
                                | "footer"
                                | "listtable"
                                | "listoverridetable"
                                | "generator"
                        ) {
                            state.skip_group = true;
                            continue;
                        }
                        if state.skip_group {
                            continue;
                        }

                        match word {
                            "ansicpg" => {
                                if let Some(cp) = param {
                                    doc_encoding = rtf_codepage_to_encoding(cp);
                                }
                            }
                            "mac" => doc_encoding = Some(encoding_rs::MACINTOSH),
                            "ansi" => doc_encoding = Some(encoding_rs::WINDOWS_1252),
                            "deff" => {
                                if let Some(font_id) = param
                                    && state.font_encoding.is_none()
                                {
                                    state.font_encoding = font_encodings.get(&font_id).copied();
                                }
                            }
                            "f" => {
                                if let Some(font_id) = param {
                                    state.font_encoding = font_encodings.get(&font_id).copied();
                                }
                            }
                            "b" => state.style.bold = param != Some(0),
                            "i" => state.style.italic = param != Some(0),
                            "ul" => state.style.underline = param != Some(0),
                            "ulnone" => state.style.underline = false,
                            "strike" | "striked" => state.style.strikethrough = param != Some(0),
                            "plain" => state.style = RichTextStyle::default(),
                            "cf" => {
                                state.style.foreground_argb = param
                                    .and_then(|idx| usize::try_from(idx).ok())
                                    .and_then(|idx| color_table.get(idx).copied().flatten());
                            }
                            "highlight" | "cb" | "chcbpat" => {
                                state.style.background_argb = param
                                    .and_then(|idx| usize::try_from(idx).ok())
                                    .and_then(|idx| color_table.get(idx).copied().flatten());
                            }
                            "uc" => {
                                if let Some(n) = param
                                    && n >= 0
                                {
                                    state.uc_skip = n as usize;
                                }
                            }
                            "u" => {
                                if let Some(code) = param {
                                    let unit = if code < 0 {
                                        (code + 65536) as u16
                                    } else {
                                        (code & 0xFFFF) as u16
                                    };
                                    if (0xD800..=0xDBFF).contains(&unit) {
                                        pending_high_surrogate = Some(unit);
                                    } else if (0xDC00..=0xDFFF).contains(&unit) {
                                        if let Some(hi) = pending_high_surrogate.take() {
                                            let cp = 0x10000
                                                + ((u32::from(hi - 0xD800) << 10)
                                                    | u32::from(unit - 0xDC00));
                                            if let Some(ch) = char::from_u32(cp) {
                                                push_str(
                                                    &mut current_runs,
                                                    &ch.to_string(),
                                                    state.style,
                                                );
                                            }
                                        }
                                    } else {
                                        pending_high_surrogate = None;
                                        if let Some(ch) = char::from_u32(u32::from(unit)) {
                                            push_str(
                                                &mut current_runs,
                                                &ch.to_string(),
                                                state.style,
                                            );
                                        }
                                    }
                                    skip_chars_after_unicode = state.uc_skip;
                                }
                            }
                            "par" | "line" => {
                                pending_high_surrogate = None;
                                paragraphs.push(RichTextParagraph::new(std::mem::take(
                                    &mut current_runs,
                                )));
                            }
                            "tab" => {
                                pending_high_surrogate = None;
                                push_str(&mut current_runs, "\t", state.style);
                            }
                            _ => {}
                        }
                    }
                    _ => {
                        if !flush_hex(
                            &mut pending_hex_bytes,
                            pending_hex_style,
                            pending_hex_enc,
                            &mut current_runs,
                        ) {
                            return None;
                        }
                        i += 1;
                    }
                }
            }
            _ => {
                if !state.skip_group
                    && skip_chars_after_unicode == 0
                    && b < 0x80
                    && pending_hex_enc
                        .is_some_and(|enc| pending_hex_needs_trail_byte(&pending_hex_bytes, enc))
                {
                    pending_hex_bytes.push(b);
                    i += 1;
                    continue;
                }
                if !flush_hex(
                    &mut pending_hex_bytes,
                    pending_hex_style,
                    pending_hex_enc,
                    &mut current_runs,
                ) {
                    return None;
                }
                let ch = if b < 0x80 {
                    i += 1;
                    char::from(b)
                } else if let Some(c) = rtf.get(i..).and_then(|s| s.chars().next()) {
                    i += c.len_utf8();
                    c
                } else {
                    i += 1;
                    char::from(b)
                };
                if !state.skip_group {
                    if skip_chars_after_unicode > 0 {
                        skip_chars_after_unicode -= 1;
                    } else {
                        pending_high_surrogate = None;
                        push_str(&mut current_runs, &ch.to_string(), state.style);
                    }
                }
            }
        }
    }

    if !flush_hex(
        &mut pending_hex_bytes,
        pending_hex_style,
        pending_hex_enc,
        &mut current_runs,
    ) {
        return None;
    }

    if !current_runs.is_empty() || paragraphs.is_empty() {
        paragraphs.push(RichTextParagraph::new(current_runs));
    }

    let doc = RichTextDocument { paragraphs }.normalized();
    if doc.plain_text().trim().is_empty() {
        None
    } else {
        Some(doc)
    }
}

fn rtf_codepage_to_encoding(codepage: i32) -> Option<&'static Encoding> {
    Some(match codepage {
        874 => encoding_rs::WINDOWS_874,
        932 => encoding_rs::SHIFT_JIS,
        936 => encoding_rs::GBK,
        949 => encoding_rs::EUC_KR,
        950 => encoding_rs::BIG5,
        1250 => encoding_rs::WINDOWS_1250,
        1251 => encoding_rs::WINDOWS_1251,
        1252 | 28591 => encoding_rs::WINDOWS_1252,
        1253 => encoding_rs::WINDOWS_1253,
        1254 => encoding_rs::WINDOWS_1254,
        1255 => encoding_rs::WINDOWS_1255,
        1256 => encoding_rs::WINDOWS_1256,
        1257 => encoding_rs::WINDOWS_1257,
        1258 => encoding_rs::WINDOWS_1258,
        10000 => encoding_rs::MACINTOSH,
        54936 => encoding_rs::GB18030,
        65001 => encoding_rs::UTF_8,
        _ => return None,
    })
}

fn rtf_fcharset_to_encoding(fcharset: i32) -> Option<&'static Encoding> {
    Some(match fcharset {
        0 => encoding_rs::WINDOWS_1252,
        128 => encoding_rs::SHIFT_JIS,
        129 => encoding_rs::EUC_KR,
        134 => encoding_rs::GBK,
        136 => encoding_rs::BIG5,
        161 => encoding_rs::WINDOWS_1253,
        162 => encoding_rs::WINDOWS_1254,
        163 => encoding_rs::WINDOWS_1258,
        177 => encoding_rs::WINDOWS_1255,
        178 => encoding_rs::WINDOWS_1256,
        186 => encoding_rs::WINDOWS_1257,
        204 => encoding_rs::WINDOWS_1251,
        222 => encoding_rs::WINDOWS_874,
        238 => encoding_rs::WINDOWS_1250,
        _ => return None,
    })
}

fn parse_rtf_font_encodings(rtf: &str) -> HashMap<i32, &'static Encoding> {
    let mut map = HashMap::new();
    let Some(start) = rtf.find("{\\fonttbl") else {
        return map;
    };
    let bytes = &rtf.as_bytes()[start + "{\\fonttbl".len()..];
    let mut depth = 1usize;
    let mut i = 0usize;
    let mut current_font: Option<i32> = None;
    let mut current_enc: Option<&'static Encoding> = None;

    while i < bytes.len() && depth > 0 {
        match bytes[i] {
            b'{' => {
                depth += 1;
                i += 1;
            }
            b'}' => {
                if let (Some(fid), Some(enc)) = (current_font, current_enc) {
                    map.insert(fid, enc);
                }
                if depth > 1 {
                    current_font = None;
                    current_enc = None;
                }
                depth -= 1;
                i += 1;
            }
            b';' => {
                if let (Some(fid), Some(enc)) = (current_font, current_enc) {
                    map.insert(fid, enc);
                }
                current_font = None;
                current_enc = None;
                i += 1;
            }
            b'\\' => {
                i += 1;
                if i >= bytes.len() {
                    break;
                }
                if bytes[i].is_ascii_alphabetic() {
                    let word_start = i;
                    while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                        i += 1;
                    }
                    let word = std::str::from_utf8(&bytes[word_start..i]).unwrap_or("");
                    let mut neg = false;
                    if i < bytes.len() && bytes[i] == b'-' {
                        neg = true;
                        i += 1;
                    }
                    let num_start = i;
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                    let param = if i > num_start {
                        std::str::from_utf8(&bytes[num_start..i])
                            .ok()
                            .and_then(|s| s.parse::<i32>().ok())
                            .map(|v| if neg { -v } else { v })
                    } else {
                        None
                    };
                    if i < bytes.len() && bytes[i] == b' ' {
                        i += 1;
                    }
                    match (word, param) {
                        ("f", Some(fid)) => current_font = Some(fid),
                        ("fcharset", Some(cs)) => {
                            if let Some(enc) = rtf_fcharset_to_encoding(cs) {
                                current_enc = Some(enc);
                            }
                        }
                        ("cpg", Some(cp)) => {
                            if let Some(enc) = rtf_codepage_to_encoding(cp) {
                                current_enc = Some(enc);
                            }
                        }
                        _ => {}
                    }
                } else {
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }
    map
}

fn parse_rtf_color_table(rtf: &str) -> Vec<Option<i32>> {
    let Some(start) = rtf.find("{\\colortbl") else {
        return Vec::new();
    };
    let rest = &rtf[start + "{\\colortbl".len()..];
    let Some(end) = rest.find('}') else {
        return Vec::new();
    };
    let body = &rest[..end];
    let mut table = Vec::new();
    for entry in body.split(';') {
        let trimmed = entry.trim();
        if trimmed.is_empty() {
            table.push(None);
            continue;
        }
        let mut r: Option<u8> = None;
        let mut g: Option<u8> = None;
        let mut b: Option<u8> = None;
        for token in trimmed.split('\\') {
            if let Some(v) = token.strip_prefix("red") {
                r = v.trim().parse::<u8>().ok();
            } else if let Some(v) = token.strip_prefix("green") {
                g = v.trim().parse::<u8>().ok();
            } else if let Some(v) = token.strip_prefix("blue") {
                b = v.trim().parse::<u8>().ok();
            }
        }
        if let (Some(r), Some(g), Some(b)) = (r, g, b) {
            let argb = ((0xFFu32 << 24) | (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b))
                as i32;
            table.push(Some(argb));
        } else {
            table.push(None);
        }
    }
    table
}
