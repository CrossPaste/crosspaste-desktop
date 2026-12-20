//! Clean-room RTF text extractor based on the Microsoft Rich Text Format (RTF) 1.9.1
//! specification.
//!
//! Extracts plain text from an RTF document for search indexing and item summaries, returning
//! `None` when the input has unbalanced closing braces (`}` with no matching `{`).
//!
//! Supported RTF 1.9.1 features:
//! - Group stack (`{` / `}`) inheriting character set, active font, `\uc` skip count, and
//!   destination-skip state;
//! - Document character set keywords (`\ansi`, `\mac`, `\pc`, `\pca`, `\ansicpgN`) and per-font
//!   encodings from `\fonttbl` (`\fN` + `\fcharsetM`, `\deffN`), decoded via Unicode Consortium
//!   tables (`charsets`) and WHATWG `encoding_rs` encodings;
//! - Hex byte escapes (`\'hh`), Unicode escapes (`\uN` including signed 16-bit negative values,
//!   UTF-16 surrogate pairs, and `\ucN` ANSI fallback byte skipping), and `\binN` binary runs;
//! - Non-text destinations (`\fonttbl`, `\colortbl`, `\stylesheet`, `\info`, `\pict`, `\object`,
//!   `\field`, headers/footers, footnotes, etc.) and `\*` ignorable destinations;
//! - Paragraph/line breaks (`\par`, `\line`, `\<CR>`, `\<LF>`) and RTF special character
//!   symbols/keywords (`\tab`, `\~`, `\_`, `\-`, `\emdash`, `\endash`, `\lquote`, `\rquote`,
//!   `\ldblquote`, `\rdblquote`, `\bullet`, `\emspace`, `\enspace`, `\qmspace`).

mod charsets;

use std::collections::{HashMap, HashSet};

use encoding_rs::Encoding;

const REPLACEMENT_CHAR: char = '\u{FFFD}';

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Charset {
    Pc,
    Pca,
    Encoding(&'static Encoding),
}

impl Charset {
    fn is_multibyte(self) -> bool {
        matches!(self, Self::Encoding(enc) if !enc.is_single_byte())
    }
}

#[derive(Clone, Debug)]
struct GroupState {
    font_id: Option<i32>,
    uc: usize,
    skip_group: bool,
    in_fonttbl: bool,
    in_stylesheet: bool,
    font_decl_id: Option<i32>,
    at_group_start: bool,
    ignorable_next: bool,
    is_rtf_subdoc: bool,
    saved_in_paragraph: bool,
}

impl Default for GroupState {
    fn default() -> Self {
        Self {
            font_id: None,
            uc: 1,
            skip_group: false,
            in_fonttbl: false,
            in_stylesheet: false,
            font_decl_id: None,
            at_group_start: true,
            ignorable_next: false,
            is_rtf_subdoc: false,
            saved_in_paragraph: false,
        }
    }
}

/// Extracts plain text from an RTF string, or returns `None` if a `}` closes no open group.
pub fn get_text(rtf: &str) -> Option<String> {
    let mut reader = RtfReader::new(rtf.as_bytes());
    reader.parse()?;
    Some(reader.out)
}

struct RtfReader<'a> {
    bytes: &'a [u8],
    pos: usize,
    out: String,
    stack: Vec<GroupState>,
    doc_charset: Charset,
    doc_charset_explicit: bool,
    deff: i32,
    seen_fonttbl: bool,
    font_table: HashMap<i32, Charset>,
    known_styles: HashSet<i32>,
    pending_bytes: Vec<u8>,
    pending_high_surrogate: Option<u16>,
    skip_fallback: usize,
    in_paragraph: bool,
}

impl<'a> RtfReader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            pos: 0,
            out: String::new(),
            stack: Vec::new(),
            doc_charset: Charset::Encoding(encoding_rs::WINDOWS_1252),
            doc_charset_explicit: false,
            deff: 0,
            seen_fonttbl: false,
            font_table: HashMap::new(),
            known_styles: HashSet::new(),
            pending_bytes: Vec::new(),
            pending_high_surrogate: None,
            skip_fallback: 0,
            in_paragraph: false,
        }
    }

    fn parse(&mut self) -> Option<()> {
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;

            if self.stack.is_empty() {
                match b {
                    b'{' => {
                        self.doc_charset = Charset::Encoding(encoding_rs::WINDOWS_1252);
                        self.doc_charset_explicit = false;
                        self.deff = 0;
                        self.seen_fonttbl = false;
                        self.font_table.clear();
                        self.known_styles.clear();
                        self.pending_bytes.clear();
                        self.pending_high_surrogate = None;
                        self.skip_fallback = 0;
                        self.in_paragraph = false;
                        self.stack.push(GroupState::default());
                    }
                    b'}' => return None,
                    _ => {}
                }
                continue;
            }

            match b {
                b'{' => {
                    self.flush_pending_bytes();
                    self.flush_surrogate();
                    self.skip_fallback = 0;
                    if let Some(parent) = self.stack.last_mut() {
                        parent.at_group_start = false;
                        parent.ignorable_next = false;
                        let mut child = parent.clone();
                        child.at_group_start = true;
                        child.ignorable_next = false;
                        child.is_rtf_subdoc = false;
                        child.saved_in_paragraph = false;
                        self.stack.push(child);
                    }
                }
                b'}' => {
                    self.flush_pending_bytes();
                    self.flush_surrogate();
                    self.skip_fallback = 0;
                    let closed = self.stack.pop()?;
                    if closed.is_rtf_subdoc {
                        if self.in_paragraph {
                            self.out.push('\n');
                        }
                        self.in_paragraph = closed.saved_in_paragraph;
                    }
                }
                b'\\' => self.parse_escape(),
                b'\r' | b'\n' => {}
                _ => {
                    if let Some(top) = self.stack.last_mut() {
                        top.at_group_start = false;
                        top.ignorable_next = false;
                        if top.skip_group {
                            continue;
                        }
                    }
                    if self.skip_fallback > 0 {
                        self.skip_fallback -= 1;
                        continue;
                    }
                    if self.active_charset().is_multibyte() {
                        self.flush_surrogate();
                        self.pending_bytes.push(b);
                        continue;
                    }
                    self.flush_pending_bytes();
                    self.flush_surrogate();
                    self.out.push(char::from(b));
                    self.in_paragraph = true;
                }
            }
        }

        self.flush_pending_bytes();
        self.flush_surrogate();
        if !self.stack.is_empty() && self.in_paragraph {
            self.out.push('\n');
        }
        Some(())
    }

    fn parse_escape(&mut self) {
        if self.pos >= self.bytes.len() {
            return;
        }
        let next = self.bytes[self.pos];

        if next == b'\'' {
            self.pos += 1;
            self.parse_hex_escape();
            return;
        }

        self.flush_pending_bytes();

        if next.is_ascii_alphabetic() {
            self.parse_control_word();
            return;
        }

        // Control symbol: single non-alphabetic character.
        self.pos += 1;
        let skip_group = self.stack.last().is_some_and(|g| g.skip_group);
        if next == b'*' {
            if let Some(top) = self.stack.last_mut()
                && top.at_group_start
            {
                top.ignorable_next = true;
            }
            return;
        }

        if let Some(top) = self.stack.last_mut() {
            top.at_group_start = false;
            top.ignorable_next = false;
        }
        if skip_group {
            return;
        }

        if self.skip_fallback > 0 {
            self.skip_fallback -= 1;
            return;
        }

        match next {
            b'\\' | b'{' | b'}' => {
                self.flush_surrogate();
                self.out.push(char::from(next));
                self.in_paragraph = true;
            }
            b'\r' | b'\n' => {
                self.flush_surrogate();
                self.out.push('\n');
                self.in_paragraph = false;
            }
            b'~' => self.emit_char('\u{00A0}'),
            b'-' => self.emit_char('\u{2027}'),
            b'_' => self.emit_char('\u{2011}'),
            _ => {}
        }
    }

    fn parse_hex_escape(&mut self) {
        let Some(hi) = self.read_hex_nibble() else {
            return;
        };
        let Some(lo) = self.read_hex_nibble() else {
            return;
        };
        let byte = (hi << 4) | lo;

        if let Some(top) = self.stack.last_mut() {
            top.at_group_start = false;
            top.ignorable_next = false;
            if top.skip_group {
                return;
            }
        }
        if self.skip_fallback > 0 {
            self.skip_fallback -= 1;
            return;
        }
        self.flush_surrogate();
        self.pending_bytes.push(byte);
    }

    fn read_hex_nibble(&mut self) -> Option<u8> {
        if self.pos >= self.bytes.len() {
            return None;
        }
        let b = self.bytes[self.pos];
        if let Some(val) = hex_nibble(b) {
            self.pos += 1;
            return Some(val);
        }
        // Preserve structural delimiters (`{`, `}`, `\`) on malformed `\'` sequences so the
        // enclosing group still parses, while consuming invalid non-delimiter bytes (e.g. `\'zz`).
        if !matches!(b, b'{' | b'}' | b'\\') {
            self.pos += 1;
        }
        None
    }

    fn parse_control_word(&mut self) {
        let name_start = self.pos;
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_alphabetic() {
            self.pos += 1;
        }
        let name_bytes = &self.bytes[name_start..self.pos];
        let name = std::str::from_utf8(name_bytes).unwrap_or("");

        // Optional signed integer parameter.
        let mut param: Option<i32> = None;
        if self.pos < self.bytes.len() {
            let neg = self.bytes[self.pos] == b'-';
            let digit_start = if neg { self.pos + 1 } else { self.pos };
            if digit_start < self.bytes.len() && self.bytes[digit_start].is_ascii_digit() {
                let mut end = digit_start;
                while end < self.bytes.len() && self.bytes[end].is_ascii_digit() {
                    end += 1;
                }
                if let Ok(num_str) = std::str::from_utf8(&self.bytes[self.pos..end]) {
                    param = Some(num_str.parse::<i32>().unwrap_or(if neg {
                        i32::MIN
                    } else {
                        i32::MAX
                    }));
                }
                self.pos = end;
            }
        }

        // Per RTF 1.9.1 spec, a single trailing space is the control-word delimiter.
        if self.pos < self.bytes.len() && self.bytes[self.pos] == b' ' {
            self.pos += 1;
        }

        self.handle_control_word(name, param);
    }

    fn handle_control_word(&mut self, name: &str, param: Option<i32>) {
        let (ignorable, in_skip, in_fonttbl, in_stylesheet) = match self.stack.last_mut() {
            Some(top) => {
                let ign = top.ignorable_next;
                top.at_group_start = false;
                top.ignorable_next = false;
                (ign, top.skip_group, top.in_fonttbl, top.in_stylesheet)
            }
            None => return,
        };

        if name == "bin" {
            if let Some(count) = param
                && count > 0
            {
                let skip = (count as usize).min(self.bytes.len() - self.pos);
                self.pos += skip;
            }
            if !in_skip && self.skip_fallback > 0 {
                self.skip_fallback -= 1;
            }
            return;
        }

        if in_skip {
            if in_fonttbl {
                match name {
                    "f" => {
                        if let Some(id) = param
                            && let Some(top) = self.stack.last_mut()
                        {
                            top.font_decl_id = Some(id);
                        }
                    }
                    "fcharset" => {
                        if let (Some(cs), Some(fid)) =
                            (param, self.stack.last().and_then(|g| g.font_decl_id))
                        {
                            self.font_table.insert(fid, charset_from_fcharset(cs));
                        }
                    }
                    _ => {}
                }
            } else if in_stylesheet
                && name == "cs"
                && let Some(id) = param
            {
                self.known_styles.insert(id);
            }
            return;
        }

        // Handle destinations first (both plain `{ \dest ... }` and `{ \* \dest ... }`).
        if is_skip_destination(name) {
            self.skip_fallback = 0;
            if let Some(top) = self.stack.last_mut() {
                top.skip_group = true;
                if name == "fonttbl" {
                    top.in_fonttbl = true;
                    self.seen_fonttbl = true;
                } else if name == "stylesheet" {
                    top.in_stylesheet = true;
                }
            }
            return;
        }

        // `\*` causes the group to be skipped if the immediately following control word is not a
        // recognized keyword (or an undeclared `\csN` style) with compatible parameter arity.
        if ignorable && !self.is_recognized_keyword(name, param) {
            self.skip_fallback = 0;
            if let Some(top) = self.stack.last_mut() {
                top.skip_group = true;
            }
            return;
        }

        // Per RTF 1.9.1, a control word following `\uN` counts as one ANSI fallback unit unless
        // another `\uN` arrives (e.g., an unpadded surrogate pair).
        if name != "u" && self.skip_fallback > 0 {
            self.skip_fallback -= 1;
            return;
        }

        match name {
            "rtf" => {
                if let Some(top) = self.stack.last_mut()
                    && !top.is_rtf_subdoc
                {
                    top.is_rtf_subdoc = true;
                    top.saved_in_paragraph = self.in_paragraph;
                    self.in_paragraph = false;
                }
            }
            "ansi" => {
                self.doc_charset = Charset::Encoding(encoding_rs::WINDOWS_1252);
                self.doc_charset_explicit = true;
            }
            "mac" => {
                self.doc_charset = Charset::Encoding(encoding_rs::MACINTOSH);
                self.doc_charset_explicit = true;
            }
            "pc" => {
                self.doc_charset = Charset::Pc;
                self.doc_charset_explicit = true;
            }
            "pca" => {
                self.doc_charset = Charset::Pca;
                self.doc_charset_explicit = true;
            }
            "ansicpg" => {
                if let Some(cpg) = param {
                    self.doc_charset = charset_from_codepage(cpg);
                    self.doc_charset_explicit = true;
                }
            }
            "deff" => {
                if !self.seen_fonttbl
                    && let Some(id) = param
                {
                    self.deff = id;
                }
            }
            "plain" => {
                if let Some(top) = self.stack.last_mut() {
                    top.font_id = Some(self.deff);
                }
            }
            "f" => {
                if let Some(id) = param
                    && let Some(top) = self.stack.last_mut()
                {
                    top.font_id = Some(id);
                }
            }
            "uc" => {
                if let Some(n) = param
                    && let Some(top) = self.stack.last_mut()
                {
                    top.uc = n.max(0) as usize;
                }
            }
            "u" => {
                if let Some(n) = param {
                    self.handle_unicode(n);
                }
            }
            "par" | "line" => {
                self.flush_surrogate();
                self.out.push('\n');
                self.in_paragraph = false;
            }
            "tab" => self.emit_char('\t'),
            "emdash" => self.emit_char('\u{2014}'),
            "endash" => self.emit_char('\u{2013}'),
            "emspace" => self.emit_char('\u{2003}'),
            "enspace" => self.emit_char('\u{2002}'),
            "qmspace" => self.emit_char('\u{2005}'),
            "bullet" => self.emit_char('\u{2022}'),
            "lquote" => self.emit_char('\u{2018}'),
            "rquote" => self.emit_char('\u{2019}'),
            "ldblquote" => self.emit_char('\u{201C}'),
            "rdblquote" => self.emit_char('\u{201D}'),
            _ => {}
        }
    }

    fn is_recognized_keyword(&self, name: &str, param: Option<i32>) -> bool {
        if name == "cs" {
            return param.is_some_and(|id| self.known_styles.contains(&id));
        }

        // Flag keywords (take no numeric parameter).
        if matches!(
            name,
            "ansi"
                | "mac"
                | "pc"
                | "pca"
                | "plain"
                | "pard"
                | "defformat"
                | "ql"
                | "qr"
                | "qj"
                | "qc"
                | "widowctrl"
                | "par"
                | "line"
                | "tab"
                | "emdash"
                | "endash"
                | "emspace"
                | "enspace"
                | "qmspace"
                | "bullet"
                | "lquote"
                | "rquote"
                | "ldblquote"
                | "rdblquote"
                | "cell"
                | "row"
                | "ulnone"
                | "nosupersub"
        ) {
            return param.is_none();
        }

        // Toggle / value keywords (accept a numeric parameter).
        matches!(
            name,
            "rtf"
                | "ansicpg"
                | "deff"
                | "uc"
                | "u"
                | "f"
                | "fs"
                | "b"
                | "i"
                | "ul"
                | "strike"
                | "outl"
                | "shad"
                | "scaps"
                | "caps"
                | "v"
                | "sub"
                | "super"
                | "up"
                | "dn"
                | "cf"
                | "cb"
                | "highlight"
                | "li"
                | "ri"
                | "fi"
                | "sa"
                | "sb"
                | "sl"
                | "s"
        )
    }

    fn handle_unicode(&mut self, n: i32) {
        let code = n as i16 as u16;
        if (0xD800..=0xDBFF).contains(&code) {
            self.flush_surrogate();
            self.pending_high_surrogate = Some(code);
        } else if (0xDC00..=0xDFFF).contains(&code) {
            if let Some(hi) = self.pending_high_surrogate.take() {
                let scalar = 0x10000 + ((u32::from(hi - 0xD800) << 10) | u32::from(code - 0xDC00));
                if let Some(ch) = char::from_u32(scalar) {
                    self.out.push(ch);
                    self.in_paragraph = true;
                }
            } else {
                self.out.push(REPLACEMENT_CHAR);
                self.in_paragraph = true;
            }
        } else {
            self.flush_surrogate();
            if let Some(ch) = char::from_u32(u32::from(code)) {
                self.out.push(ch);
                self.in_paragraph = true;
            }
        }

        self.skip_fallback = self.stack.last().map_or(1, |g| g.uc);
    }

    fn emit_char(&mut self, ch: char) {
        self.flush_surrogate();
        self.out.push(ch);
        self.in_paragraph = true;
    }

    fn flush_surrogate(&mut self) {
        if self.pending_high_surrogate.take().is_some() {
            self.out.push(REPLACEMENT_CHAR);
            self.in_paragraph = true;
        }
    }

    fn active_charset(&self) -> Charset {
        if let Some(fid) = self.stack.last().and_then(|g| g.font_id)
            && let Some(&cs) = self.font_table.get(&fid)
        {
            return cs;
        }
        if self.doc_charset_explicit {
            return self.doc_charset;
        }
        if let Some(&cs) = self.font_table.get(&self.deff) {
            return cs;
        }
        self.doc_charset
    }

    fn flush_pending_bytes(&mut self) {
        if self.pending_bytes.is_empty() {
            return;
        }
        let bytes = std::mem::take(&mut self.pending_bytes);
        let charset = self.active_charset();
        let start_len = self.out.len();

        match charset {
            Charset::Pc => {
                for b in bytes {
                    charsets::push_table_byte(&charsets::CP437, b, &mut self.out);
                }
            }
            Charset::Pca => {
                for b in bytes {
                    charsets::push_table_byte(&charsets::CP850, b, &mut self.out);
                }
            }
            Charset::Encoding(enc) => {
                let (decoded, _) = enc.decode_without_bom_handling(&bytes);
                self.out.push_str(&decoded);
            }
        }

        if self.out.len() > start_len {
            self.in_paragraph = true;
        }
    }
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn is_skip_destination(name: &str) -> bool {
    matches!(
        name,
        "fonttbl"
            | "colortbl"
            | "stylesheet"
            | "info"
            | "pict"
            | "object"
            | "field"
            | "fldinst"
            | "fldrslt"
            | "header"
            | "footer"
            | "headerl"
            | "headerr"
            | "headerf"
            | "footerl"
            | "footerr"
            | "footerf"
            | "footnote"
            | "xe"
            | "tc"
            | "rxe"
            | "bkmkstart"
            | "bkmkend"
            | "listtable"
            | "listoverridetable"
            | "revtbl"
            | "rsidtbl"
            | "mmathPr"
            | "themedata"
            | "colorschememapping"
            | "latentstyles"
            | "datastore"
            | "xmlnstbl"
            | "pnseclvl"
            | "pntext"
            | "pn"
            | "listtext"
            | "nonshppict"
            | "shprslt"
            | "txbxContent"
            | "datafield"
            | "fldpriv"
            | "objdata"
            | "objclass"
            | "objname"
            | "result"
            | "atnid"
            | "atnauthor"
            | "atndate"
            | "annotation"
            | "author"
            | "title"
            | "subject"
            | "keywords"
            | "doccomm"
            | "operator"
            | "creatim"
            | "revtim"
            | "printim"
            | "buptim"
            | "company"
            | "manager"
            | "category"
            | "hlinkbase"
            | "userprops"
            | "generator"
            | "background"
            | "aftncn"
            | "aftnsep"
            | "aftnsepc"
            | "ftncn"
            | "ftnsep"
            | "ftnsepc"
            | "do"
            | "dptxbxtext"
            | "pgdsctbl"
            | "pgp"
    )
}

/// Maps RTF 1.9.1 `\ansicpgN` code pages to their character set decoder.
fn charset_from_codepage(cpg: i32) -> Charset {
    match cpg {
        437 => Charset::Pc,
        850 => Charset::Pca,
        874 => Charset::Encoding(encoding_rs::WINDOWS_874),
        932 => Charset::Encoding(encoding_rs::SHIFT_JIS),
        936 => Charset::Encoding(encoding_rs::GBK),
        949 => Charset::Encoding(encoding_rs::EUC_KR),
        950 => Charset::Encoding(encoding_rs::BIG5),
        1250 => Charset::Encoding(encoding_rs::WINDOWS_1250),
        1251 => Charset::Encoding(encoding_rs::WINDOWS_1251),
        1252 => Charset::Encoding(encoding_rs::WINDOWS_1252),
        1253 => Charset::Encoding(encoding_rs::WINDOWS_1253),
        1254 => Charset::Encoding(encoding_rs::WINDOWS_1254),
        1255 => Charset::Encoding(encoding_rs::WINDOWS_1255),
        1256 => Charset::Encoding(encoding_rs::WINDOWS_1256),
        1257 => Charset::Encoding(encoding_rs::WINDOWS_1257),
        1258 => Charset::Encoding(encoding_rs::WINDOWS_1258),
        10000 => Charset::Encoding(encoding_rs::MACINTOSH),
        65001 => Charset::Encoding(encoding_rs::UTF_8),
        _ => Charset::Encoding(encoding_rs::WINDOWS_1252),
    }
}

/// Maps RTF 1.9.1 `\fcharsetN` font character sets to their character set decoder.
fn charset_from_fcharset(fcharset: i32) -> Charset {
    match fcharset {
        0 | 2 | 130 => Charset::Encoding(encoding_rs::WINDOWS_1252),
        77 => Charset::Encoding(encoding_rs::MACINTOSH),
        128 => Charset::Encoding(encoding_rs::SHIFT_JIS),
        129 => Charset::Encoding(encoding_rs::EUC_KR),
        134 => Charset::Encoding(encoding_rs::GBK),
        136 => Charset::Encoding(encoding_rs::BIG5),
        161 => Charset::Encoding(encoding_rs::WINDOWS_1253),
        162 => Charset::Encoding(encoding_rs::WINDOWS_1254),
        163 => Charset::Encoding(encoding_rs::WINDOWS_1258),
        177 => Charset::Encoding(encoding_rs::WINDOWS_1255),
        178 => Charset::Encoding(encoding_rs::WINDOWS_1256),
        186 => Charset::Encoding(encoding_rs::WINDOWS_1257),
        204 => Charset::Encoding(encoding_rs::WINDOWS_1251),
        222 => Charset::Encoding(encoding_rs::WINDOWS_874),
        238 => Charset::Encoding(encoding_rs::WINDOWS_1250),
        254 | 255 => Charset::Pc,
        _ => Charset::Encoding(encoding_rs::WINDOWS_1252),
    }
}

#[cfg(test)]
mod tests {
    use super::get_text;

    #[test]
    fn skips_bin_bytes_per_rtf_spec() {
        assert_eq!(
            get_text(r"{\rtf1\ansi before\bin3 xyzafter}").as_deref(),
            Some("beforeafter\n")
        );
        assert_eq!(
            get_text(r"{\rtf1\ansi{\pict\bin4 abcd}ok}").as_deref(),
            Some("ok\n")
        );
    }

    #[test]
    fn decodes_dos_codepages_from_unicode_tables() {
        assert_eq!(get_text(r"{\rtf1\pc \'82\'a0}").as_deref(), Some("éá\n"));
        assert_eq!(get_text(r"{\rtf1\pca \'82\'d0}").as_deref(), Some("éð\n"));
    }

    #[test]
    fn handles_unicode_surrogates_and_skip_counts() {
        assert_eq!(
            get_text(r"{\rtf1\ansi\uc1 \u55357?\u56832?}").as_deref(),
            Some("😀\n")
        );
        assert_eq!(
            get_text(r"{\rtf1\ansi\uc1 \u55357\'3f\u56832\'3f}").as_deref(),
            Some("😀\n")
        );
        assert_eq!(
            get_text(r"{\rtf1\ansi\uc2 \u20013\'aa\'bbx}").as_deref(),
            Some("中x\n")
        );
    }

    #[test]
    fn rejects_unmatched_closing_brace() {
        assert_eq!(get_text("}"), None);
        assert_eq!(get_text(r"{\rtf1 a}}"), None);
    }

    #[test]
    fn consumes_unicode_fallback_by_rtf_token_and_preserves_group_boundary() {
        assert_eq!(
            get_text(r"{\rtf1\ansi\uc1 \u123\{word}").as_deref(),
            Some("{word\n")
        );
        assert_eq!(
            get_text(r"{\rtf1\ansi\uc1 \u55357\~\u56832?}").as_deref(),
            Some("😀\n")
        );
        assert_eq!(
            get_text(r"{\rtf1\ansi\uc1 \u123\bin3 xyzword}").as_deref(),
            Some("{word\n")
        );
        assert_eq!(
            get_text(r"{\rtf1\ansi\uc1 \u123{\b group}word}").as_deref(),
            Some("{groupword\n")
        );
    }

    #[test]
    fn plain_resets_active_font_to_header_default() {
        assert_eq!(
            get_text(r"{\rtf1\ansi\deff0{\fonttbl{\f0\fcharset0 A;}{\f1\fcharset204 C;}}\f1\'ef\plain \'e9}").as_deref(),
            Some("пé\n")
        );
        assert_eq!(
            get_text(r"{\rtf1\ansi\deff1{\fonttbl{\f0\fcharset134 S;}{\f1\fcharset0 A;}}\f0\'d6\'d0\plain \'e9}").as_deref(),
            Some("中é\n")
        );
    }

    #[test]
    fn bare_ansi_preserves_windows_1252_punctuation_and_shift_jis_combines_literal_trail_bytes() {
        assert_eq!(
            get_text(r"{\rtf1\ansi Start\'85end}").as_deref(),
            Some("Start…end\n")
        );
        assert_eq!(
            get_text(r"{\rtf1\ansi\ansicpg932{\fonttbl{\f0\fcharset128 MS;}}\f0\'83A}").as_deref(),
            Some("ア\n")
        );
        assert_eq!(
            get_text(r"{\rtf1\ansi\ansicpg932{\fonttbl{\f0\fcharset128 MS;}}\f0\'83A\'83C}")
                .as_deref(),
            Some("アイ\n")
        );
    }
}
