import { PasteType } from "@/shared/models/paste-item";
import type {
  PasteItem,
  TextPasteItem,
  UrlPasteItem,
  HtmlPasteItem,
  ImagesPasteItem,
  ColorPasteItem,
} from "@/shared/models/paste-item";
import type { PasteData } from "@/shared/models/paste-data";
import { BlobStore } from "@/shared/storage/blob-store";
import { argbToComponents, argbToHex, argbToRgba } from "@/shared/utils/color";

function formatColorFallback(color: number): string {
  const { a } = argbToComponents(color);
  return a < 255 ? argbToRgba(color) : argbToHex(color);
}

function collectAllItems(data: PasteData): PasteItem[] {
  const allItems: PasteItem[] = [];
  if (data.pasteAppearItem) allItems.push(data.pasteAppearItem);
  allItems.push(...data.pasteCollection.pasteItems);
  return allItems;
}

/**
 * Returns true if `data` contains at least one format that Chrome's Web Clipboard API
 * can write (text, URL, color, HTML, or an image with inline `dataUrl` or locally
 * materialized `BlobStore` bytes). Pure file records and unfetched remote cloud
 * thumbnails return false.
 */
export function canCopyPasteData(
  data: PasteData,
  availableFiles?: readonly string[],
): boolean {
  for (const item of collectAllItems(data)) {
    switch (item.type) {
      case PasteType.TEXT:
        if ((item as TextPasteItem).text.length > 0) return true;
        break;
      case PasteType.URL:
        if ((item as UrlPasteItem).url.length > 0) return true;
        break;
      case PasteType.COLOR:
        return true;
      case PasteType.HTML:
        if ((item as HtmlPasteItem).html.length > 0) return true;
        break;
      case PasteType.IMAGE: {
        const img = item as ImagesPasteItem;
        if (img.dataUrl) return true;
        const primaryName = img.relativePathList?.[0];
        if (!img.hash || !primaryName) break;
        if (availableFiles !== undefined) {
          if (availableFiles.includes(primaryName)) return true;
        } else {
          const hasDownloadedCloudImage =
            data.cloudBlobs?.some(
              (b) => b.kind === "image" && b.status === "downloaded",
            ) ?? false;
          if (data.remote !== true || hasDownloadedCloudImage) return true;
        }
        break;
      }
    }
  }
  return false;
}

/**
 * Copy a PasteData back to the system clipboard, restoring all available formats.
 * Prefers verbatim TEXT/URL siblings over synthetic COLOR formatting so 6-digit
 * numbers (e.g. "123456") and alpha color strings round-trip without distortion.
 *
 * Throws if the item contains no clipboard-writable formats (e.g. pure FILE records),
 * preventing callers from surfacing a false-positive copy-success notification.
 */
export async function copyPasteData(data: PasteData): Promise<void> {
  const allItems = collectAllItems(data);
  if (allItems.length === 0) {
    throw new Error("Clipboard copy is not supported for empty paste items");
  }

  const blobs: Record<string, Blob> = {};
  let plainText: string | null = null;
  let fallbackColorText: string | null = null;

  for (const item of allItems) {
    switch (item.type) {
      case PasteType.TEXT:
        if (!plainText && (item as TextPasteItem).text.length > 0) {
          plainText = (item as TextPasteItem).text;
        }
        break;
      case PasteType.URL:
        if (!plainText && (item as UrlPasteItem).url.length > 0) {
          plainText = (item as UrlPasteItem).url;
        }
        break;
      case PasteType.COLOR:
        if (!fallbackColorText) {
          fallbackColorText = formatColorFallback((item as ColorPasteItem).color);
        }
        break;
      case PasteType.HTML:
        if (!blobs["text/html"] && (item as HtmlPasteItem).html.length > 0) {
          blobs["text/html"] = new Blob([(item as HtmlPasteItem).html], { type: "text/html" });
        }
        break;
      case PasteType.IMAGE: {
        const img = item as ImagesPasteItem;
        const dataUrl = img.dataUrl;
        if (dataUrl && !blobs["image/png"]) {
          const res = await fetch(dataUrl);
          const blob = await res.blob();
          blobs[blob.type || "image/png"] = blob;
        } else if (!blobs["image/png"] && img.hash && img.relativePathList?.[0]) {
          const buf = await BlobStore.get(img.hash, img.relativePathList[0]);
          if (buf) {
            const mime = img.identifiers?.[0]?.startsWith("image/")
              ? img.identifiers[0]
              : "image/png";
            blobs[mime] = new Blob([buf], { type: mime });
          }
        }
        break;
      }
    }
  }

  // Always prefer verbatim text/URL over synthetic color formatting.
  const finalPlainText = plainText ?? fallbackColorText;
  if (finalPlainText) {
    blobs["text/plain"] = new Blob([finalPlainText], { type: "text/plain" });
  }

  if (Object.keys(blobs).length === 0) {
    throw new Error("Clipboard copy is not supported for this item type");
  }

  // Move paste to top and record signature before writing clipboard.
  if (data._id) {
    await chrome.runtime
      .sendMessage({ type: "LOCAL_COPY", pasteId: data._id })
      .catch(() => {});
  }

  try {
    await navigator.clipboard.write([new ClipboardItem(blobs)]);
  } catch (err) {
    if (data._id) {
      await chrome.runtime
        .sendMessage({ type: "LOCAL_COPY_CANCELLED" })
        .catch(() => {});
    }
    throw err;
  }

  // Immediately read back Chrome's sanitized clipboard representation and clear
  // the transient suppression window so subsequent user copies are never missed.
  if (data._id) {
    await chrome.runtime
      .sendMessage({ type: "LOCAL_COPY_WRITTEN" })
      .catch(() => {});
  }
}
