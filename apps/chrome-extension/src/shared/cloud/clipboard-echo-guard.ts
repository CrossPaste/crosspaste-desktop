/**
 * Zero-loop clipboard echo suppression for automatic remote cloud clipboard writes.
 *
 * When a remote cloud item is written into the system clipboard via `offscreen.ts`,
 * Chrome may sanitize `text/html` (injecting `<meta charset="utf-8">`, fragments, or
 * normalized attributes), re-encode `image/png` bytes, or reclassify color/URL strings
 * when `pollClipboard()` reads the clipboard back.
 *
 * This guard stores a strict suppression signature + item hash set + comparable visible
 * plain text + bounded time window in `chrome.storage.session` BEFORE the clipboard write
 * and updates it with the exact post-sanitization readback immediately AFTER the write,
 * ensuring remote content is NEVER re-ingested or re-uploaded back to CrossPaste Cloud.
 */

import type { PasteData } from "@/shared/models/paste-data";
import {
  PasteType,
  PasteTypeInt,
  type ColorPasteItem,
  type HtmlPasteItem,
  type ImagesPasteItem,
  type PasteItem,
  type RtfPasteItem,
  type TextPasteItem,
  type UrlPasteItem,
} from "@/shared/models/paste-item";
import {
  computeClipboardSignature,
  extractComparablePlainText,
} from "@/shared/paste/clipboard-signature";
import type { CollectedPaste } from "@/shared/paste/paste-collector";
import { argbToComponents, argbToHex, argbToRgba } from "@/shared/utils/color";

export const REMOTE_CLIPBOARD_SUPPRESS_MS = 5_000;
export const STORAGE_KEY_REMOTE_CLIPBOARD_SUPPRESSION =
  "clipboard_remoteWriteSuppression";

export interface OffscreenClipboardWritePayload {
  readonly text: string | null;
  readonly html: string | null;
  readonly rtf: string | null;
  readonly imageDataUrl: string | null;
}

export interface RemoteClipboardSuppressionRecord {
  readonly until: number;
  readonly signature: string;
  readonly sanitizedSignature: string | null;
  readonly hash: string;
  readonly sanitizedHash: string | null;
  readonly itemHashes: readonly string[];
  readonly pasteType: number;
  readonly plainText: string;
}

const TEXT_FAMILY_TYPES = new Set<number>([
  PasteTypeInt.TEXT,
  PasteTypeInt.URL,
  PasteTypeInt.HTML,
  PasteTypeInt.RTF,
  PasteTypeInt.COLOR,
]);

function collectAllItems(data: PasteData): PasteItem[] {
  const items: PasteItem[] = [];
  if (data.pasteAppearItem) items.push(data.pasteAppearItem);
  for (const item of data.pasteCollection?.pasteItems ?? []) {
    items.push(item);
  }
  return items;
}

function formatColorText(color: number): string {
  const { a } = argbToComponents(color);
  return a < 255 ? argbToRgba(color) : argbToHex(color);
}

/**
 * Extracts clipboard-writable formats for `offscreen.ts` `WRITE_CLIPBOARD`.
 * Returns `null` when the item has no writable formats (e.g. pure FILE or undownloaded IMAGE).
 */
export function extractOffscreenWritePayload(
  paste: PasteData,
): OffscreenClipboardWritePayload | null {
  const items = collectAllItems(paste);
  let text: string | null = null;
  let colorFallback: string | null = null;
  let html: string | null = null;
  let rtf: string | null = null;
  let imageDataUrl: string | null = null;

  for (const item of items) {
    switch (item.type) {
      case PasteType.TEXT:
        if (!text && (item as TextPasteItem).text.length > 0) {
          text = (item as TextPasteItem).text;
        }
        break;
      case PasteType.URL:
        if (!text && (item as UrlPasteItem).url.length > 0) {
          text = (item as UrlPasteItem).url;
        }
        break;
      case PasteType.COLOR:
        if (!colorFallback) {
          colorFallback = formatColorText((item as ColorPasteItem).color);
        }
        break;
      case PasteType.HTML:
        if (!html && (item as HtmlPasteItem).html.length > 0) {
          html = (item as HtmlPasteItem).html;
        }
        break;
      case PasteType.RTF:
        if (!rtf && (item as RtfPasteItem).rtf.length > 0) {
          rtf = (item as RtfPasteItem).rtf;
        }
        break;
      case PasteType.IMAGE:
        if (!imageDataUrl && (item as ImagesPasteItem).dataUrl) {
          imageDataUrl = (item as ImagesPasteItem).dataUrl!;
        }
        break;
    }
  }

  let finalText = text ?? colorFallback;
  if (!finalText && html) {
    const stripped = extractComparablePlainText(paste);
    if (stripped.length > 0) finalText = stripped;
  }

  if (!finalText && !html && !rtf && !imageDataUrl) {
    return null;
  }

  return {
    text: finalText,
    html,
    rtf,
    imageDataUrl,
  };
}

/**
 * Builds the suppression record persisted BEFORE calling `WRITE_CLIPBOARD` in `offscreen.ts`.
 */
export function buildRemoteSuppressionRecord(
  paste: PasteData,
  nowMs: number = Date.now(),
  windowMs: number = REMOTE_CLIPBOARD_SUPPRESS_MS,
): RemoteClipboardSuppressionRecord {
  const hashes = new Set<string>();
  if (paste.hash) hashes.add(paste.hash);
  for (const item of collectAllItems(paste)) {
    if (item.hash) hashes.add(item.hash);
  }

  let plainText = extractComparablePlainText(paste);
  if (!plainText) {
    const payload = extractOffscreenWritePayload(paste);
    if (payload?.text) {
      plainText = payload.text.replace(/\s+/g, " ").trim();
    }
  }

  return {
    until: nowMs + windowMs,
    signature: computeClipboardSignature(paste),
    sanitizedSignature: null,
    hash: paste.hash,
    sanitizedHash: null,
    itemHashes: [...hashes],
    pasteType: paste.pasteType,
    plainText,
  };
}

/**
 * Checks whether a clipboard poll reading matches a recently written remote cloud item
 * (accounting for Chrome HTML sanitization, PNG re-encoding, and text/URL/color normalization).
 */
export function matchesRemoteSuppression(
  collected: CollectedPaste,
  signature: string,
  suppression: RemoteClipboardSuppressionRecord | null,
  nowMs: number = Date.now(),
): boolean {
  if (!suppression || nowMs >= suppression.until) {
    return false;
  }
  if (
    signature === suppression.signature ||
    (suppression.sanitizedSignature !== null &&
      signature === suppression.sanitizedSignature)
  ) {
    return true;
  }
  if (
    collected.hash === suppression.hash ||
    (suppression.sanitizedHash !== null &&
      collected.hash === suppression.sanitizedHash) ||
    suppression.itemHashes.includes(collected.hash)
  ) {
    return true;
  }

  if (
    collected.pasteType === PasteTypeInt.IMAGE &&
    suppression.pasteType === PasteTypeInt.IMAGE
  ) {
    return true;
  }

  if (
    TEXT_FAMILY_TYPES.has(collected.pasteType) &&
    TEXT_FAMILY_TYPES.has(suppression.pasteType) &&
    suppression.plainText.length > 0
  ) {
    const actualText = extractComparablePlainText(collected);
    if (actualText.length > 0 && actualText === suppression.plainText) {
      return true;
    }
  }

  return false;
}

export async function getRemoteClipboardSuppression(): Promise<RemoteClipboardSuppressionRecord | null> {
  try {
    const result = await chrome.storage.session.get(
      STORAGE_KEY_REMOTE_CLIPBOARD_SUPPRESSION,
    );
    const raw = result[STORAGE_KEY_REMOTE_CLIPBOARD_SUPPRESSION];
    if (!raw || typeof raw !== "object") return null;
    const rec = raw as Partial<RemoteClipboardSuppressionRecord>;
    if (
      typeof rec.until !== "number" ||
      typeof rec.signature !== "string" ||
      typeof rec.hash !== "string" ||
      typeof rec.pasteType !== "number"
    ) {
      return null;
    }
    return {
      until: rec.until,
      signature: rec.signature,
      sanitizedSignature:
        typeof rec.sanitizedSignature === "string"
          ? rec.sanitizedSignature
          : null,
      hash: rec.hash,
      sanitizedHash:
        typeof rec.sanitizedHash === "string" ? rec.sanitizedHash : null,
      itemHashes: Array.isArray(rec.itemHashes)
        ? rec.itemHashes.filter((h): h is string => typeof h === "string")
        : [],
      pasteType: rec.pasteType,
      plainText: typeof rec.plainText === "string" ? rec.plainText : "",
    };
  } catch {
    return null;
  }
}

export async function setRemoteClipboardSuppression(
  record: RemoteClipboardSuppressionRecord,
): Promise<void> {
  await chrome.storage.session.set({
    [STORAGE_KEY_REMOTE_CLIPBOARD_SUPPRESSION]: record,
  });
}

export async function clearRemoteClipboardSuppression(): Promise<void> {
  await chrome.storage.session
    .remove(STORAGE_KEY_REMOTE_CLIPBOARD_SUPPRESSION)
    .catch(() => {});
}
