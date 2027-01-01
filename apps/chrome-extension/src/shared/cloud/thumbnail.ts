/**
 * Progressive image thumbnail encoding for CrossPaste Cloud (`CloudItemPayloadV1.thumbnailBase64`).
 *
 * - Validates image header pixel counts against `MAX_IMAGE_PIXELS` (`16384 * 16384`) BEFORE
 *   decoding pixels via `createImageBitmap`, protecting against decompression/pixel bombs.
 * - Uses `OffscreenCanvas` (MV3 Service Worker compatible) to scale longest edge `<= 480px`
 *   and encode WebP/JPEG within `<= 40 KiB` (`MAX_THUMBNAIL_BYTES`).
 */

import { base64Encode } from "./encoding";
import { MAX_THUMBNAIL_BYTES } from "./envelope-types";

/** Maximum decoded pixel budget aligned with desktop (`16384 * 16384`). */
export const MAX_IMAGE_PIXELS = 16384 * 16384;
export const DEFAULT_THUMBNAIL_MAX_DIMENSION = 480;
export const DEFAULT_THUMBNAIL_MAX_BYTES = MAX_THUMBNAIL_BYTES;

const QUALITY_LADDER = [0.8, 0.65, 0.5, 0.35, 0.22] as const;

export interface EncodedThumbnail {
  readonly bytes: Uint8Array<ArrayBuffer>;
  readonly mimeType: "image/webp" | "image/jpeg" | "image/png";
}

export interface CloudThumbnailEncoder {
  encode(
    imageBytes: Uint8Array,
    mimeType: string,
    maxDimension?: number,
    maxBytes?: number,
  ): Promise<EncodedThumbnail | null>;
}

export function isWebpBytes(data: Uint8Array): boolean {
  return (
    data.byteLength >= 12 &&
    data[0] === 0x52 && // R
    data[1] === 0x49 && // I
    data[2] === 0x46 && // F
    data[3] === 0x46 && // F
    data[8] === 0x57 && // W
    data[9] === 0x45 && // E
    data[10] === 0x42 && // B
    data[11] === 0x50 // P
  );
}

export function isPngBytes(data: Uint8Array): boolean {
  return (
    data.byteLength >= 8 &&
    data[0] === 0x89 &&
    data[1] === 0x50 &&
    data[2] === 0x4e &&
    data[3] === 0x47 &&
    data[4] === 0x0d &&
    data[5] === 0x0a &&
    data[6] === 0x1a &&
    data[7] === 0x0a
  );
}

/** Detects image MIME type from magic bytes (matching desktop `thumbnail_file_name_for_bytes`). */
export function detectThumbnailMimeType(
  bytes: Uint8Array,
): "image/webp" | "image/png" | "image/jpeg" {
  if (isWebpBytes(bytes)) return "image/webp";
  if (isPngBytes(bytes)) return "image/png";
  return "image/jpeg";
}

/** Formats decoded inline thumbnail bytes as a renderable data URL. */
export function thumbnailBytesToDataUrl(bytes: Uint8Array): string {
  const mime = detectThumbnailMimeType(bytes);
  return `data:${mime};base64,${base64Encode(bytes)}`;
}

/**
 * Header-only `(width, height)` parser for PNG, GIF, BMP, WebP, and JPEG SOF frames.
 * Used before decoding full pixel buffers to reject pixel bombs early.
 */
export function sniffImageHeaderDimensions(
  data: Uint8Array,
): { width: number; height: number } | null {
  return (
    parsePngDims(data) ??
    parseGifDims(data) ??
    parseBmpDims(data) ??
    parseWebpDims(data) ??
    parseJpegDims(data)
  );
}

function parsePngDims(data: Uint8Array): { width: number; height: number } | null {
  if (
    data.byteLength < 24 ||
    !isPngBytes(data) ||
    data[12] !== 0x49 || // I
    data[13] !== 0x48 || // H
    data[14] !== 0x44 || // D
    data[15] !== 0x52 // R
  ) {
    return null;
  }
  const view = new DataView(data.buffer, data.byteOffset, data.byteLength);
  return { width: view.getUint32(16, false), height: view.getUint32(20, false) };
}

function parseGifDims(data: Uint8Array): { width: number; height: number } | null {
  if (data.byteLength < 10) return null;
  const sig = String.fromCharCode(
    data[0],
    data[1],
    data[2],
    data[3],
    data[4],
    data[5],
  );
  if (sig !== "GIF87a" && sig !== "GIF89a") return null;
  const view = new DataView(data.buffer, data.byteOffset, data.byteLength);
  return { width: view.getUint16(6, true), height: view.getUint16(8, true) };
}

function parseBmpDims(data: Uint8Array): { width: number; height: number } | null {
  if (data.byteLength < 26 || data[0] !== 0x42 || data[1] !== 0x4d) return null;
  const view = new DataView(data.buffer, data.byteOffset, data.byteLength);
  return {
    width: Math.abs(view.getInt32(18, true)),
    height: Math.abs(view.getInt32(22, true)),
  };
}

function parseWebpDims(data: Uint8Array): { width: number; height: number } | null {
  if (data.byteLength < 30 || !isWebpBytes(data)) return null;
  const chunk = String.fromCharCode(data[12], data[13], data[14], data[15]);
  if (chunk === "VP8X") {
    const width = (data[24] | (data[25] << 8) | (data[26] << 16)) + 1;
    const height = (data[27] | (data[28] << 8) | (data[29] << 16)) + 1;
    return { width, height };
  }
  if (chunk === "VP8 ") {
    if (data[23] !== 0x9d || data[24] !== 0x01 || data[25] !== 0x2a) return null;
    const view = new DataView(data.buffer, data.byteOffset, data.byteLength);
    return {
      width: view.getUint16(26, true) & 0x3fff,
      height: view.getUint16(28, true) & 0x3fff,
    };
  }
  if (chunk === "VP8L") {
    if (data[20] !== 0x2f) return null;
    const view = new DataView(data.buffer, data.byteOffset, data.byteLength);
    const bits = view.getUint32(21, true);
    return {
      width: (bits & 0x3fff) + 1,
      height: ((bits >>> 14) & 0x3fff) + 1,
    };
  }
  return null;
}

function parseJpegDims(data: Uint8Array): { width: number; height: number } | null {
  if (data.byteLength < 4 || data[0] !== 0xff || data[1] !== 0xd8) return null;
  let i = 2;
  while (i + 4 <= data.byteLength) {
    while (i < data.byteLength && data[i] !== 0xff) i++;
    while (i < data.byteLength && data[i] === 0xff) i++;
    if (i >= data.byteLength) break;
    const marker = data[i++];
    if (marker === 0xd9 || marker === 0xda) break;
    if (marker === 0x01 || (marker >= 0xd0 && marker <= 0xd8)) continue;
    if (i + 2 > data.byteLength) break;
    const segLen = (data[i] << 8) | data[i + 1];
    if (segLen < 2 || i + segLen > data.byteLength) break;
    const isSof =
      (marker >= 0xc0 && marker <= 0xc3) ||
      (marker >= 0xc5 && marker <= 0xc7) ||
      (marker >= 0xc9 && marker <= 0xcb) ||
      (marker >= 0xcd && marker <= 0xcf);
    if (isSof && segLen >= 7) {
      const height = (data[i + 3] << 8) | data[i + 4];
      const width = (data[i + 5] << 8) | data[i + 6];
      return { width, height };
    }
    i += segLen;
  }
  return null;
}

function isWithinPixelLimit(width: number, height: number): boolean {
  if (width <= 0 || height <= 0) return false;
  return width * height <= MAX_IMAGE_PIXELS;
}

/**
 * MV3 `OffscreenCanvas` + `createImageBitmap` thumbnail encoder.
 * Rejects pixel bombs before decoding, downscales to `<= 480px` longest edge, and iterates
 * a dimension/quality ladder (WebP first, JPEG fallback) to fit within `<= 40 KiB`.
 */
export class OffscreenCanvasThumbnailEncoder implements CloudThumbnailEncoder {
  async encode(
    imageBytes: Uint8Array,
    mimeType = "image/png",
    maxDimension: number = DEFAULT_THUMBNAIL_MAX_DIMENSION,
    maxBytes: number = DEFAULT_THUMBNAIL_MAX_BYTES,
  ): Promise<EncodedThumbnail | null> {
    if (
      imageBytes.byteLength === 0 ||
      maxDimension <= 0 ||
      maxBytes <= 0 ||
      typeof OffscreenCanvas === "undefined" ||
      typeof createImageBitmap === "undefined"
    ) {
      return null;
    }

    const headerDims = sniffImageHeaderDimensions(imageBytes);
    if (headerDims && !isWithinPixelLimit(headerDims.width, headerDims.height)) {
      console.warn(
        `[CloudThumbnail] Rejected image exceeding MAX_IMAGE_PIXELS (${headerDims.width}x${headerDims.height})`,
      );
      return null;
    }

    const copy = new Uint8Array(imageBytes.byteLength);
    copy.set(imageBytes);
    const srcBlob = new Blob([copy], { type: mimeType || "image/png" });

    let bitmap: ImageBitmap;
    try {
      bitmap = await createImageBitmap(srcBlob);
    } catch {
      return null;
    }

    try {
      if (!isWithinPixelLimit(bitmap.width, bitmap.height)) {
        return null;
      }

      const rawDims = [
        maxDimension,
        Math.max(96, Math.floor((maxDimension * 2) / 3)),
        Math.max(96, Math.floor(maxDimension / 2)),
        96,
      ];
      const dimLadder = [...new Set(rawDims)];
      const formats: ReadonlyArray<"image/webp" | "image/jpeg"> = [
        "image/webp",
        "image/jpeg",
      ];

      for (const dim of dimLadder) {
        const longest = Math.max(bitmap.width, bitmap.height);
        const scale = longest > dim ? dim / longest : 1;
        const targetW = Math.max(1, Math.round(bitmap.width * scale));
        const targetH = Math.max(1, Math.round(bitmap.height * scale));

        const canvas = new OffscreenCanvas(targetW, targetH);
        const ctx = canvas.getContext("2d");
        if (!ctx) return null;
        ctx.drawImage(bitmap, 0, 0, targetW, targetH);

        for (const format of formats) {
          for (const quality of QUALITY_LADDER) {
            try {
              const outBlob = await canvas.convertToBlob({
                type: format,
                quality,
              });
              if (outBlob.size > 0 && outBlob.size <= maxBytes) {
                const buf = new Uint8Array(await outBlob.arrayBuffer());
                return { bytes: buf, mimeType: format };
              }
            } catch {
              // Format may be unsupported in the current environment; try next.
              break;
            }
          }
        }
      }
      return null;
    } finally {
      bitmap.close();
    }
  }
}
