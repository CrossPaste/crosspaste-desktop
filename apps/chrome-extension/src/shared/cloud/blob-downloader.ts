/**
 * On-demand R2 blob downloader (`CloudBlobDownloader`) for remote cloud images and files.
 *
 * Responsibilities:
 * - Single-flight deduplication per `pasteUuid`.
 * - Checks `cloud_tombstones` and local `BlobStore` BEFORE requesting presigned R2 GET URLs.
 * - Requests presigned download targets via `POST /v1/items/{itemId}/downloads`, streams
 *   4 MiB AEAD chunks through `CloudEnvelope` v2 decryption with constant-time SHA-256
 *   verification, refreshes expired `403` presigned URLs once, persists verified plaintext into
 *   `BlobStore`, updates `PasteData.cloudBlobs` download status, and optionally triggers browser
 *   file download (`chrome.downloads.download`).
 */

import type { PasteCloudBlobMeta, PasteData } from "@/shared/models/paste-data";
import { PasteType } from "@/shared/models/paste-item";
import { BlobStore } from "@/shared/storage/blob-store";
import { CloudSyncStore } from "@/shared/storage/cloud-sync-store";
import { PasteStore } from "@/shared/storage/paste-store";
import type { CloudSession } from "./cloud-session";
import type { CloudR2TransferClient } from "./r2-transfer";
import type { CloudSyncClient } from "./sync-client";
import {
  CloudFailureCode,
  isItemDeletedFailure,
  type CloudBlobDownloadProgress,
  type CloudDownloadTarget,
} from "./types";

export interface BlobDownloadOptions {
  /** Restrict download to a specific file name or blob index (defaults to all non-payload blobs). */
  readonly fileName?: string;
  readonly blobIdx?: number;
  /** When true, invokes `triggerBrowserDownload` for each downloaded blob. */
  readonly triggerBrowserDownload?: boolean;
}

export type BlobDownloadResult =
  | {
      readonly ok: true;
      readonly paste: PasteData;
      readonly downloadedFiles: readonly string[];
    }
  | {
      readonly ok: false;
      readonly code: string;
      readonly message: string;
    };

export interface CloudBrowserDownloadParams {
  readonly bytes: Uint8Array<ArrayBuffer>;
  readonly hash: string;
  readonly storeFileName: string;
  readonly fileName: string;
  readonly mimeType: string;
}

export interface CloudBlobDownloaderOptions {
  readonly session: CloudSession;
  readonly syncClient: CloudSyncClient;
  readonly r2Client: CloudR2TransferClient;
  readonly clockMs?: () => number;
  readonly triggerBrowserDownload?: (
    params: CloudBrowserDownloadParams,
  ) => Promise<boolean>;
  readonly onBlobsReady?: (hash: string) => void;
  readonly onPasteUpdated?: () => void;
  readonly onPasteDeleted?: (pasteId: number) => void;
  readonly onProgress?: (progress: CloudBlobDownloadProgress) => void;
}

function resolveBlobStoreHash(paste: PasteData): string {
  const appear = paste.pasteAppearItem;
  if (
    appear &&
    (appear.type === PasteType.IMAGE || appear.type === PasteType.FILE) &&
    appear.hash
  ) {
    return appear.hash;
  }
  return paste.hash;
}

function resolveBlobStoreFileName(blob: PasteCloudBlobMeta): string {
  return blob.relativePath || blob.fileName;
}

export class CloudBlobDownloader {
  private readonly session: CloudSession;
  private readonly syncClient: CloudSyncClient;
  private readonly r2Client: CloudR2TransferClient;
  private readonly clockMs: () => number;
  private readonly triggerBrowserDownload?: (
    params: CloudBrowserDownloadParams,
  ) => Promise<boolean>;
  private readonly onBlobsReady?: (hash: string) => void;
  private readonly onPasteUpdated?: () => void;
  private readonly onPasteDeleted?: (pasteId: number) => void;
  private readonly onProgress?: (progress: CloudBlobDownloadProgress) => void;

  private readonly inFlight = new Map<string, Promise<BlobDownloadResult>>();

  constructor(options: CloudBlobDownloaderOptions) {
    this.session = options.session;
    this.syncClient = options.syncClient;
    this.r2Client = options.r2Client;
    this.clockMs = options.clockMs ?? Date.now;
    this.triggerBrowserDownload = options.triggerBrowserDownload;
    this.onBlobsReady = options.onBlobsReady;
    this.onPasteUpdated = options.onPasteUpdated;
    this.onPasteDeleted = options.onPasteDeleted;
    this.onProgress = options.onProgress;
  }

  /**
   * Downloads one or all R2 blobs for `pasteUuid`, coalescing concurrent requests for the same key.
   */
  downloadForPaste(
    pasteUuid: string,
    options: BlobDownloadOptions = {},
  ): Promise<BlobDownloadResult> {
    const trimmed = pasteUuid.trim();
    const key = `${trimmed}:${options.blobIdx ?? "*"}:${options.fileName ?? "*"}:${options.triggerBrowserDownload ? "dl" : "store"}`;
    const existing = this.inFlight.get(key);
    if (existing) return existing;

    const promise = this.executeDownload(trimmed, options).finally(() => {
      if (this.inFlight.get(key) === promise) {
        this.inFlight.delete(key);
      }
    });
    this.inFlight.set(key, promise);
    return promise;
  }

  private async executeDownload(
    pasteUuid: string,
    options: BlobDownloadOptions,
  ): Promise<BlobDownloadResult> {
    if (!pasteUuid) {
      return { ok: false, code: "invalid_request", message: "missing pasteUuid" };
    }

    const paste = await PasteStore.getByUuid(pasteUuid);
    if (!paste || paste._id === undefined) {
      return { ok: false, code: "not_found", message: "paste not found" };
    }

    const allBlobs = paste.cloudBlobs ?? [];
    const targetBlobs = allBlobs.filter((b) => {
      if (b.kind === "payload") return false;
      if (options.blobIdx !== undefined && b.idx !== options.blobIdx) return false;
      if (
        options.fileName !== undefined &&
        b.fileName !== options.fileName &&
        b.relativePath !== options.fileName
      ) {
        return false;
      }
      return true;
    });

    if (targetBlobs.length === 0) {
      return {
        ok: false,
        code: "not_found",
        message: "no matching cloud blobs on paste",
      };
    }

    const blobStoreHash = resolveBlobStoreHash(paste);
    const missingBlobs: PasteCloudBlobMeta[] = [];
    const alreadyLocal: Array<{ blob: PasteCloudBlobMeta; buf: ArrayBuffer }> = [];

    for (const blob of targetBlobs) {
      const storeName = resolveBlobStoreFileName(blob);
      const cached = await BlobStore.get(blobStoreHash, storeName);
      if (cached && cached.byteLength === blob.size) {
        alreadyLocal.push({ blob, buf: cached });
      } else {
        missingBlobs.push(blob);
      }
    }

    // Fast path: all requested blobs already exist locally in BlobStore — serve directly
    // without requiring an active signed-in session (matches DOWNLOAD_FILE local semantics).
    if (missingBlobs.length === 0) {
      if (options.triggerBrowserDownload && this.triggerBrowserDownload) {
        for (const { blob, buf } of alreadyLocal) {
          await this.triggerBrowserDownload({
            bytes: new Uint8Array(buf),
            hash: blobStoreHash,
            storeFileName: resolveBlobStoreFileName(blob),
            fileName: blob.fileName,
            mimeType: blob.mimeType || "application/octet-stream",
          });
        }
      }
      return {
        ok: true,
        paste,
        downloadedFiles: alreadyLocal.map(({ blob }) =>
          resolveBlobStoreFileName(blob),
        ),
      };
    }

    // Remote download required: verify active matching cloud account and pre-R2 tombstone.
    const snapshot = await this.session.getSnapshot();
    const accountId = paste.cloudAccountId ?? snapshot.accountId;
    if (!accountId || snapshot.accountId !== accountId) {
      return {
        ok: false,
        code: "unauthorized",
        message: "cloud account mismatch or signed out",
      };
    }

    if (await CloudSyncStore.hasTombstone(accountId, pasteUuid)) {
      return {
        ok: false,
        code: CloudFailureCode.ITEM_DELETED,
        message: "item has been deleted",
      };
    }

    // Mark only the first missing blob as downloading (and reset any stale "downloading"
    // status on remaining unprocessed blobs to "pending") so an early failure never leaves
    // subsequent blobs stuck in "downloading".
    let activeDownloadingIdx: number | null = missingBlobs[0].idx;
    await this.updateBlobStatusMap(paste._id, {
      downloading: [activeDownloadingIdx],
      resetToPending: missingBlobs.slice(1).map((b) => b.idx),
    });

    try {
      const keyRes = await this.session.getContentKey(paste.cloudKeyId);
      if (!keyRes.ok) {
        const errMsg =
          keyRes.kind === "failed"
            ? (keyRes.failure.message ?? keyRes.failure.code ?? "content_key_error")
            : keyRes.kind;
        await this.updateBlobStatuses(
          paste._id,
          missingBlobs.map((b) => b.idx),
          "failed",
          errMsg,
        );
        activeDownloadingIdx = null;
        return { ok: false, code: errMsg, message: errMsg };
      }

      const fetchedTargets = await this.fetchDownloadTargets(
        accountId,
        pasteUuid,
        paste,
        missingBlobs,
      );
      if (!fetchedTargets.ok) {
        activeDownloadingIdx = null;
        return fetchedTargets.error;
      }

      let targetsByIdx = new Map(fetchedTargets.targets.map((t) => [t.idx, t]));
      const downloadedFiles: string[] = alreadyLocal.map(({ blob }) =>
        resolveBlobStoreFileName(blob),
      );

      if (options.triggerBrowserDownload && this.triggerBrowserDownload) {
        for (const { blob, buf } of alreadyLocal) {
          await this.triggerBrowserDownload({
            bytes: new Uint8Array(buf),
            hash: blobStoreHash,
            storeFileName: resolveBlobStoreFileName(blob),
            fileName: blob.fileName,
            mimeType: blob.mimeType || "application/octet-stream",
          });
        }
      }

      for (let i = 0; i < missingBlobs.length; i++) {
        const blob = missingBlobs[i];
        if (i > 0) {
          activeDownloadingIdx = blob.idx;
          await this.updateBlobStatuses(paste._id, [blob.idx], "downloading");
        }

        let target = targetsByIdx.get(blob.idx);
        if (!target) {
          await this.updateBlobStatuses(
            paste._id,
            [blob.idx],
            "failed",
            "missing download target",
          );
          activeDownloadingIdx = null;
          return {
            ok: false,
            code: "not_found",
            message: `server omitted download target for blob idx=${blob.idx}`,
          };
        }

        const reportProgress = (loadedBytes: number, totalBytes: number) => {
          this.onProgress?.({
            pasteUuid,
            blobIdx: blob.idx,
            loadedBytes,
            totalBytes: Math.max(totalBytes, blob.size),
          });
        };

        reportProgress(0, blob.size);

        let r2Res = await this.r2Client.downloadDecryptedBlob({
          target,
          key: keyRes.value.keyBytes,
          accountId,
          itemId: pasteUuid,
          blobIdx: blob.idx,
          expectedPlaintextSize: blob.size,
          expectedPlaintextSha256: blob.sha256,
          onProgress: reportProgress,
        });

        // Refresh expired presigned GET URL once on HTTP 403.
        if (
          !r2Res.ok &&
          r2Res.kind === "failed" &&
          r2Res.failure.code === CloudFailureCode.PRESIGNED_EXPIRED
        ) {
          const refreshed = await this.fetchDownloadTargets(
            accountId,
            pasteUuid,
            paste,
            [blob],
          );
          if (!refreshed.ok) {
            activeDownloadingIdx = null;
            return refreshed.error;
          }
          targetsByIdx = new Map(refreshed.targets.map((t) => [t.idx, t]));
          target = targetsByIdx.get(blob.idx);
          if (target) {
            r2Res = await this.r2Client.downloadDecryptedBlob({
              target,
              key: keyRes.value.keyBytes,
              accountId,
              itemId: pasteUuid,
              blobIdx: blob.idx,
              expectedPlaintextSize: blob.size,
              expectedPlaintextSha256: blob.sha256,
              onProgress: reportProgress,
            });
          }
        }

        if (!r2Res.ok) {
          const code =
            r2Res.kind === "failed"
              ? (r2Res.failure.code ?? `http_${r2Res.failure.status ?? "network"}`)
              : r2Res.kind;
          const message =
            r2Res.kind === "failed"
              ? (r2Res.failure.message ?? code)
              : code;
          await this.updateBlobStatuses(paste._id, [blob.idx], "failed", message);
          activeDownloadingIdx = null;
          return { ok: false, code, message };
        }

        const storeName = resolveBlobStoreFileName(blob);
        await BlobStore.put(blobStoreHash, storeName, r2Res.value.bytes.buffer);
        BlobStore.notifyChange(blobStoreHash);
        this.onBlobsReady?.(blobStoreHash);
        await this.updateBlobStatuses(paste._id, [blob.idx], "downloaded");
        activeDownloadingIdx = null;
        downloadedFiles.push(storeName);

        if (options.triggerBrowserDownload && this.triggerBrowserDownload) {
          await this.triggerBrowserDownload({
            bytes: r2Res.value.bytes,
            hash: blobStoreHash,
            storeFileName: storeName,
            fileName: blob.fileName,
            mimeType: blob.mimeType || "application/octet-stream",
          });
        }
      }

      const updatedPaste = (await PasteStore.getById(paste._id)) ?? paste;
      this.onPasteUpdated?.();
      return { ok: true, paste: updatedPaste, downloadedFiles };
    } finally {
      if (activeDownloadingIdx !== null) {
        await this.updateBlobStatuses(
          paste._id,
          [activeDownloadingIdx],
          "failed",
          "download interrupted",
        ).catch(() => {});
      }
    }
  }

  private async fetchDownloadTargets(
    accountId: string,
    pasteUuid: string,
    paste: PasteData,
    missingBlobs: readonly PasteCloudBlobMeta[],
  ): Promise<
    | { readonly ok: true; readonly targets: readonly CloudDownloadTarget[] }
    | { readonly ok: false; readonly error: Extract<BlobDownloadResult, { ok: false }> }
  > {
    const dlRes = await this.syncClient.getItemDownloads(pasteUuid);
    if (dlRes.ok) {
      return { ok: true, targets: dlRes.value.blobs };
    }

    if (dlRes.kind === "failed" && isItemDeletedFailure(dlRes.failure)) {
      const removed = await CloudSyncStore.applyRemoteTombstoneAndAdvanceSeq(
        accountId,
        pasteUuid,
        paste.cloudSeq ?? 0,
        this.clockMs(),
      );
      if (removed.candidateBlobHashes.length > 0) {
        const unreferenced = await PasteStore.filterUnreferencedBlobHashes(
          removed.candidateBlobHashes,
        );
        for (const h of unreferenced) {
          await BlobStore.deleteForPaste(h);
        }
      }
      if (removed.deletedLocalPasteId !== null) {
        this.onPasteDeleted?.(removed.deletedLocalPasteId);
      }
      return {
        ok: false,
        error: {
          ok: false,
          code: CloudFailureCode.ITEM_DELETED,
          message: "item has been deleted on cloud",
        },
      };
    }

    const code =
      dlRes.kind === "failed"
        ? (dlRes.failure.code ?? `http_${dlRes.failure.status ?? "network"}`)
        : dlRes.kind;
    const message =
      dlRes.kind === "failed" ? (dlRes.failure.message ?? code) : code;
    if (paste._id !== undefined) {
      await this.updateBlobStatuses(
        paste._id,
        missingBlobs.map((b) => b.idx),
        "failed",
        message,
      );
    }
    return { ok: false, error: { ok: false, code, message } };
  }

  private async updateBlobStatusMap(
    pasteId: number,
    changes: {
      readonly downloading?: readonly number[];
      readonly resetToPending?: readonly number[];
    },
  ): Promise<void> {
    const downloadingSet = new Set(changes.downloading ?? []);
    const resetSet = new Set(changes.resetToPending ?? []);
    if (downloadingSet.size === 0 && resetSet.size === 0) return;

    const existing = await PasteStore.getById(pasteId);
    if (!existing || !existing.cloudBlobs) return;

    let changed = false;
    const nextBlobs = existing.cloudBlobs.map((b) => {
      if (downloadingSet.has(b.idx)) {
        changed = true;
        const updated: PasteCloudBlobMeta = { ...b, status: "downloading" };
        delete updated.lastError;
        return updated;
      }
      if (resetSet.has(b.idx) && b.status === "downloading") {
        changed = true;
        const updated: PasteCloudBlobMeta = { ...b, status: "pending" };
        delete updated.lastError;
        return updated;
      }
      return b;
    });
    if (!changed) return;
    await PasteStore.updateById(pasteId, { cloudBlobs: nextBlobs });
    this.onPasteUpdated?.();
  }

  private async updateBlobStatuses(
    pasteId: number,
    blobIndices: readonly number[],
    status: PasteCloudBlobMeta["status"],
    lastError?: string,
  ): Promise<void> {
    const idxSet = new Set(blobIndices);
    const existing = await PasteStore.getById(pasteId);
    if (!existing || !existing.cloudBlobs) return;
    const nextBlobs = existing.cloudBlobs.map((b) => {
      if (!idxSet.has(b.idx)) return b;
      const updated: PasteCloudBlobMeta = {
        ...b,
        status,
      };
      if (lastError !== undefined) {
        updated.lastError = lastError;
      } else {
        delete updated.lastError;
      }
      return updated;
    });
    await PasteStore.updateById(pasteId, { cloudBlobs: nextBlobs });
    this.onPasteUpdated?.();
  }
}
