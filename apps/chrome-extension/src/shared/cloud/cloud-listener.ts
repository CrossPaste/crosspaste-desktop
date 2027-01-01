/**
 * Inbound pure-cloud clipboard consumer (`CloudListener`).
 *
 * Strictly executes the layered deduplication and filtering pipeline matching desktop & mobile:
 * - **L0 Tombstone**: atomically persists `(accountId, pasteUuid)` into `cloud_tombstones`,
 *   deletes any matching local paste & outbox row, and advances `lastSeq` inside one IDB tx.
 * - **L1 Local Echo & Local Tombstone**: skips own-device echoes (`originDeviceId === selfDeviceId`
 *   or `originAppInstanceId === selfAppInstanceId`) and locally tombstoned items.
 * - **L1.5 Manifest Decrypt & TargetScope**: decrypts `inlineCipher` (`CloudItemPayloadV1`),
 *   enforces canonical `payload.pasteUuid === item.itemId`, and filters `CloudTargetScope`
 *   against `(selfAppInstanceId, platform: "extension")`.
 * - **L2 `pasteUuid` Dedup / In-Place Update**: suppresses duplicate deliveries while allowing
 *   strictly newer edited inline updates for the same `pasteUuid` to update in place.
 * - **L3 24h Hash Dedup Fallback**: catches recent matching `(origin, hash, pasteType)` records
 *   within 24 hours without creating duplicate history cards or re-writing the clipboard.
 * - **L4 Ingest**:
 *   - Inline Text/URL/HTML/RTF/Color stored immediately.
 *   - Large text (`blob 0`, `kind: "payload"`) downloaded & decrypted via R2 on receive.
 *   - Images with `thumbnailBase64` stored immediately with `thumbnailDataUrl` for instant preview
 *     and `cloudBlobs` marked `"pending"` for on-demand original download.
 *   - Files stored immediately with `cloudBlobs` marked `"pending"` for on-demand download.
 *   - Live push deliveries optionally invoke the zero-loop system clipboard writer when enabled.
 */

import {
  PasteState,
  type PasteCloudBlobMeta,
  type PasteData,
} from "@/shared/models/paste-data";
import {
  PasteType,
  PasteTypeInt,
  type FilesPasteItem,
  type HtmlPasteItem,
  type ImagesPasteItem,
  type PasteItem,
} from "@/shared/models/paste-item";
import { BlobStore } from "@/shared/storage/blob-store";
import {
  CloudSyncStore,
  DEFAULT_TOMBSTONE_RETENTION_MS,
} from "@/shared/storage/cloud-sync-store";
import { PasteStore } from "@/shared/storage/paste-store";
import { decryptPayloadV1 } from "./cloud-envelope";
import type { CloudSession } from "./cloud-session";
import { decodeStrictBase64, utf8DecodeStrict } from "./encoding";
import { MAX_THUMBNAIL_BYTES } from "./envelope-types";
import {
  decodeCloudLargePayloadBodyV1,
  getEffectiveContentRevision,
  matchesPayloadTarget,
  type CloudBlobDescriptor,
  type CloudItemPayloadV1,
} from "./payload";
import type { CloudR2TransferClient } from "./r2-transfer";
import { DEFAULT_SYNC_LIST_LIMIT, type CloudSyncClient } from "./sync-client";
import { EXTENSION_CLOUD_PLATFORM } from "./target-scope";
import { thumbnailBytesToDataUrl } from "./thumbnail";
import {
  CloudFailureCode,
  isItemDeletedFailure,
  isRetryableCloudFailure,
  type CloudItem,
} from "./types";

export interface CloudListenerConfig {
  readonly pageLimit: number;
  readonly maxPagesPerDrain: number;
  readonly hashDedupWindowMs: number;
  readonly tombstonePruneIntervalMs: number;
  readonly tombstoneRetentionMs: number;
}

export const DEFAULT_CLOUD_LISTENER_CONFIG: CloudListenerConfig = Object.freeze({
  pageLimit: DEFAULT_SYNC_LIST_LIMIT,
  maxPagesPerDrain: 20,
  hashDedupWindowMs: 24 * 60 * 60 * 1000,
  tombstonePruneIntervalMs: 6 * 60 * 60 * 1000,
  tombstoneRetentionMs: DEFAULT_TOMBSTONE_RETENTION_MS,
});

export interface CloudListenerOptions {
  readonly session: CloudSession;
  readonly syncClient: CloudSyncClient;
  readonly r2Client: CloudR2TransferClient;
  readonly getAppInstanceId: () => Promise<string>;
  readonly config?: Partial<CloudListenerConfig>;
  readonly clockMs?: () => number;
  readonly shouldAutoWriteClipboard?: () => Promise<boolean>;
  readonly writeRemoteToClipboard?: (paste: PasteData) => Promise<void>;
  readonly shouldAutoDownloadOriginalImage?: () => Promise<boolean>;
  readonly onAutoDownloadOriginalImage?: (pasteUuid: string) => void;
  readonly onRemoteItemExamined?: (
    item: CloudItem,
    payload: CloudItemPayloadV1,
  ) => void | Promise<void>;
  readonly onPasteUpdated?: () => void;
  readonly onPasteDeleted?: (pasteId: number) => void;
}

export interface CatchUpResult {
  readonly examined: number;
  readonly lastSeq: number;
  readonly status: "completed" | "more_pages" | "retryable_failure" | "stopped";
  readonly retryAfterSeconds: number | null;
}

type ItemProcessOutcome =
  | { readonly kind: "advanced"; readonly clipboardCandidate?: PasteData }
  | { readonly kind: "retry_later"; readonly retryAfterSeconds: number | null }
  | { readonly kind: "stopped" };

function htmlBackgroundColor(item: PasteItem | null | undefined): number | null {
  if (!item || item.type !== PasteType.HTML) return null;
  const extra = (item as HtmlPasteItem).extraInfo;
  if (extra && typeof extra === "object" && !Array.isArray(extra)) {
    const bg = (extra as Record<string, unknown>).background;
    if (typeof bg === "number" && Number.isSafeInteger(bg)) return bg;
  }
  return null;
}

function buildSynthesizedMediaAppearItem(
  payload: CloudItemPayloadV1,
  isImage: boolean,
): ImagesPasteItem | FilesPasteItem {
  const mediaBlobs = payload.blobs.filter((b) => b.kind !== "payload");
  const fileInfoTreeMap: Record<string, { type: "file"; size: number; hash: string }> = {};
  const relativePathList: string[] = [];
  const identifiers: string[] = [];

  for (const blob of mediaBlobs) {
    const name = blob.relativePath || blob.fileName;
    relativePathList.push(name);
    identifiers.push(
      blob.mimeType || (isImage ? "image/png" : "application/octet-stream"),
    );
    fileInfoTreeMap[name] = {
      type: "file",
      size: blob.size,
      hash: payload.hash || blob.sha256,
    };
  }

  return {
    type: isImage ? PasteType.IMAGE : PasteType.FILE,
    identifiers:
      identifiers.length > 0
        ? identifiers
        : [isImage ? "image/png" : "application/octet-stream"],
    hash: payload.hash,
    size: payload.size,
    count: Math.max(1, relativePathList.length),
    relativePathList:
      relativePathList.length > 0
        ? relativePathList
        : [isImage ? "image.png" : "file"],
    fileInfoTreeMap,
  };
}

function toPendingCloudBlobs(
  descriptors: readonly CloudBlobDescriptor[],
): PasteCloudBlobMeta[] {
  return descriptors.map((b) => ({
    idx: b.idx,
    fileName: b.fileName,
    ...(b.relativePath !== undefined ? { relativePath: b.relativePath } : {}),
    size: b.size,
    sha256: b.sha256,
    ...(b.mimeType !== undefined ? { mimeType: b.mimeType } : {}),
    kind: b.kind,
    chunkSize: b.chunkSize,
    status: "pending",
  }));
}

export class CloudListener {
  private readonly session: CloudSession;
  private readonly syncClient: CloudSyncClient;
  private readonly r2Client: CloudR2TransferClient;
  private readonly getAppInstanceId: () => Promise<string>;
  private readonly config: CloudListenerConfig;
  private readonly clockMs: () => number;
  private readonly shouldAutoWriteClipboard: () => Promise<boolean>;
  private readonly writeRemoteToClipboard?: (paste: PasteData) => Promise<void>;
  private readonly shouldAutoDownloadOriginalImage: () => Promise<boolean>;
  private readonly onAutoDownloadOriginalImage?: (pasteUuid: string) => void;
  private readonly onRemoteItemExamined?: (
    item: CloudItem,
    payload: CloudItemPayloadV1,
  ) => void | Promise<void>;
  private readonly onPasteUpdated?: () => void;
  private readonly onPasteDeleted?: (pasteId: number) => void;

  private drainQueue: Promise<unknown> = Promise.resolve();
  private activeGeneration = 0;
  private lastPruneAtMs = 0;

  constructor(options: CloudListenerOptions) {
    this.session = options.session;
    this.syncClient = options.syncClient;
    this.r2Client = options.r2Client;
    this.getAppInstanceId = options.getAppInstanceId;
    this.config = { ...DEFAULT_CLOUD_LISTENER_CONFIG, ...options.config };
    this.clockMs = options.clockMs ?? Date.now;
    this.shouldAutoWriteClipboard =
      options.shouldAutoWriteClipboard ?? (async () => false);
    this.writeRemoteToClipboard = options.writeRemoteToClipboard;
    this.shouldAutoDownloadOriginalImage =
      options.shouldAutoDownloadOriginalImage ?? (async () => false);
    this.onAutoDownloadOriginalImage = options.onAutoDownloadOriginalImage;
    this.onRemoteItemExamined = options.onRemoteItemExamined;
    this.onPasteUpdated = options.onPasteUpdated;
    this.onPasteDeleted = options.onPasteDeleted;
  }

  /** Cancels any queued or in-flight catch-up loops (e.g. on sign-out or account switch). */
  stop(): void {
    this.activeGeneration += 1;
  }

  /**
   * Executes one serialized `GET /v1/items?after=lastSeq&limit=100` paginated catch-up pass.
   * Safe to invoke concurrently from WS `seq` events, reconnects, and `chrome.alarms` watchdogs.
   */
  catchUpOnce(livePush: boolean, accountIdOverride?: string): Promise<CatchUpResult> {
    const expectedGeneration = this.activeGeneration;
    const task = this.drainQueue.then(
      () => this.catchUpSerialized(livePush, expectedGeneration, accountIdOverride),
      () => this.catchUpSerialized(livePush, expectedGeneration, accountIdOverride),
    );
    this.drainQueue = task.then(
      () => undefined,
      () => undefined,
    );
    return task;
  }

  private async isSessionStillMatching(
    accountId: string,
    expectedGeneration: number,
  ): Promise<boolean> {
    if (this.activeGeneration !== expectedGeneration) return false;
    const snap = await this.session.getSnapshot();
    if (this.activeGeneration !== expectedGeneration) return false;
    return (
      snap.accountId === accountId &&
      (snap.status === "Ready" || snap.status === "SignedInNoPlan")
    );
  }

  private async catchUpSerialized(
    livePush: boolean,
    expectedGeneration: number,
    accountIdOverride?: string,
  ): Promise<CatchUpResult> {
    if (this.activeGeneration !== expectedGeneration) {
      return {
        examined: 0,
        lastSeq: 0,
        status: "stopped",
        retryAfterSeconds: null,
      };
    }

    const snapshot = await this.session.getSnapshot();
    const activeAccountId = snapshot.accountId;
    if (
      !activeAccountId ||
      (accountIdOverride !== undefined && accountIdOverride !== activeAccountId) ||
      (snapshot.status !== "Ready" && snapshot.status !== "SignedInNoPlan")
    ) {
      return {
        examined: 0,
        lastSeq: 0,
        status: "stopped",
        retryAfterSeconds: null,
      };
    }
    const accountId = activeAccountId;
    const selfDeviceId = snapshot.deviceId ?? "";

    await this.maybePruneTombstones();
    if (!(await this.isSessionStillMatching(accountId, expectedGeneration))) {
      return {
        examined: 0,
        lastSeq: 0,
        status: "stopped",
        retryAfterSeconds: null,
      };
    }

    const selfAppInstanceId = (await this.getAppInstanceId()).trim();
    const existingState = await CloudSyncStore.getSyncState(accountId);
    let currentAfter = existingState?.lastSeq ?? 0;
    const initialBootstrap = !existingState || existingState.lastSyncAt <= 0;

    let totalExamined = 0;
    const maxPages = Math.max(1, this.config.maxPagesPerDrain);
    let latestClipboardCandidate: PasteData | null = null;

    for (let pageIdx = 0; pageIdx < maxPages; pageIdx++) {
      if (!(await this.isSessionStillMatching(accountId, expectedGeneration))) {
        return {
          examined: totalExamined,
          lastSeq: currentAfter,
          status: "stopped",
          retryAfterSeconds: null,
        };
      }

      const pageRes = await this.syncClient.listItems(
        currentAfter,
        this.config.pageLimit,
      );
      if (!(await this.isSessionStillMatching(accountId, expectedGeneration))) {
        return {
          examined: totalExamined,
          lastSeq: currentAfter,
          status: "stopped",
          retryAfterSeconds: null,
        };
      }
      if (!pageRes.ok) {
        if (pageRes.kind === "signed_out") {
          return {
            examined: totalExamined,
            lastSeq: currentAfter,
            status: "stopped",
            retryAfterSeconds: null,
          };
        }
        if (pageRes.kind === "clock_skew") {
          return {
            examined: totalExamined,
            lastSeq: currentAfter,
            status: "retryable_failure",
            retryAfterSeconds: null,
          };
        }
        return {
          examined: totalExamined,
          lastSeq: currentAfter,
          status: isRetryableCloudFailure(pageRes.failure)
            ? "retryable_failure"
            : "stopped",
          retryAfterSeconds: pageRes.failure.retryAfterSeconds,
        };
      }

      const page = pageRes.value;
      const sorted = [...page.items].sort((a, b) => a.seq - b.seq);

      if (sorted.length === 0) {
        if (!(await this.isSessionStillMatching(accountId, expectedGeneration))) {
          return {
            examined: totalExamined,
            lastSeq: currentAfter,
            status: "stopped",
            retryAfterSeconds: null,
          };
        }
        const nextSeq = Math.max(currentAfter, page.nextAfter);
        await CloudSyncStore.advanceLastSeq(accountId, nextSeq, this.clockMs());
        const prevAfter = currentAfter;
        currentAfter = nextSeq;
        if (!page.hasMore) {
          if (await this.isSessionStillMatching(accountId, expectedGeneration)) {
            await this.maybeWriteLatestClipboard(
              latestClipboardCandidate,
              livePush && !initialBootstrap,
            );
          }
          return {
            examined: totalExamined,
            lastSeq: currentAfter,
            status: "completed",
            retryAfterSeconds: null,
          };
        }
        if (page.nextAfter <= prevAfter) {
          return {
            examined: totalExamined,
            lastSeq: currentAfter,
            status: "retryable_failure",
            retryAfterSeconds: null,
          };
        }
        if (pageIdx + 1 === maxPages) {
          return {
            examined: totalExamined,
            lastSeq: currentAfter,
            status: "more_pages",
            retryAfterSeconds: null,
          };
        }
        continue;
      }

      for (const item of sorted) {
        if (!(await this.isSessionStillMatching(accountId, expectedGeneration))) {
          return {
            examined: totalExamined,
            lastSeq: currentAfter,
            status: "stopped",
            retryAfterSeconds: null,
          };
        }
        const outcome = await this.processItem(
          accountId,
          selfDeviceId,
          selfAppInstanceId,
          expectedGeneration,
          item,
        );
        if (outcome.kind === "stopped") {
          return {
            examined: totalExamined,
            lastSeq: currentAfter,
            status: "stopped",
            retryAfterSeconds: null,
          };
        }
        if (outcome.kind === "retry_later") {
          return {
            examined: totalExamined,
            lastSeq: currentAfter,
            status: "retryable_failure",
            retryAfterSeconds: outcome.retryAfterSeconds,
          };
        }

        totalExamined += 1;
        if (item.seq > currentAfter) {
          currentAfter = item.seq;
        }
        if (outcome.clipboardCandidate) {
          latestClipboardCandidate = outcome.clipboardCandidate;
        }
      }

      if (!(await this.isSessionStillMatching(accountId, expectedGeneration))) {
        return {
          examined: totalExamined,
          lastSeq: currentAfter,
          status: "stopped",
          retryAfterSeconds: null,
        };
      }

      if (page.nextAfter > currentAfter) {
        await CloudSyncStore.advanceLastSeq(
          accountId,
          page.nextAfter,
          this.clockMs(),
        );
        currentAfter = page.nextAfter;
      }

      if (!page.hasMore) {
        if (await this.isSessionStillMatching(accountId, expectedGeneration)) {
          await this.maybeWriteLatestClipboard(
            latestClipboardCandidate,
            livePush && !initialBootstrap,
          );
        }
        return {
          examined: totalExamined,
          lastSeq: currentAfter,
          status: "completed",
          retryAfterSeconds: null,
        };
      }
      if (pageIdx + 1 === maxPages) {
        return {
          examined: totalExamined,
          lastSeq: currentAfter,
          status: "more_pages",
          retryAfterSeconds: null,
        };
      }
    }

    if (await this.isSessionStillMatching(accountId, expectedGeneration)) {
      await this.maybeWriteLatestClipboard(
        latestClipboardCandidate,
        livePush && !initialBootstrap,
      );
    }
    return {
      examined: totalExamined,
      lastSeq: currentAfter,
      status: "completed",
      retryAfterSeconds: null,
    };
  }

  private async maybePruneTombstones(): Promise<void> {
    const now = this.clockMs();
    if (
      this.lastPruneAtMs > 0 &&
      now - this.lastPruneAtMs < this.config.tombstonePruneIntervalMs
    ) {
      return;
    }
    this.lastPruneAtMs = now;
    const cutoff = Math.max(0, now - this.config.tombstoneRetentionMs);
    await CloudSyncStore.pruneExpiredTombstones(cutoff).catch(() => {});
  }

  private async maybeWriteLatestClipboard(
    candidate: PasteData | null,
    isLiveDelivery: boolean,
  ): Promise<void> {
    if (!candidate || !isLiveDelivery || !this.writeRemoteToClipboard) {
      return;
    }
    const enabled = await this.shouldAutoWriteClipboard().catch(() => false);
    if (!enabled) return;
    try {
      await this.writeRemoteToClipboard(candidate);
    } catch (err) {
      console.warn("[CloudListener] Failed to auto-write remote paste to clipboard:", err);
    }
  }

  private async processItem(
    accountId: string,
    selfDeviceId: string,
    selfAppInstanceId: string,
    expectedGeneration: number,
    item: CloudItem,
  ): Promise<ItemProcessOutcome> {
    if (!(await this.isSessionStillMatching(accountId, expectedGeneration))) {
      return { kind: "stopped" };
    }
    const now = this.clockMs();

    // ─── L0: Remote Tombstone (atomic persist + local delete + lastSeq advance) ─
    if (item.deleted) {
      const applied = await CloudSyncStore.applyRemoteTombstoneAndAdvanceSeq(
        accountId,
        item.itemId,
        item.seq,
        now,
      );
      if (applied.candidateBlobHashes.length > 0) {
        const unreferenced = await PasteStore.filterUnreferencedBlobHashes(
          applied.candidateBlobHashes,
        );
        for (const h of unreferenced) {
          await BlobStore.deleteForPaste(h);
        }
      }
      if (applied.deletedLocalPasteId !== null) {
        this.onPasteDeleted?.(applied.deletedLocalPasteId);
      }
      return { kind: "advanced" };
    }

    // ─── L1: Local Echo & Local Tombstone Interception ─────────────────────────
    if (
      (selfDeviceId.length > 0 && item.originDeviceId === selfDeviceId) ||
      (selfAppInstanceId.length > 0 &&
        item.originAppInstanceId === selfAppInstanceId)
    ) {
      await CloudSyncStore.advanceLastSeq(accountId, item.seq, now);
      return { kind: "advanced" };
    }

    if (await CloudSyncStore.hasTombstone(accountId, item.itemId)) {
      await CloudSyncStore.advanceLastSeq(accountId, item.seq, now);
      return { kind: "advanced" };
    }

    const rawInlineB64 = item.inlineCipher?.trim() ?? "";
    if (!rawInlineB64) {
      console.warn(
        `[CloudListener] Skipping non-deleted item without inlineCipher (itemId=${item.itemId})`,
      );
      await CloudSyncStore.advanceLastSeq(accountId, item.seq, now);
      return { kind: "advanced" };
    }

    // ─── L1.5: Decrypt inlineCipher & Verify CloudTargetScope ──────────────────
    const cipherBytes = decodeStrictBase64(rawInlineB64);
    if (!cipherBytes) {
      console.warn(
        `[CloudListener] Skipping malformed base64 inlineCipher (itemId=${item.itemId})`,
      );
      await CloudSyncStore.advanceLastSeq(accountId, item.seq, now);
      return { kind: "advanced" };
    }

    const keyRes = await this.session.getContentKey(item.keyId || undefined);
    if (!(await this.isSessionStillMatching(accountId, expectedGeneration))) {
      return { kind: "stopped" };
    }
    if (!keyRes.ok) {
      if (keyRes.kind === "signed_out") return { kind: "stopped" };
      if (keyRes.kind === "clock_skew") {
        return { kind: "retry_later", retryAfterSeconds: null };
      }
      if (
        keyRes.failure.code === CloudFailureCode.CONTENT_KEY_ID_MISMATCH ||
        !isRetryableCloudFailure(keyRes.failure)
      ) {
        console.warn(
          `[CloudListener] Skipping item due to non-retryable key error (${keyRes.failure.code ?? "unknown"})`,
        );
        await CloudSyncStore.advanceLastSeq(accountId, item.seq, now);
        return { kind: "advanced" };
      }
      return {
        kind: "retry_later",
        retryAfterSeconds: keyRes.failure.retryAfterSeconds,
      };
    }

    let payload: CloudItemPayloadV1;
    try {
      payload = await decryptPayloadV1(
        keyRes.value.keyBytes,
        accountId,
        item.itemId,
        cipherBytes,
      );
    } catch (err) {
      console.warn(
        `[CloudListener] Skipping item with undecryptable/invalid payload (itemId=${item.itemId}):`,
        err instanceof Error ? err.message : String(err),
      );
      await CloudSyncStore.advanceLastSeq(accountId, item.seq, now);
      return { kind: "advanced" };
    }

    // Canonical AAD identity check: payload.pasteUuid MUST equal item.itemId.
    if (payload.pasteUuid !== item.itemId) {
      console.warn(
        `[CloudListener] Rejecting mismatched pasteUuid=${payload.pasteUuid} vs itemId=${item.itemId}`,
      );
      await CloudSyncStore.advanceLastSeq(accountId, item.seq, now);
      return { kind: "advanced" };
    }

    if (
      !matchesPayloadTarget(
        payload,
        selfAppInstanceId,
        EXTENSION_CLOUD_PLATFORM,
      )
    ) {
      await CloudSyncStore.advanceLastSeq(accountId, item.seq, now);
      return { kind: "advanced" };
    }

    await this.onRemoteItemExamined?.(item, payload);
    if (!(await this.isSessionStillMatching(accountId, expectedGeneration))) {
      return { kind: "stopped" };
    }

    const originAppInstanceId =
      item.originAppInstanceId?.trim() ||
      item.originDeviceId.trim() ||
      "cloud-unknown";

    // ─── L2: Exact pasteUuid Dedup / In-Place Update ───────────────────────────
    const existingByUuid = await PasteStore.getByUuid(payload.pasteUuid);
    if (existingByUuid && existingByUuid._id !== undefined) {
      const incomingRev = getEffectiveContentRevision(payload);
      const existingRev = existingByUuid.contentRevision ?? 0;
      const isInlineUpdate =
        payload.blobs.length === 0 &&
        payload.appearItem !== undefined &&
        existingByUuid.remote === true &&
        (payload.hash !== existingByUuid.hash ||
          payload.pasteType !== existingByUuid.pasteType ||
          incomingRev > existingRev ||
          htmlBackgroundColor(payload.appearItem) !==
            htmlBackgroundColor(existingByUuid.pasteAppearItem));

      if (isInlineUpdate && payload.appearItem) {
        const updated = await PasteStore.updateById(existingByUuid._id, {
          pasteAppearItem: payload.appearItem,
          pasteCollection: payload.collection,
          pasteType: payload.pasteType,
          source: payload.source ?? existingByUuid.source,
          size: payload.size,
          hash: payload.hash,
          cloudSeq: item.seq,
          contentRevision: Math.max(incomingRev, existingRev),
          receivedAt: now,
        });
        await CloudSyncStore.advanceLastSeq(accountId, item.seq, now);
        this.onPasteUpdated?.();
        return {
          kind: "advanced",
          ...(updated ? { clipboardCandidate: updated } : {}),
        };
      }

      if ((existingByUuid.cloudSeq ?? 0) < item.seq) {
        await PasteStore.updateById(existingByUuid._id, {
          cloudSeq: item.seq,
          originDeviceId: item.originDeviceId || existingByUuid.originDeviceId,
        });
      }
      await CloudSyncStore.advanceLastSeq(accountId, item.seq, now);
      return { kind: "advanced" };
    }

    // ─── L3: 24h Hash Dedup Fallback ───────────────────────────────────────────
    if (payload.hash) {
      const minReceivedAt = Math.max(0, now - this.config.hashDedupWindowMs);
      const recentDup = await PasteStore.findRecentByHashAndType({
        hash: payload.hash,
        pasteType: payload.pasteType,
        minReceivedAt,
        originAppInstanceId: item.originAppInstanceId,
        originDeviceId: item.originDeviceId || undefined,
      });
      if (recentDup && recentDup._id !== undefined) {
        const patch: Partial<PasteData> = {
          cloudSeq: Math.max(recentDup.cloudSeq ?? 0, item.seq),
          originDeviceId: item.originDeviceId || recentDup.originDeviceId,
          originAppInstanceId,
          cloudAccountId: accountId,
          cloudKeyId: item.keyId,
        };
        // Backfill canonical pasteUuid on legacy/migrated rows that were never cloud-bound
        // so future L0 remote tombstones and L2 updates match them cleanly.
        if (recentDup.cloudSeq === undefined) {
          patch.pasteUuid = payload.pasteUuid;
        }
        await PasteStore.updateById(recentDup._id, patch).catch(() => {});
        await CloudSyncStore.advanceLastSeq(accountId, item.seq, now);
        return { kind: "advanced" };
      }
    }

    // ─── L4: Ingest (Inline / Large Payload Blob / Image Thumbnail / File) ─────
    const isLargePayloadBlob =
      payload.blobs.length === 1 && payload.blobs[0].kind === "payload";

    if (isLargePayloadBlob) {
      return this.ingestLargePayloadItem(
        accountId,
        expectedGeneration,
        item,
        payload,
        keyRes.value.keyBytes,
        originAppInstanceId,
        now,
      );
    }

    if (payload.blobs.length > 0 || !payload.appearItem) {
      return this.ingestBlobBackedMediaItem(
        accountId,
        expectedGeneration,
        item,
        payload,
        originAppInstanceId,
        now,
      );
    }

    if (!(await this.isSessionStillMatching(accountId, expectedGeneration))) {
      return { kind: "stopped" };
    }

    const pasteData: PasteData = {
      id: now,
      appInstanceId: originAppInstanceId,
      originDeviceId: item.originDeviceId,
      originAppInstanceId,
      pasteUuid: payload.pasteUuid,
      cloudSeq: item.seq,
      remote: true,
      cloudAccountId: accountId,
      cloudKeyId: item.keyId,
      contentRevision: getEffectiveContentRevision(payload),
      favorite: false,
      pasteAppearItem: payload.appearItem,
      pasteCollection: payload.collection,
      pasteType: payload.pasteType,
      source: payload.source ?? null,
      size: payload.size,
      hash: payload.hash,
      pasteState: PasteState.LOADED,
      receivedAt: now,
    };

    const stored = await this.persistNewRemotePaste(pasteData);
    await CloudSyncStore.advanceLastSeq(accountId, item.seq, now);
    if (stored) {
      this.onPasteUpdated?.();
      return { kind: "advanced", clipboardCandidate: stored };
    }
    return { kind: "advanced" };
  }

  private async ingestLargePayloadItem(
    accountId: string,
    expectedGeneration: number,
    item: CloudItem,
    payload: CloudItemPayloadV1,
    keyBytes: Uint8Array,
    originAppInstanceId: string,
    now: number,
  ): Promise<ItemProcessOutcome> {
    const desc = payload.blobs[0];
    const dlRes = await this.syncClient.getItemDownloads(item.itemId);
    if (!(await this.isSessionStillMatching(accountId, expectedGeneration))) {
      return { kind: "stopped" };
    }
    if (!dlRes.ok) {
      if (dlRes.kind === "signed_out") return { kind: "stopped" };
      if (dlRes.kind === "clock_skew") {
        return { kind: "retry_later", retryAfterSeconds: null };
      }
      if (isItemDeletedFailure(dlRes.failure)) {
        await CloudSyncStore.applyRemoteTombstoneAndAdvanceSeq(
          accountId,
          item.itemId,
          item.seq,
          now,
        );
        return { kind: "advanced" };
      }
      if (isRetryableCloudFailure(dlRes.failure)) {
        return {
          kind: "retry_later",
          retryAfterSeconds: dlRes.failure.retryAfterSeconds,
        };
      }
      await CloudSyncStore.advanceLastSeq(accountId, item.seq, now);
      return { kind: "advanced" };
    }

    const target = dlRes.value.blobs.find((b) => b.idx === desc.idx);
    if (!target) {
      await CloudSyncStore.advanceLastSeq(accountId, item.seq, now);
      return { kind: "advanced" };
    }

    let r2Res = await this.r2Client.downloadDecryptedBlob({
      target,
      key: keyBytes,
      accountId,
      itemId: item.itemId,
      blobIdx: desc.idx,
      expectedPlaintextSize: desc.size,
      expectedPlaintextSha256: desc.sha256,
    });
    if (
      !r2Res.ok &&
      r2Res.kind === "failed" &&
      r2Res.failure.code === CloudFailureCode.PRESIGNED_EXPIRED
    ) {
      if (!(await this.isSessionStillMatching(accountId, expectedGeneration))) {
        return { kind: "stopped" };
      }
      const refreshedDl = await this.syncClient.getItemDownloads(item.itemId);
      const refreshedTarget = refreshedDl.ok
        ? refreshedDl.value.blobs.find((b) => b.idx === desc.idx)
        : undefined;
      if (refreshedTarget) {
        r2Res = await this.r2Client.downloadDecryptedBlob({
          target: refreshedTarget,
          key: keyBytes,
          accountId,
          itemId: item.itemId,
          blobIdx: desc.idx,
          expectedPlaintextSize: desc.size,
          expectedPlaintextSha256: desc.sha256,
        });
      }
    }
    if (!(await this.isSessionStillMatching(accountId, expectedGeneration))) {
      return { kind: "stopped" };
    }
    if (!r2Res.ok) {
      if (r2Res.kind === "signed_out") return { kind: "stopped" };
      if (r2Res.kind === "clock_skew") {
        return { kind: "retry_later", retryAfterSeconds: null };
      }
      if (
        isRetryableCloudFailure(r2Res.failure) ||
        r2Res.failure.code === CloudFailureCode.PRESIGNED_EXPIRED
      ) {
        return {
          kind: "retry_later",
          retryAfterSeconds: r2Res.failure.retryAfterSeconds,
        };
      }
      console.warn(
        `[CloudListener] Dropping corrupt large payload blob (itemId=${item.itemId}): ${r2Res.failure.message ?? r2Res.failure.code}`,
      );
      await CloudSyncStore.advanceLastSeq(accountId, item.seq, now);
      return { kind: "advanced" };
    }

    let body;
    try {
      const jsonText = utf8DecodeStrict(r2Res.value.bytes);
      body = decodeCloudLargePayloadBodyV1(jsonText);
    } catch (err) {
      console.warn(
        `[CloudListener] Dropping invalid CloudLargePayloadBodyV1 (itemId=${item.itemId}):`,
        err instanceof Error ? err.message : String(err),
      );
      await CloudSyncStore.advanceLastSeq(accountId, item.seq, now);
      return { kind: "advanced" };
    }

    const pasteData: PasteData = {
      id: now,
      appInstanceId: originAppInstanceId,
      originDeviceId: item.originDeviceId,
      originAppInstanceId,
      pasteUuid: payload.pasteUuid,
      cloudSeq: item.seq,
      remote: true,
      cloudAccountId: accountId,
      cloudKeyId: item.keyId,
      contentRevision: getEffectiveContentRevision(payload),
      cloudBlobs: [{ ...desc, status: "downloaded" }],
      favorite: false,
      pasteAppearItem: body.appearItem,
      pasteCollection: body.collection,
      pasteType: payload.pasteType,
      source: payload.source ?? null,
      size: payload.size,
      hash: payload.hash,
      pasteState: PasteState.LOADED,
      receivedAt: now,
    };

    const stored = await this.persistNewRemotePaste(pasteData);
    await CloudSyncStore.advanceLastSeq(accountId, item.seq, now);
    if (stored) {
      this.onPasteUpdated?.();
      return { kind: "advanced", clipboardCandidate: stored };
    }
    return { kind: "advanced" };
  }

  private async ingestBlobBackedMediaItem(
    accountId: string,
    expectedGeneration: number,
    item: CloudItem,
    payload: CloudItemPayloadV1,
    originAppInstanceId: string,
    now: number,
  ): Promise<ItemProcessOutcome> {
    if (!(await this.isSessionStillMatching(accountId, expectedGeneration))) {
      return { kind: "stopped" };
    }
    const isImage =
      payload.pasteType === PasteTypeInt.IMAGE ||
      payload.blobs.some((b) => b.kind === "image");

    let thumbnailDataUrl: string | undefined;
    if (isImage && payload.thumbnailBase64) {
      const thumbBytes = decodeStrictBase64(payload.thumbnailBase64.trim());
      if (
        thumbBytes &&
        thumbBytes.byteLength > 0 &&
        thumbBytes.byteLength <= MAX_THUMBNAIL_BYTES
      ) {
        thumbnailDataUrl = thumbnailBytesToDataUrl(thumbBytes);
      }
    }

    const appearItem: PasteItem =
      payload.appearItem ?? buildSynthesizedMediaAppearItem(payload, isImage);

    const pasteData: PasteData = {
      id: now,
      appInstanceId: originAppInstanceId,
      originDeviceId: item.originDeviceId,
      originAppInstanceId,
      pasteUuid: payload.pasteUuid,
      cloudSeq: item.seq,
      remote: true,
      cloudAccountId: accountId,
      cloudKeyId: item.keyId,
      ...(thumbnailDataUrl ? { thumbnailDataUrl } : {}),
      cloudBlobs: toPendingCloudBlobs(payload.blobs),
      favorite: false,
      pasteAppearItem: appearItem,
      pasteCollection: payload.collection,
      pasteType: payload.pasteType,
      source: payload.source ?? null,
      size: payload.size,
      hash: payload.hash,
      pasteState: PasteState.LOADED,
      receivedAt: now,
    };

    const stored = await this.persistNewRemotePaste(pasteData);
    await CloudSyncStore.advanceLastSeq(accountId, item.seq, now);
    if (stored) {
      this.onPasteUpdated?.();
      if (
        isImage &&
        this.onAutoDownloadOriginalImage &&
        (await this.shouldAutoDownloadOriginalImage().catch(() => false))
      ) {
        this.onAutoDownloadOriginalImage(payload.pasteUuid);
      }
    }
    return { kind: "advanced" };
  }

  private async persistNewRemotePaste(
    pasteData: PasteData,
  ): Promise<PasteData | null> {
    const newId = await PasteStore.createPasteData(pasteData);
    if (newId === null) return null;

    const deletedCandidates = pasteData.hash
      ? await PasteStore.markDeleteSameHash(newId, pasteData.hash)
      : [];
    const evictedCandidates = await PasteStore.evictOverLimit();
    const unreferenced = await PasteStore.filterUnreferencedBlobHashes([
      ...deletedCandidates,
      ...evictedCandidates,
    ]);
    for (const h of unreferenced) {
      await BlobStore.deleteForPaste(h);
    }

    return { ...pasteData, _id: newId };
  }
}
