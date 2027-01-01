const rtfCache = new Map<string, Intl.RelativeTimeFormat>();

function normalizeIntlLocale(locale?: string): string {
  if (!locale) return "en";
  if (locale === "zh_hant") return "zh-Hant";
  if (locale === "zh") return "zh-CN";
  return locale.replace("_", "-");
}

function getRelativeTimeFormatter(locale?: string): Intl.RelativeTimeFormat {
  const tag = normalizeIntlLocale(locale);
  let fmt = rtfCache.get(tag);
  if (!fmt) {
    try {
      fmt = new Intl.RelativeTimeFormat(tag, { numeric: "auto" });
    } catch {
      fmt = new Intl.RelativeTimeFormat("en", { numeric: "auto" });
    }
    rtfCache.set(tag, fmt);
  }
  return fmt;
}

const DIVISIONS: { amount: number; name: Intl.RelativeTimeFormatUnit }[] = [
  { amount: 60, name: "seconds" },
  { amount: 60, name: "minutes" },
  { amount: 24, name: "hours" },
  { amount: 7, name: "days" },
  { amount: 4.34524, name: "weeks" },
  { amount: 12, name: "months" },
  { amount: Number.POSITIVE_INFINITY, name: "years" },
];

/**
 * Normalizes a Unix timestamp that may be expressed in seconds (e.g. Cloud API
 * `lastSeenAt` / `entitlementEndsAt`) or milliseconds (`PasteData.receivedAt`).
 */
export function normalizeEpochMs(timestamp: number): number {
  if (!Number.isFinite(timestamp) || timestamp <= 0) return 0;
  return timestamp < 1e11 ? timestamp * 1000 : timestamp;
}

export function relativeTime(
  timestamp: number,
  locale?: string,
  nowMs: number = Date.now(),
): string {
  const tsMs = normalizeEpochMs(timestamp);
  if (tsMs <= 0) return "";
  let duration = (tsMs - nowMs) / 1000;
  const rtf = getRelativeTimeFormatter(locale);

  for (const division of DIVISIONS) {
    if (Math.abs(duration) < division.amount) {
      return rtf.format(Math.round(duration), division.name);
    }
    duration /= division.amount;
  }

  return new Date(tsMs).toLocaleDateString(normalizeIntlLocale(locale));
}

/** Formats a Unix epoch timestamp (seconds or milliseconds) as UTC `YYYY-MM-DD`. */
export function formatUtcDate(timestamp: number): string {
  const tsMs = normalizeEpochMs(timestamp);
  if (tsMs <= 0) return "";
  const d = new Date(tsMs);
  const year = d.getUTCFullYear();
  const month = String(d.getUTCMonth() + 1).padStart(2, "0");
  const day = String(d.getUTCDate()).padStart(2, "0");
  return `${year}-${month}-${day}`;
}
