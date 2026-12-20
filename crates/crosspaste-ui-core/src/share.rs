//! Shared desktop share targets, RFC 3986 query encoding, and share URL construction.
//!
//! Ported 1:1 from Kotlin `DesktopAppShareService.kt` (`appSharePlatformList`, pastel tile colors,
//! copy-before-open behavior, and web composer endpoints) across macOS, Windows, and Linux.

use crate::layout_metrics::crosspaste_download_url;

/// Number of columns in the 4×2 share platform grid.
pub const SHARE_PLATFORM_COLUMNS: usize = 4;

/// Delay between local-only clipboard copy and opening the external composer for platforms that
/// require pasting the copied text (`Facebook`, `LinkedIn`, `Mail`).
pub const SHARE_COPY_BEFORE_OPEN_DELAY_MS: u64 = 2_000;

/// Desktop share targets matching Kotlin `DesktopAppShareService.appSharePlatformList` order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SharePlatform {
    X,
    Weibo,
    Facebook,
    Reddit,
    LinkedIn,
    Telegram,
    Mail,
    Clipboard,
}

/// Static display and behavior specification for one share platform.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharePlatformSpec {
    pub platform: SharePlatform,
    pub name: String,
    pub badge_background_argb: u32,
    pub icon_tint_argb: Option<u32>,
    pub copies_before_opening: bool,
    pub opens_external_target: bool,
}

/// Localized share text and download URL payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharePayload {
    pub title: String,
    pub content: String,
    pub share_url: String,
    pub share_text: String,
}

impl SharePayload {
    pub fn new(title: String, content: String, share_url: String) -> Self {
        let share_text = format!("{content}\n{share_url}");
        Self {
            title,
            content,
            share_url,
            share_text,
        }
    }
}

impl SharePlatform {
    pub const ALL: [Self; 8] = [
        Self::X,
        Self::Weibo,
        Self::Facebook,
        Self::Reddit,
        Self::LinkedIn,
        Self::Telegram,
        Self::Mail,
        Self::Clipboard,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Self::X => "X",
            Self::Weibo => "Weibo",
            Self::Facebook => "Facebook",
            Self::Reddit => "Reddit",
            Self::LinkedIn => "LinkedIn",
            Self::Telegram => "Telegram",
            Self::Mail => "Mail",
            Self::Clipboard => "Clipboard",
        }
    }

    /// Rounded tile background ARGB matching Kotlin `AppSharePlatform.ButtonPlatform()`.
    pub const fn badge_background_argb(self) -> u32 {
        match self {
            Self::X => 0xFFF2_F2F2,
            Self::Weibo => 0xFFFD_ECEE,
            Self::Facebook => 0xFFE7_F3FF,
            Self::Reddit => 0xFFFF_E9E0,
            Self::LinkedIn => 0xFFF5_F5F5,
            Self::Telegram => 0xFFE9_F6FB,
            Self::Mail => 0xFFE8_F0FE,
            Self::Clipboard => 0xFFF1_F3F4,
        }
    }

    /// Explicit tint ARGB for monochrome icons (`None` preserves original colors for multicolor
    /// brand SVGs).
    pub const fn icon_tint_argb(self) -> Option<u32> {
        match self {
            Self::X => Some(0xFF00_0000),
            Self::Weibo | Self::Facebook | Self::Reddit | Self::LinkedIn | Self::Telegram => None,
            Self::Mail => Some(0xFF42_85F4),
            Self::Clipboard => Some(0xFF5F_6368),
        }
    }

    /// Platforms that copy `share_text` with `local_only = true` and emit a `copy_successful`
    /// toast before opening the target app or web composer.
    pub const fn copies_before_opening(self) -> bool {
        matches!(
            self,
            Self::Facebook | Self::LinkedIn | Self::Mail | Self::Clipboard
        )
    }

    pub const fn opens_external_target(self) -> bool {
        !matches!(self, Self::Clipboard)
    }

    pub fn spec(self) -> SharePlatformSpec {
        SharePlatformSpec {
            platform: self,
            name: self.name().to_owned(),
            badge_background_argb: self.badge_background_argb(),
            icon_tint_argb: self.icon_tint_argb(),
            copies_before_opening: self.copies_before_opening(),
            opens_external_target: self.opens_external_target(),
        }
    }

    pub fn build_url(self, payload: &SharePayload) -> Option<String> {
        build_share_url(self, payload)
    }

    /// Returns the localized error key and optional detail body when opening `target_url` fails.
    pub fn open_failure_notification(self, target_url: &str) -> (&'static str, Option<String>) {
        if self == Self::Mail {
            ("failed_to_open_email_client", None)
        } else {
            ("failed_to_open_link", Some(target_url.to_owned()))
        }
    }
}

/// Strict ASCII RFC 3986 unreserved percent-encoding over UTF-8 bytes so query parameter
/// delimiters (`&`, `=`, `+`, `?`, `#`), spaces, CJK, and emoji are always encoded cleanly.
pub fn encode_rfc3986_query_value(value: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0F) as usize] as char);
        }
    }
    out
}

/// Returns specifications for all 8 share platforms in canonical Kotlin display order.
pub fn all_share_platform_specs() -> Vec<SharePlatformSpec> {
    SharePlatform::ALL.iter().map(|p| p.spec()).collect()
}

/// Returns the specification for a single share platform.
pub fn share_platform_spec(platform: SharePlatform) -> SharePlatformSpec {
    platform.spec()
}

/// Builds a localized [`SharePayload`] using the locale-aware CrossPaste download URL.
pub fn build_share_payload(locale_code: &str, title: &str, content: &str) -> SharePayload {
    let download_url = crosspaste_download_url(locale_code);
    SharePayload::new(title.to_owned(), content.to_owned(), download_url)
}

/// Builds the target external URL for `platform` (or `None` for `Clipboard`).
pub fn build_share_url(platform: SharePlatform, payload: &SharePayload) -> Option<String> {
    match platform {
        SharePlatform::X => Some(format!(
            "https://x.com/intent/post?text={}",
            encode_rfc3986_query_value(&payload.share_text)
        )),
        SharePlatform::Weibo => Some(format!(
            "https://service.weibo.com/share/share.php?title={}",
            encode_rfc3986_query_value(&payload.share_text)
        )),
        SharePlatform::Facebook => Some(format!(
            "https://www.facebook.com/sharer/sharer.php?u={}",
            encode_rfc3986_query_value(&payload.share_url)
        )),
        SharePlatform::Reddit => Some(format!(
            "https://www.reddit.com/submit?title={}&url={}",
            encode_rfc3986_query_value(&payload.title),
            encode_rfc3986_query_value(&payload.share_url)
        )),
        SharePlatform::LinkedIn => Some(format!(
            "https://www.linkedin.com/sharing/share-offsite/?mini=true&url={}",
            encode_rfc3986_query_value(&payload.share_url)
        )),
        SharePlatform::Telegram => Some(format!(
            "https://t.me/share/url?url={}&text={}",
            encode_rfc3986_query_value(&payload.share_url),
            encode_rfc3986_query_value(&payload.content)
        )),
        SharePlatform::Mail => Some("mailto:".to_owned()),
        SharePlatform::Clipboard => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc3986_query_encoding_escapes_delimiters_spaces_and_utf8() {
        assert_eq!(encode_rfc3986_query_value(""), "");
        assert_eq!(encode_rfc3986_query_value("abc-_.~09"), "abc-_.~09");
        assert_eq!(
            encode_rfc3986_query_value("a&b=c+d?e#f 100%"),
            "a%26b%3Dc%2Bd%3Fe%23f%20100%25"
        );
        assert_eq!(encode_rfc3986_query_value("你好"), "%E4%BD%A0%E5%A5%BD");
    }

    #[test]
    fn share_platform_specs_and_urls_match_kotlin_order_and_rules() {
        let specs = all_share_platform_specs();
        assert_eq!(specs.len(), 8);
        assert_eq!(specs[0].platform, SharePlatform::X);
        assert_eq!(specs[7].platform, SharePlatform::Clipboard);

        assert!(!SharePlatform::X.copies_before_opening());
        assert!(!SharePlatform::Weibo.copies_before_opening());
        assert!(SharePlatform::Facebook.copies_before_opening());
        assert!(!SharePlatform::Reddit.copies_before_opening());
        assert!(SharePlatform::LinkedIn.copies_before_opening());
        assert!(!SharePlatform::Telegram.copies_before_opening());
        assert!(SharePlatform::Mail.copies_before_opening());
        assert!(SharePlatform::Clipboard.copies_before_opening());

        assert_eq!(SharePlatform::X.icon_tint_argb(), Some(0xFF00_0000));
        assert!(SharePlatform::Weibo.icon_tint_argb().is_none());
        assert!(SharePlatform::Facebook.icon_tint_argb().is_none());
        assert!(SharePlatform::Reddit.icon_tint_argb().is_none());
        assert!(SharePlatform::LinkedIn.icon_tint_argb().is_none());
        assert!(SharePlatform::Telegram.icon_tint_argb().is_none());
        assert_eq!(SharePlatform::Mail.icon_tint_argb(), Some(0xFF42_85F4));
        assert_eq!(SharePlatform::Clipboard.icon_tint_argb(), Some(0xFF5F_6368));

        let payload = build_share_payload("zh", "CrossPaste", "Copy & Paste");
        assert_eq!(payload.share_url, "https://crosspaste.com/download");
        assert_eq!(
            payload.share_text,
            "Copy & Paste\nhttps://crosspaste.com/download"
        );

        assert_eq!(
            build_share_url(SharePlatform::X, &payload).as_deref(),
            Some(
                "https://x.com/intent/post?text=Copy%20%26%20Paste%0Ahttps%3A%2F%2Fcrosspaste.com%2Fdownload"
            )
        );
        assert_eq!(
            build_share_url(SharePlatform::Telegram, &payload).as_deref(),
            Some(
                "https://t.me/share/url?url=https%3A%2F%2Fcrosspaste.com%2Fdownload&text=Copy%20%26%20Paste"
            )
        );
        assert_eq!(
            build_share_url(SharePlatform::Mail, &payload).as_deref(),
            Some("mailto:")
        );
        assert_eq!(build_share_url(SharePlatform::Clipboard, &payload), None);

        assert_eq!(
            SharePlatform::Mail.open_failure_notification("mailto:"),
            ("failed_to_open_email_client", None)
        );
        assert_eq!(
            SharePlatform::X.open_failure_notification("https://x.com/intent/post?text=hi"),
            (
                "failed_to_open_link",
                Some("https://x.com/intent/post?text=hi".to_owned())
            )
        );
    }
}
