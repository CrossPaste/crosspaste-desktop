/**
 * Shared validation and normalization rules for 6-digit email verification code login,
 * aligned with `crosspaste-cloud` (`src/routes/auth.ts`) and
 * `crates/crosspaste-app/src/account/rules.rs`.
 */

export const EMAIL_CODE_LENGTH = 6;
export const EMAIL_CODE_RESEND_COOLDOWN_SECONDS = 60;

const MIN_EMAIL_LENGTH = 3;
const MAX_EMAIL_LENGTH = 254;
const EMAIL_SYNTAX = /^[^\s@]+@[^\s@]+\.[^\s@]+$/;
const EMAIL_CODE_SYNTAX = /^[0-9]{6}$/;

/** Trims surrounding whitespace and lowercases the email address. */
export function normalizeEmail(raw: string): string {
  return raw.trim().toLowerCase();
}

/**
 * Validates email length and shape matching `crosspaste-cloud`:
 * 3..=254 characters matching `/^[^\s@]+@[^\s@]+\.[^\s@]+$/`.
 */
export function isValidEmail(raw: string): boolean {
  const email = normalizeEmail(raw);
  const charLen = [...email].length;
  if (charLen < MIN_EMAIL_LENGTH || charLen > MAX_EMAIL_LENGTH) {
    return false;
  }
  if (!EMAIL_SYNTAX.test(email)) {
    return false;
  }
  const at = email.indexOf("@");
  const domain = email.slice(at + 1);
  // Reject leading/trailing dots in domain labels (e.g. "a@.c" or "a@b.").
  if (domain.startsWith(".") || domain.endsWith(".")) {
    return false;
  }
  return true;
}

function toAsciiDigit(codePoint: number): string | null {
  let offset = -1;
  if (codePoint >= 0x30 && codePoint <= 0x39) {
    offset = codePoint - 0x30;
  } else if (codePoint >= 0x0660 && codePoint <= 0x0669) {
    // Arabic-Indic digits
    offset = codePoint - 0x0660;
  } else if (codePoint >= 0x06f0 && codePoint <= 0x06f9) {
    // Extended Arabic-Indic / Persian digits
    offset = codePoint - 0x06f0;
  } else if (codePoint >= 0xff10 && codePoint <= 0xff19) {
    // Fullwidth digits
    offset = codePoint - 0xff10;
  } else if (codePoint >= 0x0966 && codePoint <= 0x096f) {
    // Devanagari digits
    offset = codePoint - 0x0966;
  }
  return offset >= 0 ? String.fromCharCode(0x30 + offset) : null;
}

/**
 * Converts ASCII and localized decimal digits into ASCII `'0'..'9'`, preserving
 * leading zeros and capping at 6 digits.
 */
export function sanitizeEmailCode(raw: string): string {
  let out = "";
  for (const ch of raw) {
    const digit = toAsciiDigit(ch.codePointAt(0)!);
    if (digit === null) continue;
    out += digit;
    if (out.length === EMAIL_CODE_LENGTH) break;
  }
  return out;
}

export function isValidEmailCode(code: string): boolean {
  return EMAIL_CODE_SYNTAX.test(code);
}
