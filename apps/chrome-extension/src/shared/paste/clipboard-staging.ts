/**
 * Bounded IndexedDB staging helpers for large clipboard images (> 1 MiB, <= 25 MiB)
 * and files (> 1 MiB, <= 100 MiB total) captured inside the offscreen document.
 *
 * Avoids sending multi-megabyte base64 strings across `chrome.runtime.sendMessage` IPC
 * while enforcing upfront byte limits before reading payload bytes into memory.
 * Uses a lightweight 2 KiB head + 2 KiB tail fingerprint cache so 1-second clipboard
 * polling does not repeatedly hash or rewrite an unchanged large file sitting on the
 * system clipboard.
 */

import { CrossPasteHash } from "@/shared/core";
import {
  CLOUD_MAX_FILE_BYTES,
  CLOUD_MAX_IMAGE_BYTES,
  MAX_OFFSCREEN_FILE_SIZE,
} from "./limits";
import { BlobStore } from "@/shared/storage/blob-store";

const FINGERPRINT_SAMPLE_BYTES = 2048;
const MAX_FINGERPRINT_CACHE_ENTRIES = 8;

const largeMediaHashCache = new Map<string, string>();

function rememberCachedHash(fingerprint: string, contentHash: string): void {
  largeMediaHashCache.delete(fingerprint);
  largeMediaHashCache.set(fingerprint, contentHash);
  while (largeMediaHashCache.size > MAX_FINGERPRINT_CACHE_ENTRIES) {
    const oldest = largeMediaHashCache.keys().next().value;
    if (oldest !== undefined) {
      largeMediaHashCache.delete(oldest);
    } else {
      break;
    }
  }
}

export function clearLargeMediaFingerprintCache(): void {
  largeMediaHashCache.clear();
}

function generateStageId(): string {
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") {
    return crypto.randomUUID();
  }
  return `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`;
}

function bytesToHex(bytes: Uint8Array): string {
  let out = "";
  for (let i = 0; i < bytes.length; i++) {
    out += bytes[i].toString(16).padStart(2, "0");
  }
  return out;
}

async function computeBlobSampleFingerprint(
  blob: Blob,
  prefix: string,
): Promise<string> {
  const headLen = Math.min(FINGERPRINT_SAMPLE_BYTES, blob.size);
  const headBuf = await blob.slice(0, headLen).arrayBuffer();
  const tailStart = Math.max(0, blob.size - FINGERPRINT_SAMPLE_BYTES);
  const tailBuf =
    tailStart > 0 ? await blob.slice(tailStart, blob.size).arrayBuffer() : null;
  const headHash = CrossPasteHash.hashBytes(new Uint8Array(headBuf));
  const tailHash = tailBuf
    ? CrossPasteHash.hashBytes(new Uint8Array(tailBuf))
    : headHash;
  const headEdge = bytesToHex(new Uint8Array(headBuf, 0, Math.min(8, headBuf.byteLength)));
  return `${prefix}:${blob.size}:${blob.type}:${headHash}:${tailHash}:${headEdge}`;
}

export interface StagedBlobOutcome {
  readonly contentHash: string;
  readonly stagedBlobId?: string;
  readonly reusedCachedHash?: boolean;
}

/**
 * Stages a large clipboard image (`> MAX_OFFSCREEN_FILE_SIZE` and `<= CLOUD_MAX_IMAGE_BYTES`)
 * directly into `BlobStore`. Returns `null` if the blob exceeds the image cap.
 */
export async function stageLargeClipboardImage(
  blob: Blob,
  fileName: string,
  options?: { forceStage?: boolean; isCancelled?: () => boolean },
): Promise<StagedBlobOutcome | null> {
  if (blob.size <= MAX_OFFSCREEN_FILE_SIZE || blob.size > CLOUD_MAX_IMAGE_BYTES) {
    return null;
  }

  const fingerprint = await computeBlobSampleFingerprint(blob, `img:${fileName}`);
  const cachedHash = largeMediaHashCache.get(fingerprint);
  if (!options?.forceStage && cachedHash) {
    rememberCachedHash(fingerprint, cachedHash);
    return { contentHash: cachedHash, reusedCachedHash: true };
  }

  const buf = await blob.arrayBuffer();
  if (buf.byteLength > CLOUD_MAX_IMAGE_BYTES) {
    return null;
  }
  const contentHash = CrossPasteHash.hashBytes(new Uint8Array(buf));
  rememberCachedHash(fingerprint, contentHash);

  if (options?.isCancelled?.()) {
    return null;
  }
  const stageId = generateStageId();
  await BlobStore.putStaged(stageId, fileName, buf);
  if (options?.isCancelled?.()) {
    await BlobStore.deleteStaged([stageId]).catch(() => {});
    return null;
  }
  return { contentHash, stagedBlobId: stageId };
}

/**
 * Stages a large clipboard file (`> MAX_OFFSCREEN_FILE_SIZE` and `<= CLOUD_MAX_FILE_BYTES`)
 * directly into `BlobStore`. Callers must verify the cumulative paste file size <= `CLOUD_MAX_FILE_BYTES`
 * upfront before invoking this helper.
 */
export async function stageLargeClipboardFile(
  file: File,
  options?: { forceStage?: boolean; isCancelled?: () => boolean },
): Promise<StagedBlobOutcome | null> {
  if (file.size <= MAX_OFFSCREEN_FILE_SIZE || file.size > CLOUD_MAX_FILE_BYTES) {
    return null;
  }

  const lastMod = typeof file.lastModified === "number" ? file.lastModified : 0;
  const fingerprint = await computeBlobSampleFingerprint(
    file,
    `file:${file.name}:${lastMod}`,
  );
  const cachedHash = largeMediaHashCache.get(fingerprint);
  if (!options?.forceStage && cachedHash) {
    rememberCachedHash(fingerprint, cachedHash);
    return { contentHash: cachedHash, reusedCachedHash: true };
  }

  const buf = await file.arrayBuffer();
  if (buf.byteLength > CLOUD_MAX_FILE_BYTES) {
    return null;
  }
  const contentHash = CrossPasteHash.hashFileBytes(new Uint8Array(buf));
  rememberCachedHash(fingerprint, contentHash);

  if (options?.isCancelled?.()) {
    return null;
  }
  const stageId = generateStageId();
  await BlobStore.putStaged(stageId, file.name, buf);
  if (options?.isCancelled?.()) {
    await BlobStore.deleteStaged([stageId]).catch(() => {});
    return null;
  }
  return { contentHash, stagedBlobId: stageId };
}
