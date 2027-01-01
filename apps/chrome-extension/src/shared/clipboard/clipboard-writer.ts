import { PasteType } from "@/shared/models/paste-item";
import type {
  PasteItem,
  TextPasteItem,
  UrlPasteItem,
  HtmlPasteItem,
  ImagesPasteItem,
  ColorPasteItem,
  RtfPasteItem,
} from "@/shared/models/paste-item";
import type { PasteData } from "@/shared/models/paste-data";
import {
  MAX_IMAGE_PIXELS,
  isPngBytes,
  isWebpBytes,
  sniffImageHeaderDimensions,
} from "@/shared/cloud/thumbnail";
import { BlobStore } from "@/shared/storage/blob-store";
import { argbToComponents, argbToHex, argbToRgba } from "@/shared/utils/color";

/**
 * Image MIME types supported for clipboard write: PNG is written verbatim, while
 * JPEG/WebP/GIF/BMP are pixel-bound checked and transcoded to PNG because Chromium's
 * Async Clipboard API only allows `image/png`.
 */
const COPYABLE_IMAGE_MIMES = new Set([
  "image/png",
  "image/jpeg",
  "image/jpg",
  "image/webp",
  "image/gif",
  "image/bmp",
]);

function inferImageMime(item: ImagesPasteItem): string {
  if (item.dataUrl) {
    const match = /^data:([^;,]+)[;,]/i.exec(item.dataUrl);
    if (match?.[1]) return match[1].toLowerCase();
  }
  const declared = item.identifiers?.[0]?.trim().toLowerCase();
  if (declared && declared.startsWith("image/")) {
    return declared;
  }
  const name = item.relativePathList?.[0]?.toLowerCase() ?? "";
  if (name.endsWith(".png")) return "image/png";
  if (name.endsWith(".jpg") || name.endsWith(".jpeg")) return "image/jpeg";
  if (name.endsWith(".webp")) return "image/webp";
  if (name.endsWith(".gif")) return "image/gif";
  if (name.endsWith(".bmp")) return "image/bmp";
  if (name.endsWith(".heic") || name.endsWith(".heif")) return "image/heic";
  if (name.endsWith(".tif") || name.endsWith(".tiff")) return "image/tiff";
  if (name.endsWith(".svg")) return "image/svg+xml";
  if (name.endsWith(".avif")) return "image/avif";
  return "image/png";
}

function isCopyableImageItem(item: ImagesPasteItem): boolean {
  return COPYABLE_IMAGE_MIMES.has(inferImageMime(item));
}

async function toClipboardPngBlob(
  rawBytes: Uint8Array<ArrayBuffer>,
  mime: string,
): Promise<Blob> {
  if (isPngBytes(rawBytes)) {
    return new Blob([rawBytes], { type: "image/png" });
  }
  const sniffedNonPngMime =
    rawBytes.byteLength >= 2 && rawBytes[0] === 0xff && rawBytes[1] === 0xd8
      ? "image/jpeg"
      : isWebpBytes(rawBytes)
        ? "image/webp"
        : null;
  const normalizedMime = sniffedNonPngMime ?? mime.toLowerCase();
  if (normalizedMime === "image/png") {
    return new Blob([rawBytes], { type: "image/png" });
  }

  if (!COPYABLE_IMAGE_MIMES.has(normalizedMime)) {
    throw new Error(`Unsupported clipboard image MIME type: ${normalizedMime}`);
  }

  // Validate header pixel count BEFORE decoding to protect against pixel bombs.
  const dims = sniffImageHeaderDimensions(rawBytes);
  if (
    !dims ||
    dims.width <= 0 ||
    dims.height <= 0 ||
    dims.width * dims.height > MAX_IMAGE_PIXELS
  ) {
    throw new Error("Image dimensions exceed safety limit or header is invalid");
  }

  if (typeof createImageBitmap !== "function") {
    throw new Error("Image transcoding to PNG is unavailable in this environment");
  }

  const sourceBlob = new Blob([rawBytes], { type: normalizedMime });
  const bitmap = await createImageBitmap(sourceBlob);
  try {
    if (
      bitmap.width <= 0 ||
      bitmap.height <= 0 ||
      bitmap.width * bitmap.height > MAX_IMAGE_PIXELS
    ) {
      throw new Error("Decoded image dimensions exceed safety limit");
    }

    if (typeof OffscreenCanvas !== "undefined") {
      const canvas = new OffscreenCanvas(bitmap.width, bitmap.height);
      const ctx = canvas.getContext("2d");
      if (!ctx) throw new Error("Unable to acquire 2D canvas context");
      ctx.drawImage(bitmap, 0, 0);
      return await canvas.convertToBlob({ type: "image/png" });
    }

    if (typeof document !== "undefined") {
      const canvas = document.createElement("canvas");
      canvas.width = bitmap.width;
      canvas.height = bitmap.height;
      const ctx = canvas.getContext("2d");
      if (!ctx) throw new Error("Unable to acquire 2D canvas context");
      ctx.drawImage(bitmap, 0, 0);
      const pngBlob = await new Promise<Blob | null>((resolve) =>
        canvas.toBlob(resolve, "image/png"),
      );
      if (pngBlob) return pngBlob;
    }

    throw new Error("Unable to encode PNG for clipboard write");
  } finally {
    bitmap.close();
  }
}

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
 * can write (text, URL, color, HTML, or a decodable image with inline `dataUrl` or locally
 * materialized `BlobStore` bytes). Pure file records, unsupported image formats, and
 * unfetched remote cloud thumbnails return false.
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
      case PasteType.RTF:
        if ((item as RtfPasteItem).rtf.length > 0) return true;
        break;
      case PasteType.IMAGE: {
        const img = item as ImagesPasteItem;
        if (!isCopyableImageItem(img)) break;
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
  let fallbackRtfText: string | null = null;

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
      case PasteType.RTF:
        if (!fallbackRtfText && (item as RtfPasteItem).rtf.length > 0) {
          fallbackRtfText = (item as RtfPasteItem).rtf;
        }
        break;
      case PasteType.HTML:
        if (!blobs["text/html"] && (item as HtmlPasteItem).html.length > 0) {
          blobs["text/html"] = new Blob([(item as HtmlPasteItem).html], { type: "text/html" });
        }
        break;
      case PasteType.IMAGE: {
        const img = item as ImagesPasteItem;
        if (!blobs["image/png"] && isCopyableImageItem(img)) {
          const mime = inferImageMime(img);
          if (img.dataUrl) {
            const res = await fetch(img.dataUrl);
            const rawBuf = await res.arrayBuffer();
            blobs["image/png"] = await toClipboardPngBlob(
              new Uint8Array(rawBuf),
              mime,
            );
          } else if (img.hash && img.relativePathList?.[0]) {
            const buf = await BlobStore.get(img.hash, img.relativePathList[0]);
            if (buf) {
              blobs["image/png"] = await toClipboardPngBlob(
                new Uint8Array(buf),
                mime,
              );
            }
          }
        }
        break;
      }
    }
  }

  // Always prefer verbatim text/URL over synthetic color or raw RTF fallback.
  const finalPlainText = plainText ?? fallbackColorText ?? fallbackRtfText;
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
