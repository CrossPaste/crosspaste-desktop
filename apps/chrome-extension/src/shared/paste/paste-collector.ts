import { CrossPasteHash } from "@/shared/core";
import { PasteTypeInt } from "@/shared/models/paste-item";
import type { PasteItem } from "@/shared/models/paste-item";
import type { PasteCollection } from "@/shared/models/paste-data";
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
}

export interface ClipboardResult {
  text: string | null;
  html: string | null;
  htmlBackgroundColor: number | null;
  rtf: string | null;
  imageDataUrl: string | null;
  files: ClipboardFileInfo[] | null;
}

export interface CollectedPaste {
  pasteAppearItem: PasteItem;
  pasteCollection: PasteCollection;
  pasteType: number;
  size: number;
  hash: string;
  /** Files that need blob storage (name → dataUrl, optional per-item hash) */
  fileBlobs: Array<{ name: string; dataUrl: string; hash?: string }>;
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

const MAX_FILE_SIZE = 32 * 1024 * 1024; // 32MB

function collectFileItems(
  files: ClipboardFileInfo[],
  hashText: HashFn,
  hashFileBytes: HashBytesFn,
): { items: TypedItem[]; fileBlobs: Array<{ name: string; dataUrl: string; hash?: string }> } {
  const fileBlobs: Array<{ name: string; dataUrl: string; hash?: string }> = [];
  if (files.length === 0) return { items: [], fileBlobs };

  const totalSize = files.reduce((sum, f) => sum + f.size, 0);
  if (totalSize > MAX_FILE_SIZE) return { items: [], fileBlobs };

  // Build fileInfoTreeMap matching CrossPaste's SingleFileInfoTree wire format:
  // { type: "file", size, hash }. Hash raw file bytes (including 0-byte files via
  // streaming MurmurHash3, matching Rust `codec::hash_file` / `create::files`).
  const fileInfoTreeMap: Record<string, { type: "file"; size: number; hash: string }> = {};
  for (const f of files) {
    const fileHash =
      f.dataUrl !== null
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
    if (f.dataUrl !== null) {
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
  let fileBlobs: Array<{ name: string; dataUrl: string; hash?: string }> = [];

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
