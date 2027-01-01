import { readdirSync, readFileSync, statSync } from "node:fs";
import path from "node:path";
import { describe, expect, it } from "vitest";
import { extensionMessages } from "../extension-messages";
import { buildTranslator } from "../i18n-core";
import { translations } from "../translations.generated";

const EXPECTED_LOCALES = [
  "de",
  "en",
  "es",
  "fa",
  "fr",
  "ja",
  "ko",
  "pt",
  "zh",
  "zh_hant",
] as const;

const SRC_ROOT = path.resolve(__dirname, "../../..");

function walkSourceFiles(dir: string): string[] {
  const out: string[] = [];
  for (const entry of readdirSync(dir)) {
    const full = path.join(dir, entry);
    const stat = statSync(full);
    if (stat.isDirectory()) {
      if (entry === "__tests__" || entry === "node_modules") continue;
      out.push(...walkSourceFiles(full));
    } else if (
      (entry.endsWith(".ts") || entry.endsWith(".tsx")) &&
      !entry.endsWith(".d.ts") &&
      entry !== "translations.generated.ts" &&
      entry !== "extension-messages.ts"
    ) {
      out.push(full);
    }
  }
  return out;
}

function countPlaceholders(value: string): number {
  const matches = value.match(/%s/g);
  return matches ? matches.length : 0;
}

function collectReferencedKeys(): {
  directCallKeys: Set<string>;
  allStringLiterals: Set<string>;
} {
  const directCallKeys = new Set<string>();
  const allStringLiterals = new Set<string>();
  const files = walkSourceFiles(SRC_ROOT);

  for (const file of files) {
    const content = readFileSync(file, "utf8");

    // Extract direct t("key") calls (multiline-safe).
    const tCallRe = /\bt\(\s*["']([a-z][a-z0-9_]*)["']/g;
    for (const match of content.matchAll(tCallRe)) {
      directCallKeys.add(match[1]);
    }

    // Extract all snake_case string literals (covers lookup maps like labelKey, i18nKey,
    // PASTE_TYPE_I18N_KEYS, getPlanI18nKey, mapAuth*FailureKey, desktop-conflict-manager).
    const literalRe = /["']([a-z][a-z0-9_]*)["']/g;
    for (const match of content.matchAll(literalRe)) {
      allStringLiterals.add(match[1]);
    }
  }

  return { directCallKeys, allStringLiterals };
}

describe("Chrome extension 10-locale i18n completeness and integrity", () => {
  it("contains exact 10 expected locales in both generated and extension catalogs", () => {
    expect(Object.keys(translations).sort()).toEqual([...EXPECTED_LOCALES]);
    expect(Object.keys(extensionMessages).sort()).toEqual([
      ...EXPECTED_LOCALES,
    ]);
  });

  it("has zero missing, empty, extra, or placeholder-mismatched keys across all 10 locales", () => {
    const enGeneratedKeys = Object.keys(translations.en).sort();
    const enExtKeys = Object.keys(extensionMessages.en).sort();

    // No duplicate keys across the two catalogs.
    const overlap = enGeneratedKeys.filter((k) => k in extensionMessages.en);
    expect(overlap).toEqual([]);

    for (const locale of EXPECTED_LOCALES) {
      const genDict = translations[locale];
      const extDict = extensionMessages[locale];

      expect(Object.keys(genDict).sort()).toEqual(enGeneratedKeys);
      expect(Object.keys(extDict).sort()).toEqual(enExtKeys);

      for (const key of enGeneratedKeys) {
        const val = genDict[key];
        expect(val, `translations.${locale}.${key}`).toBeTruthy();
        expect(val.trim().length, `translations.${locale}.${key}`).toBeGreaterThan(0);
        expect(
          countPlaceholders(val),
          `placeholder count mismatch for translations.${locale}.${key}`,
        ).toBe(countPlaceholders(translations.en[key]));
        // Ensure no unresolved Fluent `{ $var }` tokens leaked into generated output.
        expect(val, `raw Fluent token in translations.${locale}.${key}`).not.toMatch(
          /\{\s*\$[a-zA-Z0-9_]+\s*\}/,
        );
      }

      for (const key of enExtKeys) {
        const val = extDict[key];
        expect(val, `extensionMessages.${locale}.${key}`).toBeTruthy();
        expect(
          val.trim().length,
          `extensionMessages.${locale}.${key}`,
        ).toBeGreaterThan(0);
        expect(
          countPlaceholders(val),
          `placeholder count mismatch for extensionMessages.${locale}.${key}`,
        ).toBe(countPlaceholders(extensionMessages.en[key]));
      }
    }
  });

  it("has zero missing keys referenced by t(...) calls and zero orphan keys in either catalog", () => {
    const mergedEnKeys = new Set([
      ...Object.keys(translations.en),
      ...Object.keys(extensionMessages.en),
    ]);
    const { directCallKeys, allStringLiterals } = collectReferencedKeys();

    // Every direct t("...") call must resolve to a defined key.
    const missingKeys = [...directCallKeys].filter((k) => !mergedEnKeys.has(k));
    expect(missingKeys).toEqual([]);

    // Keys dynamically consumed without a direct literal in UI (e.g. language selector metadata).
    const allowedIndirectKeys = new Set([
      "current_language",
      "account_cloud_plan",
    ]);

    const orphanKeys = [...mergedEnKeys]
      .filter((k) => !allStringLiterals.has(k) && !allowedIndirectKeys.has(k))
      .sort();
    expect(orphanKeys).toEqual([]);
  });

  it("contains zero legacy LAN pairing / IP / port / QR keys in the pure-cloud extension catalog", () => {
    const mergedEnKeys = new Set([
      ...Object.keys(translations.en),
      ...Object.keys(extensionMessages.en),
    ]);
    const forbiddenLanKeys = [
      "add_device_manually",
      "cloud_sync_status_fallback_lan",
      "device_channel_lan_direct",
      "device_channel_dual",
      "ip_or_host",
      "nearby_devices",
      "pairing_code",
      "port",
      "qr_scan_title",
    ];
    for (const forbidden of forbiddenLanKeys) {
      expect(mergedEnKeys.has(forbidden), `forbidden LAN key ${forbidden}`).toBe(
        false,
      );
    }
  });

  it("interpolates placeholders cleanly across all 10 locales", () => {
    for (const locale of EXPECTED_LOCALES) {
      const t = buildTranslator(locale);
      const sent = t("account_email_code_sent_to", "user@example.com");
      expect(sent).toContain("user@example.com");
      expect(sent).not.toContain("%s");
      expect(sent).not.toContain("$email");

      const countdown = t("account_email_resend_countdown", 45);
      expect(countdown).toContain("45");
      expect(countdown).not.toContain("%s");

      const skipped = t("cloud_notice_auto_upload_skipped", "25.0 MB");
      expect(skipped).toContain("25.0 MB");
      expect(skipped).not.toContain("%s");
    }
  });
});
