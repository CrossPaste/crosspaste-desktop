import { CrossPasteHash } from "@/shared/core";
import { PasteTypeInt } from "@/shared/models/paste-item";
import type { PasteItem } from "@/shared/models/paste-item";
import type { PasteCollection } from "@/shared/models/paste-data";
import { CLOUD_MAX_FILE_BYTES, CLOUD_MAX_IMAGE_BYTES } from "./limits";
import { detectPasteType } from "./paste-type-detector";
import type { PasteProcessPlugin, TypedItem } from "./plugin/paste-process-plugin";
import { RemoveHtmlImagePlugin } from "./plugin/remove-html-image-plugin";
import { SortPlugin } from "./plugin/sort-plugin";
import { TextToColorPlugin } from "./plugin/text-to-color-plugin";

export interface ClipboardFileInfo {
  name: string;
  size: number;
  mimeType: string;
  dataUrl: string | null;
  /** Optional IndexedDB staging key for large files (> 1 MiB, <= 100 MiB). */
  stagedBlobId?: string;
  /** Pre-computed CrossPasteHash.hashFileBytes(bytes) for staged large files. */
  contentHash?: string;
  /** True when offscreen skipped re-staging because the large file matched its cached fingerprint. */
  reusedCachedHash?: boolean;
}

export interface StagedClipboardImageInfo {
  name: string;
  size: number;
  mimeType: string;
  stagedBlobId?: string;
  /** Pre-computed CrossPasteHash.hashBytes(bytes) matching `collectImageItem`. */
  contentHash: string;
  /** True when offscreen skipped re-staging because the large image matched its cached fingerprint. */
  reusedCachedHash?: boolean;
}

export interface OversizedClipboardMediaInfo {
  readonly pasteType: number;
  readonly actualBytes: number;
  readonly maxBytes: number;
  /** Lightweight fingerprint for polling deduplication (never reads payload bytes). */
  readonly fingerprint: string;
}

export interface ClipboardResult {
  text: string | null;
  html: string | null;
  htmlBackgroundColor: number | null;
  rtf: string | null;
  imageDataUrl: string | null;
  stagedImage?: StagedClipboardImageInfo | null;
  files: ClipboardFileInfo[] | null;
  /** Optional metadata emitted when an image or file batch exceeds cloud/local size caps. */
  oversizedMedia?: OversizedClipboardMediaInfo | null;
}

/**
 * Inspects a raw `ClipboardResult` for images (> 25 MiB) or file batches (> 100 MiB)
 * that were filtered out before materialization, returning lightweight rejection metadata
 * and a stable polling fingerprint without reading payload bytes.
 */
export function detectOversizedClipboardMedia(
  result: ClipboardResult | null | undefined,
  hashText: HashFn = CrossPasteHash.hashText,
): OversizedClipboardMediaInfo | null {
  if (!result) return null;
  if (result.oversizedMedia) {
    return result.oversizedMedia;
  }
  if (result.files && result.files.length > 0) {
    const totalSize = result.files.reduce(
      (sum, f) => sum + Math.max(0, f.size),
      0,
    );
    if (totalSize > CLOUD_MAX_FILE_BYTES) {
      const namesKey = result.files
        .map((f) => `${f.name}:${f.size}:${f.mimeType}`)
        .sort(cmpUtf16)
        .join("|");
      return {
        pasteType: PasteTypeInt.FILE,
        actualBytes: totalSize,
        maxBytes: CLOUD_MAX_FILE_BYTES,
        fingerprint: `oversize:files:${totalSize}:${hashText(namesKey)}`,
      };
    }
  }
  if (result.stagedImage && result.stagedImage.size > CLOUD_MAX_IMAGE_BYTES) {
    const name = result.stagedImage.name || "clipboard-image.png";
    const id = result.stagedImage.contentHash || result.stagedImage.mimeType;
    return {
      pasteType: PasteTypeInt.IMAGE,
      actualBytes: result.stagedImage.size,
      maxBytes: CLOUD_MAX_IMAGE_BYTES,
      fingerprint: `oversize:img:${name}:${result.stagedImage.size}:${id}`,
    };
  }
  return null;
}

export interface CollectedFileBlob {
  name: string;
  dataUrl?: string;
  stagedBlobId?: string;
  hash?: string;
}

export interface CollectedPaste {
  pasteAppearItem: PasteItem;
  pasteCollection: PasteCollection;
  pasteType: number;
  size: number;
  hash: string;
  /** Files/images that need blob storage (inline dataUrl or IndexedDB stagedBlobId). */
  fileBlobs: CollectedFileBlob[];
}

type HashFn = (s: string) => string;
type HashBytesFn = (bytes: Uint8Array) => string;

/** Decode a data URL's base64 payload to raw bytes. */
function dataUrlToBytes(dataUrl: string): Uint8Array {
  const base64 = dataUrl.split(",")[1] ?? "";
  const binary = atob(base64);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) {
    bytes[i] = binary.charCodeAt(i);
  }
  return bytes;
}

/**
 * UTF-16 code unit lexicographical comparison, matching Rust `crosspaste_core::text::cmp_utf16`
 * and Kotlin's `String.compareTo`.
 */
function cmpUtf16(a: string, b: string): number {
  if (a < b) return -1;
  if (a > b) return 1;
  return 0;
}

function collectFileItems(
  files: ClipboardFileInfo[],
  hashText: HashFn,
  hashFileBytes: HashBytesFn,
): { items: TypedItem[]; fileBlobs: CollectedFileBlob[] } {
  const fileBlobs: CollectedFileBlob[] = [];
  if (files.length === 0) return { items: [], fileBlobs };

  const totalSize = files.reduce((sum, f) => sum + f.size, 0);
  if (totalSize > CLOUD_MAX_FILE_BYTES) return { items: [], fileBlobs };

  // Build fileInfoTreeMap matching CrossPaste's SingleFileInfoTree wire format:
  // { type: "file", size, hash }. Hash raw file bytes (including 0-byte files via
  // streaming MurmurHash3, matching Rust `codec::hash_file` / `create::files`).
  const fileInfoTreeMap: Record<string, { type: "file"; size: number; hash: string }> = {};
  for (const f of files) {
    const fileHash =
      f.contentHash !== undefined && f.contentHash.length > 0
        ? f.contentHash
        : f.dataUrl !== null
          ? hashFileBytes(dataUrlToBytes(f.dataUrl))
          : hashText(`${f.name}:${f.size}`);
    fileInfoTreeMap[f.name] = {
      type: "file",
      size: f.size,
      hash: fileHash,
    };
  }

  // Match Rust `crosspaste_core::paste::create::files`:
  // sort entry names in UTF-16 order and hash the concatenated child hashes.
  const sortedNames = Object.keys(fileInfoTreeMap).sort(cmpUtf16);
  const sortedChildHashes = sortedNames.map((name) => fileInfoTreeMap[name].hash);
  const filesHash =
    sortedChildHashes.length === 0
      ? ""
      : sortedChildHashes.length === 1
        ? hashText(sortedChildHashes[0])
        : hashText(sortedChildHashes.join(""));

  for (const f of files) {
    if (f.stagedBlobId) {
      fileBlobs.push({ name: f.name, stagedBlobId: f.stagedBlobId, hash: filesHash });
    } else if (f.dataUrl !== null) {
      fileBlobs.push({ name: f.name, dataUrl: f.dataUrl, hash: filesHash });
    }
  }

  return {
    items: [{
      pasteType: PasteTypeInt.FILE,
      item: {
        type: "files",
        identifiers: files.map((f) => f.mimeType),
        hash: filesHash,
        size: totalSize,
        count: files.length,
        relativePathList: files.map((f) => f.name),
        fileInfoTreeMap,
      },
    }],
    fileBlobs,
  };
}

function collectStagedImageItem(
  staged: StagedClipboardImageInfo,
): TypedItem | null {
  if (staged.size <= 0 || staged.size > CLOUD_MAX_IMAGE_BYTES) return null;
  const fileName = staged.name || "clipboard-image.png";
  const mime = staged.mimeType || "image/png";
  return {
    pasteType: PasteTypeInt.IMAGE,
    item: {
      type: "images",
      identifiers: [mime],
      hash: staged.contentHash,
      size: staged.size,
      count: 1,
      relativePathList: [fileName],
      fileInfoTreeMap: {
        [fileName]: { type: "file", size: staged.size, hash: staged.contentHash },
      },
    },
  };
}

function collectImageItem(
  imageDataUrl: string,
  hashText: HashFn,
  hashBytes?: HashBytesFn,
): TypedItem {
  const bytes = dataUrlToBytes(imageDataUrl);
  const imgSize = bytes.byteLength;
  const imgHash = hashBytes ? hashBytes(bytes) : hashText(imageDataUrl);
  return {
    pasteType: PasteTypeInt.IMAGE,
    item: {
      type: "images",
      identifiers: ["image/png"],
      hash: imgHash,
      size: imgSize,
      count: 1,
      relativePathList: ["clipboard-image.png"],
      fileInfoTreeMap: {
        "clipboard-image.png": { type: "file", size: imgSize, hash: imgHash },
      },
      dataUrl: imageDataUrl,
    },
  };
}

function collectHtmlItem(html: string, bgColor: number | null, hashText: HashFn): TypedItem {
  return {
    pasteType: PasteTypeInt.HTML,
    item: {
      type: "html",
      identifiers: ["text/html"],
      hash: hashText(html),
      size: new TextEncoder().encode(html).length,
      html,
      extraInfo: bgColor !== null ? { background: bgColor } : undefined,
    },
  };
}

function collectRtfItem(rtf: string, hashText: HashFn): TypedItem {
  return {
    pasteType: PasteTypeInt.RTF,
    item: {
      type: "rtf",
      identifiers: ["text/rtf"],
      hash: hashText(rtf),
      size: new TextEncoder().encode(rtf).length,
      rtf,
    },
  };
}

function collectTextItem(text: string, hashText: HashFn): TypedItem {
  const textSize = new TextEncoder().encode(text).length;
  const detected = detectPasteType(text);
  // Preserve original text when a color string is detected so TextToColorPlugin
  // adds the COLOR preview item alongside the verbatim TEXT sibling (keeping
  // 6-digit numbers like "123456" and alpha/rgba strings intact on copy-back).
  if (detected.pasteType === PasteTypeInt.COLOR) {
    return {
      pasteType: PasteTypeInt.TEXT,
      item: {
        type: "text",
        identifiers: ["text/plain"],
        hash: hashText(text),
        size: textSize,
        text,
        extraInfo: null,
      },
    };
  }
  detected.pasteItem.hash = hashText(text);
  detected.pasteItem.size = textSize;
  return { pasteType: detected.pasteType, item: detected.pasteItem };
}

const pasteProcessPlugins: PasteProcessPlugin[] = [
  new RemoveHtmlImagePlugin(),
  new TextToColorPlugin(),
  new SortPlugin(),
];

/**
 * Collect all clipboard formats into PasteItems, sort by priority,
 * and split into pasteAppearItem + pasteCollection.
 * Mirrors desktop PasteCollector + SortPlugin behavior.
 */
export function collectPasteItems(
  result: ClipboardResult,
  hashText: HashFn = CrossPasteHash.hashText,
  hashBytes: HashBytesFn = CrossPasteHash.hashBytes,
  hashFileBytes: HashBytesFn = CrossPasteHash.hashFileBytes,
): CollectedPaste | null {
  const items: TypedItem[] = [];
  let fileBlobs: CollectedFileBlob[] = [];

  if (result.files && result.files.length > 0) {
    const collected = collectFileItems(result.files, hashText, hashFileBytes);
    items.push(...collected.items);
    fileBlobs = collected.fileBlobs;
  }
  if (result.imageDataUrl) {
    const imageItem = collectImageItem(result.imageDataUrl, hashText, hashBytes);
    items.push(imageItem);
    // Store image data in BlobStore keyed by the image item's own hash
    // so local previews, downloads, and cloud uploads share the same lookup key.
    fileBlobs.push({ name: "clipboard-image.png", dataUrl: result.imageDataUrl, hash: imageItem.item.hash });
  } else if (result.stagedImage) {
    const stagedImageItem = collectStagedImageItem(result.stagedImage);
    if (stagedImageItem) {
      items.push(stagedImageItem);
      if (result.stagedImage.stagedBlobId) {
        fileBlobs.push({
          name: result.stagedImage.name || "clipboard-image.png",
          stagedBlobId: result.stagedImage.stagedBlobId,
          hash: stagedImageItem.item.hash,
        });
      }
    }
  }
  if (result.html) items.push(collectHtmlItem(result.html, result.htmlBackgroundColor, hashText));
  if (result.rtf) items.push(collectRtfItem(result.rtf, hashText));
  if (result.text && result.text.length > 0) items.push(collectTextItem(result.text, hashText));

  if (items.length === 0) return null;

  const context = { hashText };
  let processedItems: TypedItem[] = items;
  for (const plugin of pasteProcessPlugins) {
    processedItems = plugin.process(processedItems, context);
  }

  const appearItem = processedItems[0];
  const collectionItems = processedItems.slice(1).map((i) => i.item);
  const totalSize = processedItems.reduce((sum, i) => sum + i.item.size, 0);

  return {
    pasteAppearItem: appearItem.item,
    pasteCollection: { pasteItems: collectionItems },
    pasteType: appearItem.pasteType,
    size: totalSize,
    hash: appearItem.item.hash,
    fileBlobs,
  };
}
