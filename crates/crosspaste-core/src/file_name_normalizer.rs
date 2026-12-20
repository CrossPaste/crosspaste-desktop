//! Port of Kotlin `FileNameNormalizer`: file names that are valid on Windows, macOS, and Linux.
//! The capture stores copied files and images under these names.
//!
//! Kotlin works on UTF-16 code units, and the length limit counts each unit's UTF-8 bytes, so a
//! surrogate half counts one byte (the JDK encodes a lone surrogate as `?`). The limit is
//! counted the same way here; where Kotlin would keep only the high half of a pair, this port
//! drops the whole character (see `docs/rewrite/divergences/capture.md`).

const WINDOWS_RESERVED_NAMES: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

fn is_illegal(ch: char) -> bool {
    matches!(ch, '<' | '>' | ':' | '"' | '|' | '?' | '*' | '\\' | '/')
}

/// ASCII control characters 0x00–0x1F and DEL.
fn is_control(ch: char) -> bool {
    (ch as u32) < 0x20 || ch == '\u{7F}'
}

/// Kotlin/JVM `Char.isWhitespace`: `Character.isWhitespace || Character.isSpaceChar`, that is
/// the separators (Zs, Zl, Zp) and the ASCII whitespace controls, including U+001C–U+001F but
/// not U+0085.
fn is_kotlin_whitespace(ch: char) -> bool {
    matches!(
        ch,
        '\t' | '\n'
            | '\u{0B}'
            | '\u{0C}'
            | '\r'
            | '\u{1C}'..='\u{1F}'
            | ' '
            | '\u{A0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200A}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202F}'
            | '\u{205F}'
            | '\u{3000}'
    )
}

fn is_blank(text: &str) -> bool {
    text.chars().all(is_kotlin_whitespace)
}

/// The UTF-8 size Kotlin's `encodeToByteArray` gives one UTF-16 unit of `ch`: a surrogate half
/// alone encodes as one `?`.
fn kotlin_unit_bytes(ch: char) -> [usize; 2] {
    if ch.len_utf16() == 2 {
        [1, 1]
    } else {
        [ch.len_utf8(), 0]
    }
}

/// Kotlin `limitLength`: `text` cut to `max_bytes`, counted per UTF-16 unit.
fn limit_length(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut result = String::new();
    let mut byte_count = 0;
    for ch in text.chars() {
        let [first, second] = kotlin_unit_bytes(ch);
        // Kotlin stops between the halves of a pair here, keeping a lone high surrogate.
        if byte_count + first + second > max_bytes {
            break;
        }
        result.push(ch);
        byte_count += first + second;
    }
    result
}

fn replace_chars(text: &str, replacement: char) -> String {
    text.chars()
        .map(|ch| {
            if is_illegal(ch) || is_control(ch) {
                replacement
            } else {
                ch
            }
        })
        .collect()
}

/// Kotlin `FileNameNormalizer.normalize(fileName)` with its defaults (`_`, extension kept).
pub fn normalize(file_name: &str) -> String {
    normalize_with(file_name, '_', true)
}

/// Kotlin `FileNameNormalizer.normalize(fileName, replacement, preserveExtension)`.
pub fn normalize_with(file_name: &str, replacement: char, preserve_extension: bool) -> String {
    if is_blank(file_name) {
        return "unnamed".into();
    }

    let last_dot = if preserve_extension {
        file_name.rfind('.')
    } else {
        None
    };
    let (base_name, extension) = if preserve_extension
        && file_name.starts_with('.')
        && last_dot == Some(0)
        && file_name.len() > 1
    {
        ("unnamed", file_name)
    } else {
        match last_dot {
            Some(index) if index > 0 => (&file_name[..index], &file_name[index..]),
            _ => (file_name, ""),
        }
    };

    let mut normalized = replace_chars(base_name, replacement);
    if WINDOWS_RESERVED_NAMES.contains(&normalized.to_uppercase().as_str()) {
        normalized.push(replacement);
    }
    let mut normalized = normalized.trim_matches([' ', '.']).to_owned();
    if normalized.is_empty() {
        normalized = "file".into();
    }

    let max_base_name_bytes = 50.max(255usize.saturating_sub(extension.len()));
    let normalized = limit_length(&normalized, max_base_name_bytes);

    if preserve_extension && !extension.is_empty() {
        let normalized_ext = format!(".{}", replace_chars(&extension[1..], replacement));
        return normalized + normalized_ext.trim_end_matches([' ', '.']);
    }
    normalized
}

/// Kotlin `FileNameNormalizer.isValid`: whether a name is portable as it is.
pub fn is_valid(file_name: &str) -> bool {
    if is_blank(file_name) {
        return false;
    }
    if file_name.chars().any(|ch| is_illegal(ch) || is_control(ch)) {
        return false;
    }
    let name_without_ext = file_name.split('.').next().unwrap_or_default();
    if WINDOWS_RESERVED_NAMES.contains(&name_without_ext.to_uppercase().as_str()) {
        return false;
    }
    if file_name.starts_with([' ', '.']) || file_name.ends_with([' ', '.']) {
        return false;
    }
    file_name.len() <= 255
}

/// Ports of Kotlin `FileNameNormalizerTest`. The golden fixture
/// (`tests/kotlin_file_tree_golden.rs`) covers the edge cases.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basic_names_are_unchanged() {
        for name in [
            "test.txt",
            "document.pdf",
            "image.png",
            "data.zip",
            "archive.tar.gz",
            "backup.7z",
            "script.js",
            "style.css",
            "test.file.zip",
            "my.data.backup.tar.gz",
            "config.v1.2.json",
            "valid-filename.txt",
            "file_name_123.pdf",
            "Document-v2.docx",
            "测试文件.txt",
            "файл.pdf",
            "ファイル.doc",
        ] {
            assert_eq!(normalize(name), name);
        }
    }

    #[test]
    fn illegal_and_control_characters_are_replaced() {
        for ch in [
            '<', '>', ':', '"', '|', '?', '*', '\\', '/', '\0', '\u{1}', '\u{1F}', '\u{7F}',
        ] {
            assert_eq!(normalize(&format!("test{ch}file.txt")), "test_file.txt");
        }
        assert_eq!(normalize("test<>|?file.txt"), "test____file.txt");
        assert_eq!(normalize("🚀<test.txt"), "🚀_test.txt");
        assert_eq!(normalize("test.tx<t"), "test.tx_t");
        assert_eq!(normalize("test.t|xt"), "test.t_xt");
        assert_eq!(normalize("test.*xt"), "test._xt");
    }

    #[test]
    fn windows_reserved_names_get_a_suffix() {
        for (name, expected) in [
            ("CON", "CON_"),
            ("PRN.txt", "PRN_.txt"),
            ("AUX", "AUX_"),
            ("NUL.log", "NUL_.log"),
            ("COM1", "COM1_"),
            ("COM9.cfg", "COM9_.cfg"),
            ("LPT1", "LPT1_"),
            ("LPT9.txt", "LPT9_.txt"),
            ("con", "con_"),
            ("prn.txt", "prn_.txt"),
        ] {
            assert_eq!(normalize(name), expected);
        }
    }

    #[test]
    fn spaces_and_dots_are_trimmed() {
        assert_eq!(normalize(" test.txt "), "test.txt");
        assert_eq!(normalize(".test.txt."), "test.txt");
        assert_eq!(normalize("  ..test.txt..  "), "test.txt");
        assert_eq!(normalize("..."), "file");
        assert_eq!(normalize("test .txt"), "test.txt");
    }

    #[test]
    fn blank_names_are_unnamed() {
        for name in ["", "   ", "\t\n"] {
            assert_eq!(normalize(name), "unnamed");
        }
    }

    #[test]
    fn the_replacement_and_extension_flag_apply() {
        assert_eq!(normalize_with("test<file.txt", '-', true), "test-file.txt");
        assert_eq!(normalize_with("test|file.txt", '@', true), "test@file.txt");
        assert_eq!(normalize_with("test?file.txt", '+', true), "test+file.txt");
        assert_eq!(normalize_with("data.zip", '_', false), "data.zip");
        assert_eq!(
            normalize_with("archive.tar.gz", '_', false),
            "archive.tar.gz"
        );
        assert_eq!(normalize_with(".txt", '_', false), "txt");
    }

    #[test]
    fn dot_files_keep_their_extension() {
        assert_eq!(normalize(".txt"), "unnamed.txt");
        assert_eq!(normalize(".pdf"), "unnamed.pdf");
        assert_eq!(normalize(".config"), "unnamed.config");
        assert_eq!(normalize("version.1.2.3"), "version.1.2.3");
    }

    #[test]
    fn long_names_are_cut_before_the_extension() {
        let normalized = normalize(&format!("{}.txt", "a".repeat(300)));
        assert!(normalized.len() <= 255);
        assert!(normalized.ends_with(".txt"));
    }

    #[test]
    fn real_world_names() {
        for (name, expected) in [
            ("Document: Title.docx", "Document_ Title.docx"),
            ("File|Backup|2023.zip", "File_Backup_2023.zip"),
            ("Project*v1.2*final.pdf", "Project_v1.2_final.pdf"),
            ("Data<Analysis>.xlsx", "Data_Analysis_.xlsx"),
            ("Meeting Notes/Jan/15.txt", "Meeting Notes_Jan_15.txt"),
        ] {
            assert_eq!(normalize(name), expected);
        }
    }

    #[test]
    fn validation() {
        for name in ["test.txt", "document.pdf", "image123.png", "valid_name.zip"] {
            assert!(is_valid(name), "{name}");
        }
        for name in [
            "",
            "   ",
            "test<file.txt",
            "test>file.txt",
            "CON",
            "PRN.txt",
            " test.txt",
            "test.txt ",
            ".test.txt",
            "test.txt.",
            "test\0file.txt",
        ] {
            assert!(!is_valid(name), "{name:?}");
        }
        assert!(!is_valid(&"a".repeat(300)));
    }
}
