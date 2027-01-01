import { AppUrls } from "./app-urls";
import { getActiveLanguage } from "@/shared/i18n/i18n-core";

/**
 * Resolves the locale path segment of https://crosspaste.com so we can
 * deep-link users to the localized landing / download page.
 *
 * Fetches `/api/meta.json` lazily and caches `localePathMap` in memory,
 * with a hard-coded fallback for the cold-start / offline case.
 */

interface WebLocale {
  code: string;
  label: string;
  path: string;
}

interface WebMeta {
  locales: WebLocale[];
}

let localePathMap: Record<string, string> = {};
let inFlightRefresh: Promise<void> | null = null;

async function refresh(): Promise<void> {
  if (inFlightRefresh) return inFlightRefresh;
  inFlightRefresh = (async () => {
    try {
      const response = await fetch(`${AppUrls.homeUrl}/api/meta.json`, { cache: "no-cache" });
      if (!response.ok) return;
      const meta = (await response.json()) as WebMeta;
      localePathMap = Object.fromEntries(meta.locales.map((l) => [l.code, l.path]));
    } catch (e) {
      console.warn("[CrossPasteWebService] Failed to fetch web meta:", e);
    } finally {
      inFlightRefresh = null;
    }
  })();
  return inFlightRefresh;
}

function resolveLocalePath(language: string): string {
  const map = localePathMap;
  if (Object.keys(map).length > 0) {
    return map[language] ?? map["en"] ?? "/en/";
  }
  // Fallback before meta.json loads, matching the desktop default.
  // Matches both "zh" (Simplified) and "zh_hant" (Traditional).
  return language.startsWith("zh") ? "/" : "/en/";
}

export const CrossPasteWebService = {
  refresh,

  /** Build a localized URL like `https://crosspaste.com/en/download`. */
  getWebUrl(language: string, path = ""): string {
    return `${AppUrls.homeUrl}${resolveLocalePath(language)}${path}`;
  },

  /** Shortcut that reads the active UI language from storage. */
  async getLocalizedUrl(path = ""): Promise<string> {
    return this.getWebUrl(await getActiveLanguage(), path);
  },
};
