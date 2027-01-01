#!/usr/bin/env node
/**
 * Generate `src/shared/i18n/translations.generated.ts` from the shared 10-locale
 * Fluent catalogs under `crates/crosspaste-ui-core/i18n/<locale>/{common,desktop}.ftl`.
 *
 * Only non-LAN shared UI keys needed by the Chrome extension are extracted so the
 * extension bundle stays lean and free of desktop-only LAN/CLI strings.
 *
 * Usage:
 *   node scripts/generate-i18n.mjs          # write translations.generated.ts
 *   node scripts/generate-i18n.mjs --check  # verify file is up-to-date
 */

import { readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const SCRIPT_DIR = path.dirname(fileURLToPath(import.meta.url));
const EXT_ROOT = path.resolve(SCRIPT_DIR, "..");
const REPO_ROOT = path.resolve(EXT_ROOT, "../..");
const I18N_DIR = path.join(REPO_ROOT, "crates/crosspaste-ui-core/i18n");
const OUTPUT_PATH = path.join(EXT_ROOT, "src/shared/i18n/translations.generated.ts");

/**
 * All 10 supported locales matching `crates/crosspaste-ui-core/src/i18n.rs`.
 * Maps Fluent directory name -> extension locale code (preserving legacy `zh_hant`
 * storage key compatibility for existing Chrome extension users).
 */
const LOCALES = [
  { dir: "de", code: "de" },
  { dir: "en", code: "en" },
  { dir: "es", code: "es" },
  { dir: "fa", code: "fa" },
  { dir: "fr", code: "fr" },
  { dir: "ja", code: "ja" },
  { dir: "ko", code: "ko" },
  { dir: "pt", code: "pt" },
  { dir: "zh", code: "zh" },
  { dir: "zh-Hant", code: "zh_hant" },
];

/**
 * Curated shared keys extracted from `common.ftl` and `desktop.ftl`.
 * Keep alphabetically sorted and free of desktop-only LAN pairing strings.
 */
const SHARED_I18N_KEYS = [
  "about",
  "account_cloud_free_desc",
  "all_types",
  "cancel",
  "change_log",
  "change_log_desc",
  "cloud_sync_enable",
  "cloud_sync_settings",
  "color",
  "confirm",
  "contact_us",
  "contact_us_desc",
  "copy",
  "copy_failed",
  "copy_successful",
  "current_language",
  "dark",
  "delete",
  "device_channel_cloud",
  "devices",
  "download",
  "feedback",
  "feedback_desc",
  "file",
  "general",
  "getting_started",
  "getting_started_desc",
  "html",
  "image",
  "language",
  "light",
  "link",
  "no_pasteboard_activity_detected_yet",
  "official_website",
  "official_website_desc",
  "resources",
  "rtf",
  "search_clipboard",
  "settings",
  "size",
  "source",
  "support",
  "system",
  "text",
  "theme",
];

/**
 * Parse top-level Fluent messages (`key = value` and indented multiline values)
 * from a `.ftl` file.
 */
function parseSimpleFtl(content) {
  const entries = new Map();
  const lines = content.split(/\r?\n/);

  let currentKey = null;
  let currentLines = [];

  const flush = () => {
    if (!currentKey) return;
    while (currentLines.length > 0 && currentLines[currentLines.length - 1].trim() === "") {
      currentLines.pop();
    }
    if (currentLines.length === 1) {
      entries.set(currentKey, currentLines[0]);
    } else if (currentLines.length > 1) {
      // Strip common leading indentation from continuation lines per Fluent spec.
      const indents = currentLines
        .filter((l) => l.trim().length > 0)
        .map((l) => l.match(/^[ \t]*/)[0].length);
      const minIndent = indents.length > 0 ? Math.min(...indents) : 0;
      entries.set(
        currentKey,
        currentLines.map((l) => (l.length >= minIndent ? l.slice(minIndent) : l)).join("\n"),
      );
    } else {
      entries.set(currentKey, "");
    }
    currentKey = null;
    currentLines = [];
  };

  for (const rawLine of lines) {
    const trimmed = rawLine.trim();
    if (trimmed.startsWith("#")) {
      flush();
      continue;
    }
    if (trimmed === "") {
      if (currentKey && currentLines.length > 0) {
        currentLines.push("");
      }
      continue;
    }
    const headerMatch = rawLine.match(/^([a-zA-Z][a-zA-Z0-9_-]*)\s*=\s*(.*)$/);
    if (headerMatch) {
      flush();
      currentKey = headerMatch[1];
      if (headerMatch[2].length > 0) {
        currentLines.push(headerMatch[2]);
      }
      continue;
    }
    if (currentKey && (rawLine.startsWith(" ") || rawLine.startsWith("\t"))) {
      // Stop collecting if we encounter a Fluent message attribute (`.attr = ...`).
      if (trimmed.startsWith(".")) {
        flush();
        continue;
      }
      currentLines.push(rawLine);
      continue;
    }
    flush();
  }
  flush();

  return entries;
}

function buildTranslationsTs() {
  const sortedKeys = [...new Set(SHARED_I18N_KEYS)].sort();
  const lines = [
    "// Auto-generated from crates/crosspaste-ui-core/i18n/<locale>/{common,desktop}.ftl",
    "// Do not edit manually — run `pnpm run generate:i18n` to regenerate",
    "",
    "export const translations: Record<string, Record<string, string>> = {",
  ];

  for (const { dir, code } of LOCALES) {
    const commonFtl = readFileSync(path.join(I18N_DIR, dir, "common.ftl"), "utf8");
    const desktopFtl = readFileSync(path.join(I18N_DIR, dir, "desktop.ftl"), "utf8");
    const merged = new Map([
      ...parseSimpleFtl(commonFtl),
      ...parseSimpleFtl(desktopFtl),
    ]);

    lines.push(`  ${JSON.stringify(code)}: {`);
    for (const key of sortedKeys) {
      const value = merged.get(key);
      if (value === undefined || value.length === 0) {
        throw new Error(
          `Missing or empty i18n key "${key}" in crates/crosspaste-ui-core/i18n/${dir}`,
        );
      }
      lines.push(`    ${JSON.stringify(key)}: ${JSON.stringify(value)},`);
    }
    lines.push("  },");
  }

  lines.push("};");
  lines.push("");
  return lines.join("\n");
}

const args = process.argv.slice(2);
const check = args.includes("--check");
const unknownArgs = args.filter((a) => a !== "--check");
if (unknownArgs.length > 0) {
  throw new Error(`Unknown arguments: ${unknownArgs.join(", ")}`);
}

const generated = buildTranslationsTs();

if (check) {
  const current = readFileSync(OUTPUT_PATH, "utf8");
  if (current !== generated) {
    console.error(
      `i18n check failed: ${path.relative(EXT_ROOT, OUTPUT_PATH)} is out of date.\nRun \`pnpm run generate:i18n\` inside apps/chrome-extension.`,
    );
    process.exit(1);
  }
  console.log(`i18n check passed (${LOCALES.length} locales, ${SHARED_I18N_KEYS.length} keys).`);
} else {
  writeFileSync(OUTPUT_PATH, generated, "utf8");
  console.log(
    `Generated ${path.relative(EXT_ROOT, OUTPUT_PATH)} (${LOCALES.length} locales, ${SHARED_I18N_KEYS.length} keys).`,
  );
}
