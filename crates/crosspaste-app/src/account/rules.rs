//! Shared validation and normalization rules for 6-digit email verification code login,
//! aligned with `crosspaste-cloud` (`/v1/auth/code/start` & `/v1/auth/code/verify`) and
//! `crosspaste-mobile`'s `EmailSignInRules`.

pub const EMAIL_CODE_LENGTH: usize = 6;
const MIN_EMAIL_LENGTH: usize = 3;
const MAX_EMAIL_LENGTH: usize = 254;

/// Trims surrounding whitespace and lowercases the email address.
pub fn normalize_email(raw: &str) -> String {
    raw.trim().to_lowercase()
}

/// Validates email address length and shape, mirroring `crosspaste-cloud`:
/// `3..=254` characters matching `/^[^\s@]+@[^\s@]+\.[^\s@]+$/`.
pub fn is_valid_email(raw: &str) -> bool {
    let email = normalize_email(raw);
    let char_len = email.chars().count();
    if !(MIN_EMAIL_LENGTH..=MAX_EMAIL_LENGTH).contains(&char_len) {
        return false;
    }
    if email.chars().any(char::is_whitespace) {
        return false;
    }
    let Some((local, domain)) = email.split_once('@') else {
        return false;
    };
    if local.is_empty() || domain.contains('@') {
        return false;
    }
    domain
        .char_indices()
        .any(|(idx, ch)| ch == '.' && idx > 0 && idx + 1 < domain.len())
}

/// Converts ASCII and localized decimal digits (Arabic-Indic, Persian/Extended Arabic-Indic,
/// fullwidth, and other Unicode decimal scripts) into ASCII `'0'..='9'`, preserving leading
/// zeros and capping at [`EMAIL_CODE_LENGTH`].
pub fn sanitize_email_code(raw: &str) -> String {
    let mut out = String::with_capacity(EMAIL_CODE_LENGTH);
    for ch in raw.chars() {
        let Some(digit) = to_ascii_digit(ch) else {
            continue;
        };
        out.push(digit);
        if out.len() == EMAIL_CODE_LENGTH {
            break;
        }
    }
    out
}

pub fn is_valid_email_code(code: &str) -> bool {
    code.len() == EMAIL_CODE_LENGTH && code.bytes().all(|b| b.is_ascii_digit())
}

fn to_ascii_digit(ch: char) -> Option<char> {
    let offset = match ch {
        '0'..='9' => ch as u32 - '0' as u32,
        // Arabic-Indic digits
        '\u{0660}'..='\u{0669}' => ch as u32 - '\u{0660}' as u32,
        // Extended Arabic-Indic / Persian digits
        '\u{06F0}'..='\u{06F9}' => ch as u32 - '\u{06F0}' as u32,
        // Fullwidth digits
        '\u{FF10}'..='\u{FF19}' => ch as u32 - '\u{FF10}' as u32,
        // Devanagari digits
        '\u{0966}'..='\u{096F}' => ch as u32 - '\u{0966}' as u32,
        _ => return None,
    };
    char::from_u32('0' as u32 + offset)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn email_normalization_and_validation_match_backend() {
        assert_eq!(normalize_email("  User@Example.COM \n"), "user@example.com");
        for valid in [
            "a@b.c",
            "User@Example.COM",
            "first.last+tag@sub.domain.co",
            "  trimmed@example.com  ",
        ] {
            assert!(is_valid_email(valid), "expected valid email: {valid:?}");
        }
        for invalid in [
            "",
            "a@b",
            "a@.c",
            "a@b.",
            "a@.b.",
            "@example.com",
            "user@",
            "user@a@b.com",
            "user name@example.com",
            &format!("{}@example.com", "a".repeat(250)),
        ] {
            assert!(
                !is_valid_email(invalid),
                "expected invalid email: {invalid:?}"
            );
        }
    }

    #[test]
    fn sanitize_code_normalizes_unicode_digits_preserves_leading_zeros_and_caps_at_six() {
        assert_eq!(sanitize_email_code("001234"), "001234");
        assert_eq!(sanitize_email_code("01-23 45"), "012345");
        assert_eq!(sanitize_email_code("123456789"), "123456");
        // Persian digits ०..९ -> 012345
        assert_eq!(sanitize_email_code("۰۱۲۳۴۵"), "012345");
        // Arabic-Indic digits -> 098765
        assert_eq!(sanitize_email_code("٠٩٨٧٦٥"), "098765");
        // Fullwidth digits with noise -> 007420
        assert_eq!(sanitize_email_code("code: ００７-４２０!"), "007420");
        assert!(is_valid_email_code("001234"));
        assert!(!is_valid_email_code("00123"));
        assert!(!is_valid_email_code("00123a"));
    }
}
