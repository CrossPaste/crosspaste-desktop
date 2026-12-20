//! fzf-style subsequence fuzzy matcher for `crosspaste pick` (1:1 port of Kotlin `FuzzyMatch.kt`).

use std::collections::BTreeSet;

/// Result of matching a query against one display line: relevance `score` and the matched
/// Unicode scalar (`char`) indices for highlighting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuzzyMatch {
    pub score: i32,
    pub positions: Vec<usize>,
}

const SINGLE_HIT_SCORE: i32 = 1;
const CONSECUTIVE_HIT_SCORE: i32 = 3;
const EARLY_START_BONUS: i32 = 20;

/// Splits `query` on spaces/tabs and matches every term as a case-insensitive greedy leftmost
/// subsequence of `text`. Empty query matches everything with score 0.
pub fn fuzzy_match(query: &str, text: &str) -> Option<FuzzyMatch> {
    let terms: Vec<&str> = query.split([' ', '\t']).filter(|t| !t.is_empty()).collect();
    if terms.is_empty() {
        return Some(FuzzyMatch {
            score: 0,
            positions: Vec::new(),
        });
    }

    let chars: Vec<char> = text.chars().collect();
    let mut score = 0i32;
    let mut positions = BTreeSet::new();
    for term in terms {
        let m = match_term(term, &chars)?;
        score += m.score;
        positions.extend(m.positions);
    }
    Some(FuzzyMatch {
        score,
        positions: positions.into_iter().collect(),
    })
}

fn match_term(term: &str, chars: &[char]) -> Option<FuzzyMatch> {
    let mut positions = Vec::with_capacity(term.chars().count());
    let mut score = 0i32;
    let mut previous: isize = -2;
    let mut search_from = 0usize;

    for ch in term.chars() {
        let idx = index_of_ignore_case(chars, ch, search_from)?;
        positions.push(idx);
        score += if idx as isize == previous + 1 {
            CONSECUTIVE_HIT_SCORE
        } else {
            SINGLE_HIT_SCORE
        };
        previous = idx as isize;
        search_from = idx + 1;
    }

    if let Some(&first) = positions.first() {
        score += (EARLY_START_BONUS - first as i32).max(0);
    }
    Some(FuzzyMatch { score, positions })
}

fn index_of_ignore_case(chars: &[char], target: char, from: usize) -> Option<usize> {
    let target_lower = char_lower_single(target);
    for (i, &c) in chars.iter().enumerate().skip(from) {
        if char_lower_single(c) == target_lower {
            return Some(i);
        }
    }
    None
}

fn char_lower_single(ch: char) -> char {
    if ch.is_ascii() {
        ch.to_ascii_lowercase()
    } else {
        ch.to_lowercase().next().unwrap_or(ch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_query_matches_everything_with_zero_score() {
        let m = fuzzy_match("", "anything").unwrap();
        assert_eq!(m.score, 0);
        assert!(m.positions.is_empty());
    }

    #[test]
    fn subsequence_matches_case_insensitively() {
        let m = fuzzy_match("dkr", "Docker Compose").unwrap();
        assert_eq!(m.positions, vec![0, 3, 5]);
    }

    #[test]
    fn missing_character_fails_match() {
        assert_eq!(fuzzy_match("dockerx", "docker compose"), None);
    }

    #[test]
    fn consecutive_hits_score_higher_than_scattered() {
        let consecutive = fuzzy_match("dock", "dock").unwrap();
        let scattered = fuzzy_match("dock", "d o c k").unwrap();
        assert!(consecutive.score > scattered.score);
    }

    #[test]
    fn earlier_matches_score_higher_than_later() {
        let early = fuzzy_match("log", "log output here").unwrap();
        let late = fuzzy_match("log", "the program log").unwrap();
        assert!(early.score > late.score);
    }

    #[test]
    fn every_term_must_match_and_positions_merge() {
        assert_eq!(fuzzy_match("docker missing", "docker compose"), None);
        let m = fuzzy_match("dock comp", "docker compose").unwrap();
        assert_eq!(m.positions, vec![0, 1, 2, 3, 8, 9, 10]);
    }

    #[test]
    fn cjk_query_matches_by_char() {
        let m = fuzzy_match("剪贴", "跨设备剪贴板同步").unwrap();
        assert_eq!(m.positions, vec![3, 4]);
    }
}
