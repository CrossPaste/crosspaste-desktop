//! Product-facing changelog loader and version badge evaluation.
//!
//! Mirrors Kotlin `com.crosspaste.app.ChangelogService` and `MainMenuView.kt` badge logic:
//! - Bundles localized `whats-new/<locale>.md` files for all 10 desktop locales, falling back
//!   per-version to English (`whats-new/en.md`) when a locale omits historical entries.
//! - Parses `# [version] - date` sections and trims leading/trailing blank body lines.
//! - Compares semver strings for the sidebar unread changelog dot.

const WHATS_NEW_DE: &str = include_str!("../whats-new/de.md");
const WHATS_NEW_EN: &str = include_str!("../whats-new/en.md");
const WHATS_NEW_ES: &str = include_str!("../whats-new/es.md");
const WHATS_NEW_FA: &str = include_str!("../whats-new/fa.md");
const WHATS_NEW_FR: &str = include_str!("../whats-new/fr.md");
const WHATS_NEW_JA: &str = include_str!("../whats-new/ja.md");
const WHATS_NEW_KO: &str = include_str!("../whats-new/ko.md");
const WHATS_NEW_PT: &str = include_str!("../whats-new/pt.md");
const WHATS_NEW_ZH: &str = include_str!("../whats-new/zh.md");
const WHATS_NEW_ZH_HANT: &str = include_str!("../whats-new/zh-Hant.md");

/// A single product-facing release note section parsed from `whats-new/{language}.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangelogEntry {
    pub version: String,
    pub date: String,
    pub body: Vec<String>,
}

/// Loads bundled product changelog entries for `locale`, resolving canonical/legacy/regional
/// tags via `crate::i18n::resolve_supported_locale` and falling back per-version to `en.md`.
pub fn load_changelog_entries(locale: &str) -> Vec<ChangelogEntry> {
    let canonical =
        crate::i18n::resolve_supported_locale(locale).unwrap_or(crate::i18n::DEFAULT_LOCALE);
    let fallback = parse_changelog(WHATS_NEW_EN);
    let localized_raw = match canonical {
        "de" => WHATS_NEW_DE,
        "en" => return fallback,
        "es" => WHATS_NEW_ES,
        "fa" => WHATS_NEW_FA,
        "fr" => WHATS_NEW_FR,
        "ja" => WHATS_NEW_JA,
        "ko" => WHATS_NEW_KO,
        "pt" => WHATS_NEW_PT,
        "zh" => WHATS_NEW_ZH,
        "zh-Hant" => WHATS_NEW_ZH_HANT,
        _ => return fallback,
    };
    merge_changelog_entries(parse_changelog(localized_raw), fallback)
}

/// Merges localized changelog entries with the English fallback while preserving `fallback`
/// version ordering. Versions present in `localized` replace their fallback counterpart; any
/// localized-only versions are prepended in their original order.
fn merge_changelog_entries(
    localized: Vec<ChangelogEntry>,
    fallback: Vec<ChangelogEntry>,
) -> Vec<ChangelogEntry> {
    let mut localized_by_version: std::collections::HashMap<String, ChangelogEntry> =
        std::collections::HashMap::with_capacity(localized.len());
    let mut localized_order: Vec<String> = Vec::with_capacity(localized.len());
    for entry in localized {
        if !localized_by_version.contains_key(&entry.version) {
            localized_order.push(entry.version.clone());
        }
        localized_by_version.insert(entry.version.clone(), entry);
    }

    let fallback_versions: std::collections::HashSet<String> =
        fallback.iter().map(|e| e.version.clone()).collect();

    let mut merged = Vec::with_capacity(fallback.len() + localized_order.len());
    for version in localized_order {
        if !fallback_versions.contains(&version)
            && let Some(entry) = localized_by_version.remove(&version)
        {
            merged.push(entry);
        }
    }
    for entry in fallback {
        if let Some(loc_entry) = localized_by_version.remove(&entry.version) {
            merged.push(loc_entry);
        } else {
            merged.push(entry);
        }
    }
    merged
}

/// Parses `# [version] - date` markdown sections matching Kotlin `ChangelogService.parse`.
pub fn parse_changelog(text: &str) -> Vec<ChangelogEntry> {
    let mut entries = Vec::new();
    let mut current_version: Option<String> = None;
    let mut current_date = String::new();
    let mut current_body: Vec<String> = Vec::new();

    let flush = |entries: &mut Vec<ChangelogEntry>,
                 version: &mut Option<String>,
                 date: &mut String,
                 body: &mut Vec<String>| {
        if let Some(ver) = version.take() {
            entries.push(ChangelogEntry {
                version: ver,
                date: std::mem::take(date),
                body: trim_blank_edges(std::mem::take(body)),
            });
        }
    };

    for line in text.lines() {
        if let Some((ver, date)) = parse_version_header(line.trim()) {
            flush(
                &mut entries,
                &mut current_version,
                &mut current_date,
                &mut current_body,
            );
            current_version = Some(ver);
            current_date = date;
        } else if current_version.is_some() {
            current_body.push(line.to_owned());
        }
    }
    flush(
        &mut entries,
        &mut current_version,
        &mut current_date,
        &mut current_body,
    );
    entries
}

fn parse_version_header(trimmed: &str) -> Option<(String, String)> {
    let rest = trimmed.strip_prefix('#')?.trim_start();
    let rest = rest.strip_prefix('[')?;
    let close_idx = rest.find(']')?;
    let version = rest[..close_idx].trim();
    if version.is_empty() {
        return None;
    }
    let after_bracket = rest[close_idx + 1..].trim_start();
    let date = after_bracket.strip_prefix('-')?.trim();
    if date.is_empty() {
        return None;
    }
    Some((version.to_owned(), date.to_owned()))
}

fn trim_blank_edges(lines: Vec<String>) -> Vec<String> {
    let start = lines.iter().position(|line| !line.trim().is_empty());
    let Some(start) = start else {
        return Vec::new();
    };
    let end = lines
        .iter()
        .rposition(|line| !line.trim().is_empty())
        .unwrap_or(start);
    lines[start..=end].to_vec()
}

/// Parsed semantic version `(major, minor, patch, pre_release)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSemver {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre_release: Option<String>,
}

/// Parses a `major.minor.patch[-pre][+build]` string (accepting an optional leading `v`/`V`).
pub fn parse_semver(raw: &str) -> Option<ParsedSemver> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    if trimmed.is_empty() {
        return None;
    }
    let without_build = trimmed.split('+').next().unwrap_or(trimmed);
    let (core, pre) = match without_build.split_once('-') {
        Some((c, p)) if !p.is_empty() => (c, Some(p.to_owned())),
        Some((c, _)) => (c, None),
        None => (without_build, None),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(ParsedSemver {
        major,
        minor,
        patch,
        pre_release: pre,
    })
}

impl Ord for ParsedSemver {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.pre_release, &other.pre_release) {
                (None, None) => std::cmp::Ordering::Equal,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (Some(_), None) => std::cmp::Ordering::Less,
                (Some(a), Some(b)) => compare_prerelease(a, b),
            })
    }
}

impl PartialOrd for ParsedSemver {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

fn compare_prerelease(a: &str, b: &str) -> std::cmp::Ordering {
    let mut a_parts = a.split('.');
    let mut b_parts = b.split('.');
    loop {
        match (a_parts.next(), b_parts.next()) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, Some(_)) => return std::cmp::Ordering::Less,
            (Some(_), None) => return std::cmp::Ordering::Greater,
            (Some(ap), Some(bp)) => {
                let ord = match (ap.parse::<u64>(), bp.parse::<u64>()) {
                    (Ok(an), Ok(bn)) => an.cmp(&bn),
                    (Ok(_), Err(_)) => std::cmp::Ordering::Less,
                    (Err(_), Ok(_)) => std::cmp::Ordering::Greater,
                    (Err(_), Err(_)) => ap.cmp(bp),
                };
                if ord != std::cmp::Ordering::Equal {
                    return ord;
                }
            }
        }
    }
}

/// Returns `true` when `candidate` is strictly newer than `current` per semver ordering.
pub fn is_newer_version(candidate: &str, current: &str) -> bool {
    match (parse_semver(candidate), parse_semver(current)) {
        (Some(cand), Some(curr)) => cand > curr,
        _ => false,
    }
}

/// Inline markdown segment parsed from a bundled changelog line (matching Kotlin
/// `ChangeLogContentView.kt`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangelogInlineSegment {
    Text { value: String },
    Bold { value: String },
    Link { url: String, display: String },
}

const TRAILING_URL_PUNCTUATION: &[char] = &['.', ',', ';', ':', ')', ']', '。', '，', '）'];

/// Parses `**bold**` spans and bare `http(s)://...` clickable URLs from a changelog line,
/// stripping trailing sentence punctuation from URLs and coalescing adjacent text runs.
pub fn parse_changelog_inline(text: &str) -> Vec<ChangelogInlineSegment> {
    if text.is_empty() {
        return Vec::new();
    }

    let mut result = Vec::new();
    let mut cursor = 0;

    while cursor < text.len() {
        let Some(rel_start) = text[cursor..].find("**") else {
            append_linkified(&text[cursor..], &mut result);
            break;
        };
        let start = cursor + rel_start;
        if start > cursor {
            append_linkified(&text[cursor..start], &mut result);
        }

        let after_start = start + 2;
        let Some(rel_end) = text[after_start..].find("**") else {
            append_linkified(&text[start..], &mut result);
            break;
        };
        let end = after_start + rel_end;
        let bold_text = &text[after_start..end];
        if !bold_text.is_empty() {
            result.push(ChangelogInlineSegment::Bold {
                value: bold_text.to_owned(),
            });
        }
        cursor = end + 2;
    }

    result
}

fn append_text(value: &str, out: &mut Vec<ChangelogInlineSegment>) {
    if value.is_empty() {
        return;
    }
    if let Some(ChangelogInlineSegment::Text { value: prev }) = out.last_mut() {
        prev.push_str(value);
    } else {
        out.push(ChangelogInlineSegment::Text {
            value: value.to_owned(),
        });
    }
}

fn append_linkified(text: &str, out: &mut Vec<ChangelogInlineSegment>) {
    let mut cursor = 0;
    while cursor < text.len() {
        let rest = &text[cursor..];
        let next_http = rest.find("http://").map(|idx| (idx, "http://".len()));
        let next_https = rest.find("https://").map(|idx| (idx, "https://".len()));
        let (rel_idx, scheme_len) = match (next_http, next_https) {
            (Some((a, la)), Some((b, lb))) => {
                if a <= b {
                    (a, la)
                } else {
                    (b, lb)
                }
            }
            (Some(pair), None) | (None, Some(pair)) => pair,
            (None, None) => {
                append_text(rest, out);
                return;
            }
        };

        let start = cursor + rel_idx;
        let url_tail = &text[start..];
        let end_rel = url_tail.find(char::is_whitespace).unwrap_or(url_tail.len());
        // Mirror `https?://\S+`: require at least one non-whitespace char after `://`.
        if end_rel <= scheme_len {
            append_text(&text[cursor..start + scheme_len], out);
            cursor = start + scheme_len;
            continue;
        }

        if start > cursor {
            append_text(&text[cursor..start], out);
        }

        let raw_match = &url_tail[..end_rel];
        let trimmed = raw_match.trim_end_matches(TRAILING_URL_PUNCTUATION);
        let suffix = &raw_match[trimmed.len()..];

        if !trimmed.is_empty() {
            out.push(ChangelogInlineSegment::Link {
                url: trimmed.to_owned(),
                display: trimmed.to_owned(),
            });
        }
        if !suffix.is_empty() {
            append_text(suffix, out);
        }

        cursor = start + end_rel;
    }
}

/// Structural line classification for changelog markdown bodies matching Kotlin
/// `ChangeLogContentView.kt`, macOS `ChangeLogView.swift`, and Windows `ChangeLogPageView.cs`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangelogLineKind {
    Blank,
    Heading { text: String },
    Bullet { text: String },
    Body { text: String },
}

/// Classifies a single changelog body line into blank, `## ` heading, `- ` bullet, or body text.
pub fn parse_changelog_line(line: &str) -> ChangelogLineKind {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        ChangelogLineKind::Blank
    } else if let Some(rest) = trimmed.strip_prefix("## ") {
        ChangelogLineKind::Heading {
            text: rest.trim().to_owned(),
        }
    } else if let Some(rest) = trimmed.strip_prefix("- ") {
        ChangelogLineKind::Bullet {
            text: rest.trim().to_owned(),
        }
    } else {
        ChangelogLineKind::Body {
            text: trimmed.to_owned(),
        }
    }
}

/// Result of splitting bundled changelog entries into the primary (current-version) entry and
/// remaining historical entries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangelogEntrySelection {
    pub primary: Option<ChangelogEntry>,
    pub remaining: Vec<ChangelogEntry>,
}

/// Selects the primary (current-version) changelog entry and remaining historical entries,
/// matching Kotlin `ChangeLogContentView.kt`.
pub fn select_changelog_entries(
    entries: &[ChangelogEntry],
    current_version: &str,
) -> ChangelogEntrySelection {
    if entries.is_empty() {
        return ChangelogEntrySelection {
            primary: None,
            remaining: Vec::new(),
        };
    }
    let primary_idx = entries
        .iter()
        .position(|e| e.version == current_version)
        .unwrap_or(0);
    let primary = entries[primary_idx].clone();
    let remaining = entries
        .iter()
        .enumerate()
        .filter(|&(i, _)| i != primary_idx)
        .map(|(_, e)| e.clone())
        .collect();
    ChangelogEntrySelection {
        primary: Some(primary),
        remaining,
    }
}

/// Returns `true` when the unread changelog badge should be shown in the sidebar,
/// matching Kotlin `MainMenuView.kt`: `lastSeenChangelogVersion` is non-blank and `< currentVersion`.
pub fn should_show_changelog_badge(last_seen: &str, current_version: &str) -> bool {
    if last_seen.trim().is_empty() {
        return false;
    }
    is_newer_version(current_version, last_seen)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_en_and_zh_changelogs_parse_cleanly() {
        let en = load_changelog_entries("en");
        let zh = load_changelog_entries("zh");
        let zh_hant = load_changelog_entries("zh-Hant");
        assert!(!en.is_empty());
        assert!(!zh.is_empty());
        assert_eq!(en[0].version, "3.0.1");
        assert_eq!(zh[0].version, "3.0.1");
        assert_eq!(zh_hant[0].version, "3.0.1");
        assert_eq!(en[1].version, "3.0.0");
        assert_eq!(zh[1].version, "3.0.0");
        assert_eq!(zh_hant[1].version, "3.0.0");
        assert_eq!(en[2].version, "2.3.2");
        assert_eq!(zh[2].version, "2.3.2");
        assert_eq!(zh_hant.len(), en.len());
        for idx in 0..2 {
            assert_ne!(zh_hant[idx].body, zh[idx].body);
            assert_ne!(zh_hant[idx].body, en[idx].body);
            assert!(!en[idx].body.is_empty());
        }
        assert_eq!(&zh_hant[2..], &en[2..]);

        for locale in ["de", "es", "fa", "fr", "ja", "ko", "pt", "zh-Hant"] {
            let entries = load_changelog_entries(locale);
            assert_eq!(entries.len(), en.len(), "entry count mismatch for {locale}");
            assert_eq!(
                entries[0].version, "3.0.1",
                "top version mismatch for {locale}"
            );
            assert_eq!(
                entries[1].version, "3.0.0",
                "second version mismatch for {locale}"
            );
            assert_ne!(
                entries[0].body, en[0].body,
                "expected localized 3.0.1 for {locale}"
            );
            assert_ne!(
                entries[1].body, en[1].body,
                "expected localized 3.0.0 for {locale}"
            );
            assert_eq!(
                &entries[2..],
                &en[2..],
                "expected English fallback for 2.x in {locale}"
            );
        }

        // Verify legacy, regional, and unknown aliases.
        assert_eq!(load_changelog_entries("zh_hant"), zh_hant);
        assert_eq!(load_changelog_entries("zh-TW"), zh_hant);
        assert_eq!(load_changelog_entries("zh-HK"), zh_hant);
        assert_eq!(load_changelog_entries("zh-CN"), zh);
        assert_eq!(load_changelog_entries("zh-Hans"), zh);
        assert_eq!(
            load_changelog_entries("pt-BR"),
            load_changelog_entries("pt")
        );
        assert_eq!(load_changelog_entries("en-US"), en);
        assert_eq!(
            load_changelog_entries("fa-IR"),
            load_changelog_entries("fa")
        );
        assert_eq!(load_changelog_entries("xx"), en);
    }

    #[test]
    fn merge_changelog_entries_preserves_fallback_order_and_prepends_localized_only() {
        let fallback = vec![
            ChangelogEntry {
                version: "3.0.0".into(),
                date: "2026-12-22".into(),
                body: vec!["en-3.0.0".into()],
            },
            ChangelogEntry {
                version: "2.3.2".into(),
                date: "2026-12-04".into(),
                body: vec!["en-2.3.2".into()],
            },
        ];
        let localized = vec![
            ChangelogEntry {
                version: "3.1.0".into(),
                date: "2027-01-10".into(),
                body: vec!["loc-3.1.0".into()],
            },
            ChangelogEntry {
                version: "3.0.0".into(),
                date: "2026-12-22".into(),
                body: vec!["loc-3.0.0".into()],
            },
        ];
        let merged = merge_changelog_entries(localized, fallback);
        let versions: Vec<&str> = merged.iter().map(|e| e.version.as_str()).collect();
        assert_eq!(versions, vec!["3.1.0", "3.0.0", "2.3.2"]);
        assert_eq!(merged[1].body, vec!["loc-3.0.0"]);
        assert_eq!(merged[2].body, vec!["en-2.3.2"]);
    }

    #[test]
    fn parse_changelog_trims_blank_edges_and_ignores_preamble() {
        let sample = "\
Preamble text ignored

# [2.3.1] - 2026-10-28

## Search
Fixed issue.

# [2.3.0] - 2026-10-23

- Item one
- Item two

";
        let entries = parse_changelog(sample);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].version, "2.3.1");
        assert_eq!(entries[0].date, "2026-10-28");
        assert_eq!(entries[0].body, vec!["## Search", "Fixed issue."]);
        assert_eq!(entries[1].version, "2.3.0");
        assert_eq!(entries[1].body, vec!["- Item one", "- Item two"]);
    }

    #[test]
    fn semver_and_changelog_badge_match_kotlin_rules() {
        assert!(!should_show_changelog_badge("", "3.0.0"));
        assert!(!should_show_changelog_badge("3.0.0", "3.0.0"));
        assert!(!should_show_changelog_badge("3.1.0", "3.0.0"));
        assert!(should_show_changelog_badge("0.0.0", "3.0.0"));
        assert!(should_show_changelog_badge("2.3.1", "3.0.0"));
        assert!(is_newer_version("3.0.0", "3.0.0-beta.1"));
        assert!(is_newer_version("3.0.0-beta.2", "3.0.0-beta.1"));
    }

    #[test]
    fn parse_changelog_inline_handles_bold_links_trailing_punctuation_and_edge_cases() {
        let segments = parse_changelog_inline(
            "See **Release Notes** at https://crosspaste.com/docs/changelog. Also (https://github.com/CrossPaste/crosspaste-desktop), and **unclosed",
        );
        assert_eq!(
            segments,
            vec![
                ChangelogInlineSegment::Text {
                    value: "See ".into(),
                },
                ChangelogInlineSegment::Bold {
                    value: "Release Notes".into(),
                },
                ChangelogInlineSegment::Text {
                    value: " at ".into(),
                },
                ChangelogInlineSegment::Link {
                    url: "https://crosspaste.com/docs/changelog".into(),
                    display: "https://crosspaste.com/docs/changelog".into(),
                },
                ChangelogInlineSegment::Text {
                    value: ". Also (".into(),
                },
                ChangelogInlineSegment::Link {
                    url: "https://github.com/CrossPaste/crosspaste-desktop".into(),
                    display: "https://github.com/CrossPaste/crosspaste-desktop".into(),
                },
                ChangelogInlineSegment::Text {
                    value: "), and **unclosed".into(),
                },
            ]
        );

        // CJK trailing punctuation and bare scheme without host.
        let cjk =
            parse_changelog_inline("详情见（https://crosspaste.com/zh）， 以及 http:// 空白。");
        assert_eq!(
            cjk,
            vec![
                ChangelogInlineSegment::Text {
                    value: "详情见（".into(),
                },
                ChangelogInlineSegment::Link {
                    url: "https://crosspaste.com/zh".into(),
                    display: "https://crosspaste.com/zh".into(),
                },
                ChangelogInlineSegment::Text {
                    value: "）， 以及 http:// 空白。".into(),
                },
            ]
        );

        assert!(parse_changelog_inline("").is_empty());
        assert!(parse_changelog_inline("****").is_empty());
    }

    #[test]
    fn parse_changelog_line_and_entry_selector_match_kotlin() {
        assert_eq!(parse_changelog_line("   "), ChangelogLineKind::Blank);
        assert_eq!(
            parse_changelog_line("## New Features "),
            ChangelogLineKind::Heading {
                text: "New Features".into(),
            }
        );
        assert_eq!(
            parse_changelog_line("  - Added **MCP** support"),
            ChangelogLineKind::Bullet {
                text: "Added **MCP** support".into(),
            }
        );
        assert_eq!(
            parse_changelog_line("Additional details"),
            ChangelogLineKind::Body {
                text: "Additional details".into(),
            }
        );

        let v3 = ChangelogEntry {
            version: "3.0.0".into(),
            date: "2026-11-26".into(),
            body: vec!["## Highlights".into()],
        };
        let v2 = ChangelogEntry {
            version: "2.3.1".into(),
            date: "2026-09-01".into(),
            body: vec!["- Previous".into()],
        };
        let matched = select_changelog_entries(&[v3.clone(), v2.clone()], "2.3.1");
        assert_eq!(matched.primary, Some(v2.clone()));
        assert_eq!(matched.remaining, vec![v3.clone()]);

        let fallback = select_changelog_entries(&[v3.clone(), v2.clone()], "9.9.9");
        assert_eq!(fallback.primary, Some(v3));
        assert_eq!(fallback.remaining, vec![v2]);

        let empty = select_changelog_entries(&[], "3.0.0");
        assert_eq!(empty.primary, None);
        assert!(empty.remaining.is_empty());
    }
}
