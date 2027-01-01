import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import { DESKTOP_CONFLICT_NOTIFICATION_ICON_PATH } from "@/shared/conflict/desktop-conflict-types";
import { extensionMessages } from "@/shared/i18n/extension-messages";
import { translations } from "@/shared/i18n/translations.generated";

const CURRENT_DIR = path.dirname(fileURLToPath(import.meta.url));
const EXT_ROOT = path.resolve(CURRENT_DIR, "../../..");

const OFFICIAL_EXTENSION_ID = "aajpcfbdbnaidaaljamjpmmjcfebhmlh";
const EXPECTED_PERMISSIONS = [
  "storage",
  "sidePanel",
  "offscreen",
  "clipboardRead",
  "clipboardWrite",
  "downloads",
  "nativeMessaging",
  "alarms",
  "notifications",
];
const EXPECTED_HOST_PERMISSIONS = [
  "https://api.crosspastecloud.com/*",
  "https://*.r2.cloudflarestorage.com/*",
];

function deriveChromeExtensionId(base64PublicKey: string): string {
  const der = Buffer.from(base64PublicKey, "base64");
  const digest = createHash("sha256").update(der).digest().subarray(0, 16);
  let id = "";
  for (const byte of digest) {
    id += String.fromCharCode(97 + (byte >> 4));
    id += String.fromCharCode(97 + (byte & 0x0f));
  }
  return id;
}

function readPngDimensions(filePath: string): { width: number; height: number } {
  const buf = readFileSync(filePath);
  const pngSignature = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
  expect(buf.subarray(0, 8).equals(pngSignature), `${filePath} must be a PNG`).toBe(true);
  return {
    width: buf.readUInt32BE(16),
    height: buf.readUInt32BE(20),
  };
}

describe("manifest.json MV3 compliance", () => {
  const manifest = JSON.parse(
    readFileSync(path.join(EXT_ROOT, "manifest.json"), "utf8"),
  ) as {
    manifest_version: number;
    name: string;
    description: string;
    version: string;
    key: string;
    permissions: string[];
    host_permissions: string[];
    icons: Record<string, string>;
    side_panel?: { default_path?: string };
    background?: { service_worker?: string; type?: string };
    action?: { default_title?: string };
  };

  it("preserves the official Chrome Web Store extension ID via manifest key", () => {
    expect(manifest.manifest_version).toBe(3);
    expect(typeof manifest.key).toBe("string");
    expect(deriveChromeExtensionId(manifest.key)).toBe(OFFICIAL_EXTENSION_ID);
  });

  it("uses minimal permissions and strictly scoped cloud-only host_permissions", () => {
    expect(manifest.permissions).toEqual(EXPECTED_PERMISSIONS);
    expect(manifest.host_permissions).toEqual(EXPECTED_HOST_PERMISSIONS);

    for (const host of manifest.host_permissions) {
      expect(host.startsWith("https://")).toBe(true);
      expect(host).not.toContain("http://");
      expect(host).not.toBe("<all_urls>");
      expect(host).not.toBe("*://*/*");
    }
  });

  it("removes legacy LAN and transitional coming-soon copy from description", () => {
    expect(manifest.description.toLowerCase()).not.toContain("coming soon");
    expect(manifest.description.toLowerCase()).not.toContain("lan");
  });

  it("references existing 16x16, 48x48, and 128x128 PNG icons", () => {
    expect(Object.keys(manifest.icons).sort()).toEqual(["128", "16", "48"]);
    for (const [sizeStr, relPath] of Object.entries(manifest.icons)) {
      const expectedSize = Number(sizeStr);
      const absPath = path.join(EXT_ROOT, relPath);
      const dims = readPngDimensions(absPath);
      expect(dims, `${relPath} dimensions`).toEqual({
        width: expectedSize,
        height: expectedSize,
      });
    }
    const notifIconDims = readPngDimensions(
      path.join(EXT_ROOT, DESKTOP_CONFLICT_NOTIFICATION_ICON_PATH),
    );
    expect(notifIconDims).toEqual({ width: 128, height: 128 });
  });
});

describe("10-locale i18n catalog integrity", () => {
  const expectedLocales = ["de", "en", "es", "fa", "fr", "ja", "ko", "pt", "zh", "zh_hant"];

  it("provides all 10 locales in generated translations and extension messages", () => {
    expect(Object.keys(translations).sort()).toEqual(expectedLocales);
    expect(Object.keys(extensionMessages).sort()).toEqual(expectedLocales);

    const baseGeneratedKeys = Object.keys(translations.en).sort();
    const baseExtensionKeys = Object.keys(extensionMessages.en).sort();

    for (const locale of expectedLocales) {
      expect(Object.keys(translations[locale]).sort(), `translations[${locale}]`).toEqual(
        baseGeneratedKeys,
      );
      expect(
        Object.keys(extensionMessages[locale]).sort(),
        `extensionMessages[${locale}]`,
      ).toEqual(baseExtensionKeys);

      for (const [k, v] of Object.entries(translations[locale])) {
        expect(v.trim().length, `empty translations[${locale}][${k}]`).toBeGreaterThan(0);
      }
      for (const [k, v] of Object.entries(extensionMessages[locale])) {
        expect(v.trim().length, `empty extensionMessages[${locale}][${k}]`).toBeGreaterThan(0);
      }
    }
  });
});
