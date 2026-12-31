//! Port of Kotlin `DesktopSearchContentService` (with the `SearchContentService` interface,
//! which has no other desktop implementation): splits text into the words the paste search
//! index (`pasteSearchContent`, FTS5) stores and the words a search looks up.
//!
//! Both sides must split text exactly as the Kotlin app did: rows written by Kotlin are
//! searched with Rust-made terms, and a term only matches a stored word it prefixes. Kotlin
//! uses ICU4J's root-locale word `BreakIterator`, which segments Chinese, Japanese, and the
//! South-East Asian scripts with dictionaries; ICU4X's dictionary segmenter uses the same
//! rules and dictionaries (checked against `kotlin_golden.json` `searchTerms`).

use std::sync::LazyLock;

use icu_properties::props::GeneralCategory;
use icu_properties::{CodePointMapData, CodePointMapDataBorrowed};
use icu_segmenter::options::WordBreakInvariantOptions;
use icu_segmenter::{WordSegmenter, WordSegmenterBorrowed};

use crate::text::kotlin_trim;

/// The text stored in `pasteSearchContent`: the source app name, then the words of each
/// content string, without duplicates, separated by spaces.
pub fn create_search_content<'a>(
    source: Option<&str>,
    search_contents: impl IntoIterator<Item = &'a str>,
) -> String {
    let mut tokens: Vec<String> = source.map(str::to_owned).into_iter().collect();
    for text in search_contents {
        push_words(text, &mut tokens);
    }
    distinct_non_empty(tokens).join(" ")
}

/// The words of a search query, without duplicates.
pub fn create_search_terms(query: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    push_words(query, &mut tokens);
    distinct_non_empty(tokens)
}

/// Built once: loading the dictionaries is not free, and the data is static.
static SEGMENTER: LazyLock<WordSegmenterBorrowed<'static>> =
    LazyLock::new(|| WordSegmenter::new_dictionary(WordBreakInvariantOptions::default()));

const GENERAL_CATEGORY: CodePointMapDataBorrowed<'static, GeneralCategory> =
    CodePointMapData::<GeneralCategory>::new();

/// Kotlin `setTokens`: every word segment, trimmed, that holds a letter or a digit.
fn push_words(text: &str, tokens: &mut Vec<String>) {
    let breaks: Vec<usize> = SEGMENTER.segment_str(text).collect();
    for pair in breaks.windows(2) {
        let word = kotlin_trim(&text[pair[0]..pair[1]]);
        if !word.is_empty() && word.chars().any(is_letter_or_digit) {
            tokens.push(word.to_owned());
        }
    }
}

fn distinct_non_empty(tokens: Vec<String>) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    tokens
        .into_iter()
        .filter(|token| !token.is_empty() && seen.insert(token.clone()))
        .collect()
}

/// Kotlin `Char.isLetterOrDigit` on UTF-16 units: a letter (`Lu`, `Ll`, `Lt`, `Lm`, `Lo`) or a
/// decimal digit (`Nd`). A character outside the BMP is two surrogate units, neither of which
/// is a letter or digit to Kotlin.
fn is_letter_or_digit(c: char) -> bool {
    u32::from(c) <= 0xFFFF
        && matches!(
            GENERAL_CATEGORY.get(c),
            GeneralCategory::UppercaseLetter
                | GeneralCategory::LowercaseLetter
                | GeneralCategory::TitlecaseLetter
                | GeneralCategory::ModifierLetter
                | GeneralCategory::OtherLetter
                | GeneralCategory::DecimalNumber
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_words_and_drops_punctuation() {
        assert_eq!(
            create_search_terms("Hello, world! hello"),
            ["Hello", "world", "hello"]
        );
    }

    #[test]
    fn source_comes_first_and_duplicates_go() {
        assert_eq!(
            create_search_content(Some("Safari"), ["a b", "b c"]),
            "Safari a b c"
        );
        assert_eq!(create_search_content(None, [""]), "");
    }

    #[test]
    fn thai_dictionary_segmentation_keeps_index_and_query_consistent() {
        assert_eq!(create_search_terms("ประเทศไทย"), ["ประเทศไทย"]);
        let indexed = create_search_terms("สวัสดีครับ");
        let query = create_search_terms("สวัสดี");
        assert_eq!(query, ["สวัสดี"]);
        assert!(
            indexed.iter().any(|word| word == &query[0]),
            "indexed terms {indexed:?} must contain query term {query:?}"
        );
    }
}
