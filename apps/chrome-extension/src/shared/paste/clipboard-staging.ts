/**
 * Bounded IndexedDB staging helpers for clipboard images (<= 25 MiB) and files
 * (<= 100 MiB cumulative) captured inside the offscreen document.
 *
 * Guarantees:
 * - Enforces upfront byte caps before reading payload bytes into memory.
 * - Keeps IPC `chrome.runtime.sendMessage` responses well below Chrome's 64 MiB limit
 *   by capping cumulative inline base64 payloads (`MAX_IPC_INLINE_BYTES = 4 MiB`) and
 *   routing overflow / large items directly into `BlobStore`.
 * - Computes exact full-content `CrossPasteHash` values (never head/tail sampling) so
 *   middle-byte mutations are never misclassified as duplicates.
 * - Retains the entire previous clipboard batch's exact content keys (unbounded by a tiny
 *   fixed LRU size, replaced atomically per clipboard batch) so polling 20+ unchanged
 *   large files never re-writes IndexedDB.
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

let lastObservedBatchKeys = new Set<string>();

export interface ClipboardStagingBatch {
  readonly keys: Set<string>;
  /** Replaces the previous batch's exact key set once the read cycle completes cleanly. */
  commit(): void;
}

export function beginClipboardStagingBatch(): ClipboardStagingBatch {
  const keys = new Set<string>();
  return {
    keys,
    commit() {
      lastObservedBatchKeys = keys;
    },
  };
}

export function clearLargeMediaFingerprintCache(): void {
  lastObservedBatchKeys = new Set<string>();
}

function generateStageId(): string {
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") {
    return crypto.randomUUID();
  }
  return `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`;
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
 * Computes the exact full-content hash (`CrossPasteHash.hashBytes`) and skips redundant
 * IndexedDB writes when the exact content matches the previous clipboard batch.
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
  const contentHash = CrossPasteHash.hashBytes(new Uint8Array(buf));
  const exactKey = `img:${fileName}:${buf.byteLength}:${contentHash}`;

  const alreadyObserved = lastObservedBatchKeys.has(exactKey);
  if (options?.batch) {
    options.batch.keys.add(exactKey);
  } else {
    lastObservedBatchKeys.add(exactKey);
  }

  if (!options?.forceStage && alreadyObserved) {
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
 * Computes the exact full-content hash (`CrossPasteHash.hashFileBytes`) and skips redundant
 * IndexedDB writes when the exact content matches the previous clipboard batch.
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
  const contentHash = CrossPasteHash.hashFileBytes(new Uint8Array(buf));
  const exactKey = `file:${file.name}:${buf.byteLength}:${contentHash}`;

  const alreadyObserved = lastObservedBatchKeys.has(exactKey);
  if (options?.batch) {
    options.batch.keys.add(exactKey);
  } else {
    lastObservedBatchKeys.add(exactKey);
  }

  if (!options?.forceStage && alreadyObserved) {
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
