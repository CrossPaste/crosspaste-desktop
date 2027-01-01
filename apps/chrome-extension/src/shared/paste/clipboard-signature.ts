import { PasteType } from "@/shared/models/paste-item";
import type {
  FilesPasteItem,
  HtmlPasteItem,
  ImagesPasteItem,
  PasteItem,
  TextPasteItem,
} from "@/shared/models/paste-item";
import type { PasteCollection } from "@/shared/models/paste-data";

interface SignatureSource {
  pasteType: number;
  hash: string;
  pasteAppearItem: PasteItem | null;
  pasteCollection: PasteCollection;
}

function collectAllItems(source: SignatureSource): PasteItem[] {
  const items: PasteItem[] = [];
  if (source.pasteAppearItem) items.push(source.pasteAppearItem);
  for (const item of source.pasteCollection?.pasteItems ?? []) {
    items.push(item);
  }
  return items;
}

/**
 * Local change-detection signature for clipboard polling.
 * Keeps `hash` aligned with Rust `crosspaste-core` content hashing while also
 * encoding file names so renaming a file with identical bytes still registers
 * as a new clipboard event.
 */
export function computeClipboardSignature(source: SignatureSource): string {
  const fileParts: string[] = [];
  for (const item of collectAllItems(source)) {
    if (item.type === PasteType.FILE || item.type === PasteType.IMAGE) {
      const names = (item as FilesPasteItem | ImagesPasteItem).relativePathList ?? [];
      fileParts.push(`${item.type}:${[...names].sort().join("\0")}`);
    }
  }
  return fileParts.length > 0
    ? `${source.pasteType}:${source.hash}|${fileParts.join("|")}`
    : `${source.pasteType}:${source.hash}`;
}

function normalizeWhitespace(text: string): string {
  return text.replace(/\s+/g, " ").trim();
}

function stripHtmlToText(html: string): string {
  const withoutBlocks = html
    .replace(/<style\b[^>]*>[\s\S]*?<\/style>/gi, " ")
    .replace(/<script\b[^>]*>[\s\S]*?<\/script>/gi, " ")
    .replace(/<[^>]+>/g, " ");
  const decoded = withoutBlocks
    .replace(/&nbsp;/gi, " ")
    .replace(/&amp;/gi, "&")
    .replace(/&lt;/gi, "<")
    .replace(/&gt;/gi, ">")
    .replace(/&quot;/gi, "\"")
    .replace(/&#39;/gi, "'");
  return normalizeWhitespace(decoded);
}

/**
 * Extract normalized visible plain text for comparing a Chrome-sanitized HTML
 * clipboard re-read against the item just copied from the side panel.
 */
export function extractComparablePlainText(source: SignatureSource): string {
  const items = collectAllItems(source);
  for (const item of items) {
    if (item.type === PasteType.TEXT) {
      return normalizeWhitespace((item as TextPasteItem).text);
    }
  }
  for (const item of items) {
    if (item.type === PasteType.HTML) {
      return stripHtmlToText((item as HtmlPasteItem).html);
    }
  }
  return "";
}
