/**
 * Bounded IndexedDB staging helpers for clipboard images (<= 25 MiB) and files
 * (<= 100 MiB cumulative) captured inside the offscreen document.
 *
 * Guarantees:
 * - Enforces upfront byte caps before reading payload bytes into memory.
 * - Keeps IPC `chrome.runtime.sendMessage` responses well below Chrome's 64 MiB limit
 *   by capping cumulative inline base64 payloads (`MAX_IPC_INLINE_BYTES = 4 MiB`) and
 *   routing overflow / large items directly into `BlobStore`.
 * - Uses hardware-accelerated native WebCrypto `SHA-256` (`crypto.subtle.digest`) as the
 *   exact full-content cache key so unchanged large files on repeated 1-second polls neither
 *   block the JS main thread with synchronous MurmurHash3 nor rewrite IndexedDB, while
 *   still detecting even a 1-bit middle-byte mutation.
 * - Computes protocol-compatible `CrossPasteHash` only on cache miss (new or modified content)
 *   and retains the entire previous clipboard batch's exact key map (replaced atomically per
 *   clipboard batch) so polling 20+ unchanged large files never thrashes cache or disk.
 */

import { CrossPasteHash } from "@/shared/core";
import {
  CLOUD_MAX_FILE_BYTES,
  CLOUD_MAX_IMAGE_BYTES,
  MAX_OFFSCREEN_FILE_SIZE,
} from "./limits";
import { BlobStore } from "@/shared/storage/blob-store";

/**
 * Maximum cumulative raw byte budget serialized as base64 `dataUrl` inside a single
 * `READ_CLIPBOARD` IPC response (~5.3 MiB base64 JSON, comfortably below Chrome's 64 MiB limit).
 * Any files exceeding either `MAX_OFFSCREEN_FILE_SIZE` (1 MiB) or this remaining budget are
 * staged directly into IndexedDB `BlobStore` instead.
 */
export const MAX_IPC_INLINE_BYTES = 4 * 1024 * 1024;

/** Maps exact native full-content key (`kind:name:size:sha256Hex`) -> protocol CrossPasteHash. */
let lastObservedBatchHashes = new Map<string, string>();

export interface ClipboardStagingBatch {
  readonly entries: Map<string, string>;
  /** Replaces the previous batch's exact hash map once the read cycle completes cleanly. */
  commit(): void;
}

export function beginClipboardStagingBatch(): ClipboardStagingBatch {
  const entries = new Map<string, string>();
  return {
    entries,
    commit() {
      lastObservedBatchHashes = entries;
    },
  };
}

export function clearLargeMediaFingerprintCache(): void {
  lastObservedBatchHashes = new Map<string, string>();
}

function generateStageId(): string {
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") {
    return crypto.randomUUID();
  }
  return `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`;
}

async function computeNativeSha256Hex(buf: ArrayBuffer): Promise<string> {
  const digest = await crypto.subtle.digest("SHA-256", buf);
  const bytes = new Uint8Array(digest);
  let hex = "";
  for (let i = 0; i < bytes.length; i++) {
    hex += bytes[i].toString(16).padStart(2, "0");
  }
  return hex;
}

export interface StagedBlobOutcome {
  readonly contentHash: string;
  readonly stagedBlobId?: string;
  readonly reusedCachedHash?: boolean;
}

export interface StageBlobOptions {
  readonly forceStage?: boolean;
  readonly isCancelled?: () => boolean;
  readonly batch?: ClipboardStagingBatch;
  readonly nowMs?: number;
}

/**
 * Decides per-file whether `offscreen.ts` should inline as `dataUrl`, stage into IndexedDB,
 * or skip reading entirely when the cumulative batch exceeds `CLOUD_MAX_FILE_BYTES` (100 MiB).
 */
export function planClipboardFileReads(
  files: readonly { size: number }[],
  initialInlineBudget: number = MAX_IPC_INLINE_BYTES,
): Array<"inline" | "stage" | "skip"> {
  const totalBytes = files.reduce((sum, f) => sum + Math.max(0, f.size), 0);
  if (totalBytes > CLOUD_MAX_FILE_BYTES) {
    return files.map(() => "skip");
  }
  let remainingInline = Math.max(0, initialInlineBudget);
  return files.map((f) => {
    const size = Math.max(0, f.size);
    if (size <= MAX_OFFSCREEN_FILE_SIZE && size <= remainingInline) {
      remainingInline -= size;
      return "inline";
    }
    return "stage";
  });
}

/**
 * Stages a clipboard image (`<= CLOUD_MAX_IMAGE_BYTES`) directly into `BlobStore`.
 * Uses async native WebCrypto SHA-256 as the exact full-content cache key and computes
 * `CrossPasteHash.hashBytes` + writes IndexedDB only when the image content changed.
 */
export async function stageLargeClipboardImage(
  blob: Blob,
  fileName: string,
  options?: StageBlobOptions,
): Promise<StagedBlobOutcome | null> {
  if (blob.size <= 0 || blob.size > CLOUD_MAX_IMAGE_BYTES) {
    return null;
  }

  const buf = await blob.arrayBuffer();
  if (buf.byteLength > CLOUD_MAX_IMAGE_BYTES) {
    return null;
  }
  const shaHex = await computeNativeSha256Hex(buf);
  const exactKey = `img:${fileName}:${buf.byteLength}:${shaHex}`;

  const cachedHash = lastObservedBatchHashes.get(exactKey);
  const contentHash = cachedHash ?? CrossPasteHash.hashBytes(new Uint8Array(buf));

  if (options?.batch) {
    options.batch.entries.set(exactKey, contentHash);
  } else {
    lastObservedBatchHashes.set(exactKey, contentHash);
  }

  if (!options?.forceStage && cachedHash !== undefined) {
    return { contentHash, reusedCachedHash: true };
  }

  if (options?.isCancelled?.()) {
    return null;
  }
  const stageId = generateStageId();
  await BlobStore.putStaged(stageId, fileName, buf, options?.nowMs);
  if (options?.isCancelled?.()) {
    await BlobStore.deleteStaged([stageId]).catch(() => {});
    return null;
  }
  return { contentHash, stagedBlobId: stageId };
}

/**
 * Stages a clipboard file (`<= CLOUD_MAX_FILE_BYTES`) directly into `BlobStore`.
 * Supports both large files (`> 1 MiB`) and small files overflowed from the inline IPC budget.
 * Uses async native WebCrypto SHA-256 as the exact full-content cache key and computes
 * `CrossPasteHash.hashFileBytes` + writes IndexedDB only when the file content changed.
 */
export async function stageLargeClipboardFile(
  file: File,
  options?: StageBlobOptions,
): Promise<StagedBlobOutcome | null> {
  if (file.size < 0 || file.size > CLOUD_MAX_FILE_BYTES) {
    return null;
  }

  const buf = await file.arrayBuffer();
  if (buf.byteLength > CLOUD_MAX_FILE_BYTES) {
    return null;
  }
  const shaHex = await computeNativeSha256Hex(buf);
  const exactKey = `file:${file.name}:${buf.byteLength}:${shaHex}`;

  const cachedHash = lastObservedBatchHashes.get(exactKey);
  const contentHash =
    cachedHash ?? CrossPasteHash.hashFileBytes(new Uint8Array(buf));

  if (options?.batch) {
    options.batch.entries.set(exactKey, contentHash);
  } else {
    lastObservedBatchHashes.set(exactKey, contentHash);
  }

  if (!options?.forceStage && cachedHash !== undefined) {
    return { contentHash, reusedCachedHash: true };
  }

  if (options?.isCancelled?.()) {
    return null;
  }
  const stageId = generateStageId();
  await BlobStore.putStaged(stageId, file.name, buf, options?.nowMs);
  if (options?.isCancelled?.()) {
    await BlobStore.deleteStaged([stageId]).catch(() => {});
    return null;
  }
  return { contentHash, stagedBlobId: stageId };
}
