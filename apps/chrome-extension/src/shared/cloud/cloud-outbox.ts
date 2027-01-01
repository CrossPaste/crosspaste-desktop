/**
 * Pure-cloud outbound synchronization queue (`CloudOutbox`) for the Chrome extension.
 *
 * Responsibilities:
 * - Enqueues ONLY locally captured items (`remote !== true`, not paused by desktop conflict
 *   protection, and holding an active Cloud entitlement) with canonical RFC 9562 UUID v7.
 * - Text / URL / HTML / RTF / Color: inline `PUT /v1/items/{itemId}` when encrypted manifest
 *   `<= 64 KiB`; overflows `> 64 KiB` (up to 2 MiB) into `blob 0` (`CloudBlobKind = "payload"`)
 *   streamed to R2 via `CloudEnvelope` v2.
 * - Image (`<= 25 MiB`) & File (`<= 100 MiB`): encodes `<= 480px`, `<= 40 KiB` WebP/JPEG inline
 *   thumbnail via `OffscreenCanvas` for images, uploads 4 MiB chunked AEAD blobs directly to R2
 *   via presigned `PUT` URLs, and commits via `POST /v1/items/{itemId}/complete`.
 * - Persists byte-exact `uploadSnapshot` before the first `PUT` so retries across network drops
 *   or MV3 Service Worker restarts satisfy `crosspaste-cloud`'s idempotent `putMatchesExisting`.
 * - Explicit user delete: atomically persists local tombstone first, then drains `DELETE /v1/items/{itemId}`.
 * - Handles `402 subscription_required`, `413 quota_exceeded` / `item_too_large`, `409 item_deleted`,
 *   `409 missing[]`, `403 presigned_expired`, and exponential retry backoff.
 */

import type { PasteData } from "@/shared/models/paste-data";
import {
  PasteType,
  PasteTypeInt,
  type FilesPasteItem,
  type ImagesPasteItem,
} from "@/shared/models/paste-item";
import {
  CLOUD_MAX_FILE_BYTES,
  getCloudMaxBytesForPasteType,
} from "@/shared/paste/limits";
import { BlobStore } from "@/shared/storage/blob-store";
import {
  CloudSyncStore,
  type CloudOutboxEntry,
  type PersistedUploadBlobRef,
  type PersistedUploadSnapshot,
} from "@/shared/storage/cloud-sync-store";
import { PasteStore } from "@/shared/storage/paste-store";
import {
  computeEncryptedBlobSize,
  encryptPayloadV1,
} from "./cloud-envelope";
import type { CloudSession } from "./cloud-session";
import {
  base64Decode,
  base64Encode,
  sha256Hex,
  utf8Encode,
} from "./encoding";
import {
  DEFAULT_CHUNK_SIZE_BYTES,
  MAX_INLINE_CIPHER_BYTES,
  MAX_THUMBNAIL_BYTES,
  PAYLOAD_SCHEMA_VERSION,
} from "./envelope-types";
import {
  encodeCloudLargePayloadBodyV1,
  type CloudBlobDescriptor,
  type CloudItemPayloadV1,
} from "./payload";
import type { CloudR2TransferClient } from "./r2-transfer";
import type { CloudSyncClient } from "./sync-client";
import { CLOUD_TARGET_SCOPE_ALL } from "./target-scope";
import {
  DEFAULT_THUMBNAIL_MAX_DIMENSION,
  OffscreenCanvasThumbnailEncoder,
  type CloudThumbnailEncoder,
} from "./thumbnail";
import {
  CloudFailureCode,
  hasCloudEntitlement,
  isItemDeletedFailure,
  isItemTooLargeFailure,
  isQuotaExceededFailure,
  isRetryableCloudFailure,
  isSubscriptionRequiredFailure,
  pasteTypeIntToCloudItemKind,
  type CloudContentKey,
  type CloudFailure,
  type CloudItemKind,
  type CloudSessionSnapshot,
  type CloudSyncNotice,
  type CloudUploadTarget,
} from "./types";
import { generateUuidV7, isValidCloudItemId } from "./uuidv7";

export interface CloudOutboxConfig {
  readonly initialBackoffMs: number;
  readonly maxBackoffMs: number;
  readonly backoffMultiplier: number;
  readonly maxRetryAttempts: number;
  readonly batchSize: number;
  readonly maxRetryAfterMs: number;
  readonly maxBlobRetryAttempts: number;
}

export const DEFAULT_CLOUD_OUTBOX_CONFIG: CloudOutboxConfig = Object.freeze({
  initialBackoffMs: 1_000,
  maxBackoffMs: 300_000,
  backoffMultiplier: 2.0,
  maxRetryAttempts: 12,
  batchSize: 20,
  maxRetryAfterMs: 300_000,
  maxBlobRetryAttempts: 3,
});

export interface CloudOutboxOptions {
  readonly session: CloudSession;
  readonly syncClient: CloudSyncClient;
  readonly r2Client: CloudR2TransferClient;
  readonly thumbnailEncoder?: CloudThumbnailEncoder;
  readonly config?: Partial<CloudOutboxConfig>;
  readonly clockMs?: () => number;
  readonly isUploadPaused?: () => boolean | Promise<boolean>;
  readonly isCloudSyncEnabled?: () => Promise<boolean>;
  readonly getAutoUploadMaxBytes?: () => Promise<number>;
  readonly onNotice?: (notice: CloudSyncNotice) => void;
  readonly onPasteMutated?: () => void;
  readonly onPasteDeleted?: (pasteId: number) => void;
}

type PrepareOutcome =
  | { readonly kind: "ready"; readonly snapshot: PersistedUploadSnapshot }
  | {
      readonly kind: "drop";
      readonly reason: string;
      readonly notice?: CloudSyncNotice;
    }
  | {
      readonly kind: "terminal_error";
      readonly errorCode: string;
      readonly errorMessage: string;
      readonly notice?: CloudSyncNotice;
    };

function dataUrlToBytes(dataUrl: string): Uint8Array<ArrayBuffer> {
  const commaIdx = dataUrl.indexOf(",");
  const b64 = commaIdx >= 0 ? dataUrl.slice(commaIdx + 1) : dataUrl;
  return base64Decode(b64);
}

function dataUrlMimeType(dataUrl: string): string {
  const match = /^data:([^;,]+)[;,]/.exec(dataUrl);
  return match?.[1] || "image/png";
}

function guessMimeFromFileName(fileName: string, fallback: string): string {
  const ext = fileName.split(".").pop()?.toLowerCase();
  switch (ext) {
    case "png":
      return "image/png";
    case "jpg":
    case "jpeg":
      return "image/jpeg";
    case "webp":
      return "image/webp";
    case "gif":
      return "image/gif";
    case "svg":
      return "image/svg+xml";
    case "pdf":
      return "application/pdf";
    case "txt":
      return "text/plain";
    case "json":
      return "application/json";
    case "zip":
      return "application/zip";
    default:
      return fallback;
  }
}

export class CloudOutbox {
  private readonly session: CloudSession;
  private readonly syncClient: CloudSyncClient;
  private readonly r2Client: CloudR2TransferClient;
  private readonly thumbnailEncoder: CloudThumbnailEncoder;
  private readonly config: CloudOutboxConfig;
  private readonly clockMs: () => number;
  private readonly isUploadPaused: () => boolean | Promise<boolean>;
  private readonly isCloudSyncEnabled: () => Promise<boolean>;
  private readonly getAutoUploadMaxBytes?: () => Promise<number>;
  private readonly onNotice?: (notice: CloudSyncNotice) => void;
  private readonly onPasteMutated?: () => void;
  private readonly onPasteDeleted?: (pasteId: number) => void;

  private activeDrain: Promise<number> | null = null;
  private rerunRequested = false;
  private rerunAccountId: string | undefined = undefined;
  private runGeneration = 0;
  private retryTimer: ReturnType<typeof setTimeout> | null = null;
  private resetInFlightDoneForAccount: string | null = null;

  constructor(options: CloudOutboxOptions) {
    this.session = options.session;
    this.syncClient = options.syncClient;
    this.r2Client = options.r2Client;
    this.thumbnailEncoder =
      options.thumbnailEncoder ?? new OffscreenCanvasThumbnailEncoder();
    this.config = { ...DEFAULT_CLOUD_OUTBOX_CONFIG, ...options.config };
    this.clockMs = options.clockMs ?? Date.now;
    this.isUploadPaused = options.isUploadPaused ?? (() => false);
    this.isCloudSyncEnabled =
      options.isCloudSyncEnabled ?? (async () => true);
    this.getAutoUploadMaxBytes = options.getAutoUploadMaxBytes;
    this.onNotice = options.onNotice;
    this.onPasteMutated = options.onPasteMutated;
    this.onPasteDeleted = options.onPasteDeleted;
  }

  /**
   * Cancels any active drain loop and scheduled in-memory retry timer
   * (IDB outbox rows remain intact).
   */
  stop(): void {
    this.runGeneration += 1;
    this.rerunRequested = false;
    this.rerunAccountId = undefined;
    if (this.retryTimer !== null) {
      clearTimeout(this.retryTimer);
      this.retryTimer = null;
    }
    this.resetInFlightDoneForAccount = null;
  }

  /**
   * Enqueues a newly captured local paste for cloud upload.
   * Rejects remote items, desktop-paused captures, disabled cloud sync, account
   * switches since capture (`expectedAccountId`), or unentitled accounts.
   */
  async enqueueLocalPaste(
    paste: PasteData,
    options?: { readonly expectedAccountId?: string | null },
  ): Promise<CloudOutboxEntry | null> {
    if (paste.remote === true) {
      return null;
    }
    if (options?.expectedAccountId === null) {
      return null;
    }
    if (await this.isUploadPaused()) {
      return null;
    }
    if (!(await this.isCloudSyncEnabled())) {
      return null;
    }

    const snapshot = await this.session.getSnapshot();
    if (
      snapshot.status !== "Ready" ||
      !snapshot.accountId ||
      !hasCloudEntitlement(snapshot.entitlement.plan)
    ) {
      return null;
    }
    if (
      options?.expectedAccountId !== undefined &&
      snapshot.accountId !== options.expectedAccountId
    ) {
      return null;
    }

    const pasteUuid =
      paste.pasteUuid && isValidCloudItemId(paste.pasteUuid)
        ? paste.pasteUuid
        : generateUuidV7(this.clockMs());

    const entry = await CloudSyncStore.enqueueUpload({
      accountId: snapshot.accountId,
      pasteUuid,
      localPasteId: paste._id,
      nowMs: this.clockMs(),
    });
    if (entry) {
      void this.triggerDrain(snapshot.accountId);
    }
    return entry;
  }

  /**
   * Records a local tombstone first and enqueues an idempotent `DELETE /v1/items/{itemId}`.
   */
  async enqueueUserDelete(
    pasteUuid: string,
    accountIdOverride?: string,
  ): Promise<CloudOutboxEntry | null> {
    const trimmed = pasteUuid.trim();
    if (!isValidCloudItemId(trimmed)) {
      return null;
    }
    const snapshot = await this.session.getSnapshot();
    const accountId = accountIdOverride ?? snapshot.accountId;
    if (!accountId) {
      return null;
    }
    if (
      snapshot.status !== "Ready" &&
      snapshot.status !== "SignedInNoPlan"
    ) {
      return null;
    }

    const entry = await CloudSyncStore.recordLocalDeleteAndEnqueue(
      accountId,
      trimmed,
      this.clockMs(),
    );
    void this.triggerDrain(accountId);
    return entry;
  }

  /** Coalesced background drain trigger. */
  triggerDrain(accountId?: string): Promise<number> {
    if (this.activeDrain) {
      this.rerunRequested = true;
      this.rerunAccountId = accountId;
      return this.activeDrain;
    }
    let nextAccountId = accountId;
    const run = (async () => {
      let total = 0;
      do {
        this.rerunRequested = false;
        const targetAccountId = nextAccountId;
        this.rerunAccountId = undefined;
        total += await this.drainDueOnce(targetAccountId);
        nextAccountId = this.rerunAccountId;
      } while (this.rerunRequested);
      return total;
    })().finally(() => {
      this.activeDrain = null;
    });
    this.activeDrain = run;
    return run;
  }

  private async canProcessUploadsNow(
    snapshot: CloudSessionSnapshot,
  ): Promise<boolean> {
    if (
      snapshot.status !== "Ready" ||
      !hasCloudEntitlement(snapshot.entitlement.plan)
    ) {
      return false;
    }
    if (await this.isUploadPaused()) {
      return false;
    }
    return this.isCloudSyncEnabled();
  }

  /**
   * Resets interrupted `in_flight` rows once per wakeup cycle and drains all currently due
   * outbox entries for `accountId`. Exposed for deterministic Vitest tests and alarm wakeups.
   */
  async drainDueOnce(accountIdOverride?: string): Promise<number> {
    const gen = this.runGeneration;
    const snapshot = await this.session.getSnapshot();
    if (this.runGeneration !== gen) return 0;
    const activeAccountId = snapshot.accountId;
    if (
      !activeAccountId ||
      (accountIdOverride !== undefined && accountIdOverride !== activeAccountId)
    ) {
      return 0;
    }
    if (
      snapshot.status !== "Ready" &&
      snapshot.status !== "SignedInNoPlan"
    ) {
      return 0;
    }
    const accountId = activeAccountId;

    if (this.resetInFlightDoneForAccount !== accountId) {
      await CloudSyncStore.resetInFlightToPending(accountId, this.clockMs());
      if (this.runGeneration !== gen) return 0;
      this.resetInFlightDoneForAccount = accountId;
    }

    let processed = 0;

    while (true) {
      if (this.runGeneration !== gen) {
        return processed;
      }
      const loopSnap = await this.session.getSnapshot();
      if (
        this.runGeneration !== gen ||
        loopSnap.accountId !== accountId ||
        (loopSnap.status !== "Ready" && loopSnap.status !== "SignedInNoPlan")
      ) {
        return processed;
      }

      const allowUploads = await this.canProcessUploadsNow(loopSnap);
      if (this.runGeneration !== gen) {
        return processed;
      }

      const due = await CloudSyncStore.listDueOutbox(
        accountId,
        this.clockMs(),
        this.config.batchSize,
        { includeUploads: allowUploads },
      );
      if (due.length === 0) {
        break;
      }

      let madeProgress = false;
      for (const candidate of due) {
        if (this.runGeneration !== gen) {
          return processed;
        }
        const latestSnap = await this.session.getSnapshot();
        if (
          this.runGeneration !== gen ||
          latestSnap.accountId !== accountId ||
          (latestSnap.status !== "Ready" &&
            latestSnap.status !== "SignedInNoPlan")
        ) {
          return processed;
        }

        // Explicit DELETEs may still propagate when signed in; UPLOADs require active entitlement,
        // cloud sync enabled, and no desktop conflict pause.
        if (candidate.op === "UPLOAD") {
          if (!(await this.canProcessUploadsNow(latestSnap))) {
            if (allowUploads) {
              // Upload eligibility flipped mid-batch; re-query with includeUploads=false so
              // queued DELETEs behind paused UPLOADs are not starved.
              madeProgress = true;
              break;
            }
            continue;
          }
          if (this.runGeneration !== gen) {
            return processed;
          }
        }

        const claimed = await CloudSyncStore.claimOutboxEntry(
          accountId,
          candidate.pasteUuid,
          this.clockMs(),
        );
        if (!claimed) continue;

        madeProgress = true;
        processed += 1;
        let stopBatch = false;
        try {
          stopBatch =
            claimed.op === "DELETE"
              ? await this.processDelete(claimed)
              : await this.processUpload(claimed, gen);
        } catch (err) {
          const message = err instanceof Error ? err.message : String(err);
          console.error(
            `[CloudOutbox] Unexpected error processing ${claimed.op} (${claimed.pasteUuid}):`,
            message,
          );
          await CloudSyncStore.markOutboxFailed(
            claimed.accountId,
            claimed.pasteUuid,
            claimed.version,
            {
              lastError: message,
              lastErrorCode: "unexpected_error",
              nowMs: this.clockMs(),
            },
          ).catch(() => {});
        }
        if (stopBatch) {
          return processed;
        }
      }

      if (!madeProgress) {
        break;
      }
    }

    if (this.runGeneration !== gen) {
      return processed;
    }
    const finalSnap = await this.session.getSnapshot();
    if (
      this.runGeneration !== gen ||
      finalSnap.accountId !== accountId ||
      (finalSnap.status !== "Ready" && finalSnap.status !== "SignedInNoPlan")
    ) {
      return processed;
    }
    const includeUploadsForTimer = await this.canProcessUploadsNow(finalSnap);
    if (this.runGeneration !== gen) {
      return processed;
    }
    await this.scheduleNextRetryTimer(accountId, includeUploadsForTimer);
    return processed;
  }

  computeBackoffDelayMs(
    attemptCount: number,
    retryAfterSeconds?: number | null,
  ): number {
    const normalized = Math.max(1, attemptCount);
    const initial = Math.max(1, this.config.initialBackoffMs);
    const maxDelay = Math.max(initial, this.config.maxBackoffMs);
    const mult = Math.max(1, this.config.backoffMultiplier);

    let base = initial;
    for (let i = 1; i < normalized; i++) {
      if (base >= maxDelay) break;
      base = Math.min(maxDelay, base * mult);
    }
    const capped = Math.min(maxDelay, Math.max(initial, Math.round(base)));
    if (retryAfterSeconds && retryAfterSeconds > 0) {
      return Math.max(
        capped,
        Math.min(this.config.maxRetryAfterMs, retryAfterSeconds * 1000),
      );
    }
    return capped;
  }

  private async scheduleNextRetryTimer(
    accountId: string,
    includeUploads: boolean,
  ): Promise<void> {
    if (this.retryTimer !== null) {
      clearTimeout(this.retryTimer);
      this.retryTimer = null;
    }
    const rows = await CloudSyncStore.listOutboxByAccount(accountId);
    let earliest: number | null = null;
    for (const row of rows) {
      if (row.status === "pending" && (includeUploads || row.op !== "UPLOAD")) {
        if (earliest === null || row.nextRetryAt < earliest) {
          earliest = row.nextRetryAt;
        }
      }
    }
    if (earliest === null) return;
    const delayMs = Math.max(50, earliest - this.clockMs());
    this.retryTimer = setTimeout(() => {
      this.retryTimer = null;
      void this.triggerDrain(accountId);
    }, delayMs);
  }

  // ─── DELETE Processing ────────────────────────────────────────────────

  private async processDelete(entry: CloudOutboxEntry): Promise<boolean> {
    // Ensure tombstone is durably recorded before issuing DELETE.
    await CloudSyncStore.upsertTombstone(
      entry.accountId,
      entry.pasteUuid,
      this.clockMs(),
    );

    const res = await this.syncClient.deleteItem(entry.pasteUuid);
    if (res.ok) {
      await CloudSyncStore.completeInFlight(
        entry.accountId,
        entry.pasteUuid,
        entry.version,
      );
      return false;
    }
    if (res.kind === "signed_out") {
      await CloudSyncStore.markOutboxRetry(
        entry.accountId,
        entry.pasteUuid,
        entry.version,
        {
          nextRetryAt: this.clockMs(),
          lastError: res.code,
          lastErrorCode: res.code,
          incrementAttempt: false,
          nowMs: this.clockMs(),
        },
      );
      return true;
    }
    if (res.kind === "clock_skew") {
      await this.requeueWithBackoff(entry, "clock_skew", "clock_skew", null);
      return false;
    }

    const failure = res.failure;
    if (
      failure.status === 404 ||
      isItemDeletedFailure(failure)
    ) {
      await CloudSyncStore.completeInFlight(
        entry.accountId,
        entry.pasteUuid,
        entry.version,
      );
      return false;
    }

    if (isRetryableCloudFailure(failure)) {
      await this.requeueWithBackoff(
        entry,
        failure.message ?? `HTTP ${failure.status ?? "network"}`,
        failure.code,
        failure.retryAfterSeconds,
      );
      return false;
    }

    await CloudSyncStore.markOutboxFailed(
      entry.accountId,
      entry.pasteUuid,
      entry.version,
      {
        lastError: failure.message ?? `HTTP ${failure.status ?? "error"}`,
        lastErrorCode: failure.code,
        nowMs: this.clockMs(),
      },
    );
    return false;
  }

  // ─── UPLOAD Processing ────────────────────────────────────────────────

  private async processUpload(
    entry: CloudOutboxEntry,
    expectedGeneration: number,
  ): Promise<boolean> {
    if (await CloudSyncStore.hasTombstone(entry.accountId, entry.pasteUuid)) {
      await CloudSyncStore.completeInFlight(
        entry.accountId,
        entry.pasteUuid,
        entry.version,
      );
      return false;
    }

    const paste = await this.loadLocalPasteForUpload(entry);
    if (!paste) {
      await CloudSyncStore.completeInFlight(
        entry.accountId,
        entry.pasteUuid,
        entry.version,
      );
      return false;
    }

    let snapshot = entry.uploadSnapshot;
    let contentKey: CloudContentKey;

    if (snapshot) {
      const keyRes = await this.session.getContentKey(snapshot.keyId);
      if (!keyRes.ok) {
        return this.handleContentKeyFailure(entry, keyRes);
      }
      contentKey = keyRes.value;
    } else {
      const keyRes = await this.session.getContentKey();
      if (!keyRes.ok) {
        return this.handleContentKeyFailure(entry, keyRes);
      }
      contentKey = keyRes.value;

      const prepared = await this.prepareUploadSnapshot(
        entry,
        paste,
        contentKey,
      );
      if (prepared.kind === "drop") {
        if (prepared.notice) {
          this.onNotice?.(prepared.notice);
        }
        await CloudSyncStore.completeInFlight(
          entry.accountId,
          entry.pasteUuid,
          entry.version,
        );
        return false;
      }
      if (prepared.kind === "terminal_error") {
        if (prepared.notice) {
          this.onNotice?.(prepared.notice);
        }
        await CloudSyncStore.markOutboxFailed(
          entry.accountId,
          entry.pasteUuid,
          entry.version,
          {
            lastError: prepared.errorMessage,
            lastErrorCode: prepared.errorCode,
            nowMs: this.clockMs(),
          },
        );
        return false;
      }

      snapshot = prepared.snapshot;
      const saved = await CloudSyncStore.saveUploadSnapshot(
        entry.accountId,
        entry.pasteUuid,
        entry.version,
        snapshot,
        this.clockMs(),
      );
      if (!saved) {
        // Entry was superseded (e.g. concurrent DELETE) while preparing.
        return false;
      }
    }

    // Re-check stop()/sync toggle/account switch right before sending PUT/R2 traffic.
    const latestSnap = await this.session.getSnapshot();
    if (
      this.runGeneration !== expectedGeneration ||
      latestSnap.accountId !== entry.accountId ||
      !(await this.canProcessUploadsNow(latestSnap))
    ) {
      await CloudSyncStore.markOutboxRetry(
        entry.accountId,
        entry.pasteUuid,
        entry.version,
        {
          nextRetryAt: this.clockMs(),
          lastError: null,
          lastErrorCode: null,
          incrementAttempt: false,
          nowMs: this.clockMs(),
        },
      );
      return true;
    }

    return this.executePreparedUpload(
      entry,
      paste,
      snapshot,
      contentKey,
      expectedGeneration,
    );
  }

  private async loadLocalPasteForUpload(
    entry: CloudOutboxEntry,
  ): Promise<PasteData | null> {
    let paste = await PasteStore.getByUuid(entry.pasteUuid);
    if (!paste && entry.localPasteId !== undefined) {
      paste = await PasteStore.getById(entry.localPasteId);
    }
    if (!paste || paste.remote === true) {
      return null;
    }
    return paste;
  }

  private async prepareUploadSnapshot(
    entry: CloudOutboxEntry,
    paste: PasteData,
    contentKey: CloudContentKey,
  ): Promise<PrepareOutcome> {
    const kind = pasteTypeIntToCloudItemKind(paste.pasteType);
    if (!kind) {
      return {
        kind: "terminal_error",
        errorCode: "unsupported_paste_type",
        errorMessage: `Unsupported pasteType=${paste.pasteType}`,
      };
    }

    const sessionSnap = await this.session.getSnapshot();
    const quotaMax = sessionSnap.entitlement.quota.maxItemBytes;
    const typeLimit = getCloudMaxBytesForPasteType(paste.pasteType);
    const effectiveHardLimit =
      quotaMax > 0 ? Math.min(typeLimit, quotaMax) : typeLimit;
    const maxTotalCipherBytes = quotaMax > 0 ? quotaMax : CLOUD_MAX_FILE_BYTES;
    const autoUploadMaxBytes = this.getAutoUploadMaxBytes
      ? await this.getAutoUploadMaxBytes().catch(() => 0)
      : 0;
    const originCreateTime = paste.receivedAt ?? paste.id ?? this.clockMs();
    const createdAtSeconds = Math.floor(originCreateTime / 1000);

    let result: PrepareOutcome;
    if (
      paste.pasteType === PasteTypeInt.IMAGE
    ) {
      result = await this.prepareImageUpload(
        entry,
        paste,
        kind,
        contentKey,
        effectiveHardLimit,
        autoUploadMaxBytes,
        originCreateTime,
        createdAtSeconds,
      );
    } else if (paste.pasteType === PasteTypeInt.FILE) {
      result = await this.prepareFileUpload(
        entry,
        paste,
        kind,
        contentKey,
        effectiveHardLimit,
        autoUploadMaxBytes,
        originCreateTime,
        createdAtSeconds,
      );
    } else {
      result = await this.prepareNonFileUpload(
        entry,
        paste,
        kind,
        contentKey,
        effectiveHardLimit,
        autoUploadMaxBytes,
        originCreateTime,
        createdAtSeconds,
      );
    }

    if (result.kind !== "ready") {
      return result;
    }

    const inlineCipherBytes = base64Decode(result.snapshot.inlineCipherBase64).byteLength;
    const blobsCipherBytes = result.snapshot.blobs.reduce(
      (sum, b) => sum + b.cipherSize,
      0,
    );
    const totalCipherBytes = inlineCipherBytes + blobsCipherBytes;
    if (totalCipherBytes > maxTotalCipherBytes) {
      return {
        kind: "terminal_error",
        errorCode: CloudFailureCode.ITEM_TOO_LARGE,
        errorMessage: `Total ciphertext ${totalCipherBytes} exceeds max ${maxTotalCipherBytes}`,
        notice: {
          kind: "item_too_large",
          pasteUuid: entry.pasteUuid,
          actualBytes: totalCipherBytes,
          maxBytes: maxTotalCipherBytes,
          pasteType: paste.pasteType,
          message: `Item exceeds maximum cloud upload size (${maxTotalCipherBytes} bytes)`,
        },
      };
    }

    return result;
  }

  private async prepareNonFileUpload(
    entry: CloudOutboxEntry,
    paste: PasteData,
    kind: Exclude<CloudItemKind, "unknown">,
    contentKey: CloudContentKey,
    effectiveHardLimit: number,
    autoUploadMaxBytes: number,
    originCreateTime: number,
    createdAtSeconds: number,
  ): Promise<PrepareOutcome> {
    if (!paste.pasteAppearItem) {
      return { kind: "drop", reason: "missing_appear_item" };
    }
    if (paste.size > effectiveHardLimit) {
      return {
        kind: "terminal_error",
        errorCode: CloudFailureCode.ITEM_TOO_LARGE,
        errorMessage: `Text item size ${paste.size} exceeds ${effectiveHardLimit}`,
        notice: {
          kind: "item_too_large",
          pasteUuid: entry.pasteUuid,
          actualBytes: paste.size,
          maxBytes: effectiveHardLimit,
          pasteType: paste.pasteType,
          message: "Clipboard text exceeds 2 MiB cloud limit",
        },
      };
    }
    if (autoUploadMaxBytes > 0 && paste.size > autoUploadMaxBytes) {
      return {
        kind: "drop",
        reason: "exceeds_auto_upload_threshold",
        notice: {
          kind: "auto_upload_size_exceeded",
          pasteUuid: entry.pasteUuid,
          actualBytes: paste.size,
          maxBytes: autoUploadMaxBytes,
          pasteType: paste.pasteType,
          message: null,
        },
      };
    }

    const fullPayload: CloudItemPayloadV1 = {
      schemaVersion: PAYLOAD_SCHEMA_VERSION,
      pasteUuid: entry.pasteUuid,
      pasteType: paste.pasteType,
      ...(paste.source ? { source: paste.source } : {}),
      size: paste.size,
      hash: paste.hash,
      originCreateTime,
      targetScope: CLOUD_TARGET_SCOPE_ALL,
      appearItem: paste.pasteAppearItem,
      collection: paste.pasteCollection ?? { pasteItems: [] },
      blobs: [],
      ...(paste.contentRevision !== undefined
        ? { contentRevision: paste.contentRevision }
        : {}),
    };

    const inlineEncrypted = await encryptPayloadV1(
      contentKey.keyBytes,
      entry.accountId,
      fullPayload,
      entry.pasteUuid,
      false,
    );

    if (inlineEncrypted.byteLength <= MAX_INLINE_CIPHER_BYTES) {
      return {
        kind: "ready",
        snapshot: {
          kind,
          keyId: contentKey.keyId,
          inlineCipherBase64: base64Encode(inlineEncrypted),
          blobs: [],
          createdAtSeconds,
        },
      };
    }

    // Encrypted inline manifest > 64 KiB: move full text/HTML/RTF payload to blob 0 ("payload").
    const bodyJson = encodeCloudLargePayloadBodyV1({
      schemaVersion: PAYLOAD_SCHEMA_VERSION,
      appearItem: paste.pasteAppearItem,
      collection: paste.pasteCollection ?? { pasteItems: [] },
    });
    const bodyBytes = utf8Encode(bodyJson);
    if (bodyBytes.byteLength > effectiveHardLimit) {
      return {
        kind: "terminal_error",
        errorCode: CloudFailureCode.ITEM_TOO_LARGE,
        errorMessage: `Large payload JSON ${bodyBytes.byteLength} exceeds ${effectiveHardLimit}`,
        notice: {
          kind: "item_too_large",
          pasteUuid: entry.pasteUuid,
          actualBytes: bodyBytes.byteLength,
          maxBytes: effectiveHardLimit,
          pasteType: paste.pasteType,
          message: "Clipboard content exceeds 2 MiB cloud limit",
        },
      };
    }

    const plainSha256 = sha256Hex(bodyBytes);
    const cipherSize = computeEncryptedBlobSize(
      bodyBytes.byteLength,
      DEFAULT_CHUNK_SIZE_BYTES,
    );
    const descriptor: CloudBlobDescriptor = {
      idx: 0,
      fileName: "payload.json",
      size: bodyBytes.byteLength,
      sha256: plainSha256,
      mimeType: "application/json",
      kind: "payload",
      chunkSize: DEFAULT_CHUNK_SIZE_BYTES,
    };

    const lightweightManifest: CloudItemPayloadV1 = {
      schemaVersion: PAYLOAD_SCHEMA_VERSION,
      pasteUuid: entry.pasteUuid,
      pasteType: paste.pasteType,
      ...(paste.source ? { source: paste.source } : {}),
      size: paste.size,
      hash: paste.hash,
      originCreateTime,
      targetScope: CLOUD_TARGET_SCOPE_ALL,
      collection: { pasteItems: [] },
      blobs: [descriptor],
      contentRevision: paste.contentRevision ?? 0,
    };

    const encryptedManifest = await encryptPayloadV1(
      contentKey.keyBytes,
      entry.accountId,
      lightweightManifest,
      entry.pasteUuid,
      true,
    );

    return {
      kind: "ready",
      snapshot: {
        kind,
        keyId: contentKey.keyId,
        inlineCipherBase64: base64Encode(encryptedManifest),
        blobs: [
          {
            idx: 0,
            cipherSize,
            fileName: "payload.json",
            plainSize: bodyBytes.byteLength,
            sha256: plainSha256,
            kind: "payload",
            chunkSize: DEFAULT_CHUNK_SIZE_BYTES,
            sourceType: "inline_payload_json",
            payloadJson: bodyJson,
          },
        ],
        createdAtSeconds,
      },
    };
  }

  private async prepareImageUpload(
    entry: CloudOutboxEntry,
    paste: PasteData,
    kind: Exclude<CloudItemKind, "unknown">,
    contentKey: CloudContentKey,
    effectiveHardLimit: number,
    autoUploadMaxBytes: number,
    originCreateTime: number,
    createdAtSeconds: number,
  ): Promise<PrepareOutcome> {
    const appearItem = paste.pasteAppearItem;
    if (!appearItem || appearItem.type !== PasteType.IMAGE) {
      return { kind: "drop", reason: "missing_image_item" };
    }
    const imageItem = appearItem as ImagesPasteItem;
    const names =
      imageItem.relativePathList.length > 0
        ? imageItem.relativePathList
        : ["clipboard-image.png"];

    const descriptors: CloudBlobDescriptor[] = [];
    const blobRefs: PersistedUploadBlobRef[] = [];
    let totalPlainBytes = 0;
    let firstImageBytes: Uint8Array | null = null;
    let firstImageMime = imageItem.identifiers[0] || "image/png";

    for (let idx = 0; idx < names.length; idx++) {
      const fileName = names[idx];
      let bytes: Uint8Array<ArrayBuffer> | null = null;
      let sourceType: PersistedUploadBlobRef["sourceType"] = "blob_store";

      const fromStore = await BlobStore.get(imageItem.hash, fileName);
      if (fromStore) {
        bytes = new Uint8Array(fromStore);
        sourceType = "blob_store";
      } else if (idx === 0 && imageItem.dataUrl) {
        bytes = dataUrlToBytes(imageItem.dataUrl);
        sourceType = "image_data_url";
        firstImageMime = dataUrlMimeType(imageItem.dataUrl);
      }

      if (!bytes || bytes.byteLength === 0) {
        return { kind: "drop", reason: `missing_image_bytes:${fileName}` };
      }

      totalPlainBytes += bytes.byteLength;
      if (totalPlainBytes > effectiveHardLimit) {
        return {
          kind: "terminal_error",
          errorCode: CloudFailureCode.ITEM_TOO_LARGE,
          errorMessage: `Image size ${totalPlainBytes} exceeds ${effectiveHardLimit}`,
          notice: {
            kind: "item_too_large",
            pasteUuid: entry.pasteUuid,
            actualBytes: totalPlainBytes,
            maxBytes: effectiveHardLimit,
            pasteType: paste.pasteType,
            message: "Image exceeds 25 MiB cloud limit",
          },
        };
      }
      if (autoUploadMaxBytes > 0 && totalPlainBytes > autoUploadMaxBytes) {
        return {
          kind: "drop",
          reason: "exceeds_auto_upload_threshold",
          notice: {
            kind: "auto_upload_size_exceeded",
            pasteUuid: entry.pasteUuid,
            actualBytes: totalPlainBytes,
            maxBytes: autoUploadMaxBytes,
            pasteType: paste.pasteType,
            message: null,
          },
        };
      }

      if (idx === 0) {
        firstImageBytes = bytes;
      }

      const sha256 = sha256Hex(bytes);
      const cipherSize = computeEncryptedBlobSize(
        bytes.byteLength,
        DEFAULT_CHUNK_SIZE_BYTES,
      );
      const mimeType = guessMimeFromFileName(
        fileName,
        imageItem.identifiers[idx] || firstImageMime,
      );

      descriptors.push({
        idx,
        fileName,
        relativePath: fileName,
        size: bytes.byteLength,
        sha256,
        mimeType,
        kind: "image",
        chunkSize: DEFAULT_CHUNK_SIZE_BYTES,
      });
      blobRefs.push({
        idx,
        cipherSize,
        fileName,
        plainSize: bytes.byteLength,
        sha256,
        kind: "image",
        chunkSize: DEFAULT_CHUNK_SIZE_BYTES,
        sourceType,
        ...(sourceType === "blob_store"
          ? { blobStoreHash: imageItem.hash, blobStoreFileName: fileName }
          : { imageDataUrl: imageItem.dataUrl }),
      });
    }

    const fileInfoTreeMap: Record<string, { type: "file"; size: number; hash: string }> = {};
    for (const desc of descriptors) {
      fileInfoTreeMap[desc.fileName] = {
        type: "file",
        size: desc.size,
        hash: imageItem.hash,
      };
    }
    const lightweightAppear: ImagesPasteItem = {
      type: PasteType.IMAGE,
      identifiers: [...imageItem.identifiers],
      count: descriptors.length,
      hash: imageItem.hash,
      size: totalPlainBytes,
      relativePathList: descriptors.map((d) => d.fileName),
      fileInfoTreeMap,
      ...(imageItem.extraInfo !== undefined ? { extraInfo: imageItem.extraInfo } : {}),
    };

    const encryptedManifest = await this.encryptLightweightImageManifest({
      accountId: entry.accountId,
      pasteUuid: entry.pasteUuid,
      paste,
      contentKey,
      firstImageBytes,
      firstImageMime,
      lightweightAppear,
      descriptors,
      totalPlainBytes,
      originCreateTime,
    });
    if (!encryptedManifest) {
      return {
        kind: "terminal_error",
        errorCode: "image_manifest_too_large",
        errorMessage: "Encrypted image manifest exceeds 64 KiB limit",
      };
    }

    return {
      kind: "ready",
      snapshot: {
        kind,
        keyId: contentKey.keyId,
        inlineCipherBase64: base64Encode(encryptedManifest),
        blobs: blobRefs,
        createdAtSeconds,
      },
    };
  }

  private async encryptLightweightImageManifest(params: {
    accountId: string;
    pasteUuid: string;
    paste: PasteData;
    contentKey: CloudContentKey;
    firstImageBytes: Uint8Array | null;
    firstImageMime: string;
    lightweightAppear: ImagesPasteItem;
    descriptors: CloudBlobDescriptor[];
    totalPlainBytes: number;
    originCreateTime: number;
  }): Promise<Uint8Array<ArrayBuffer> | null> {
    const budgets = [MAX_THUMBNAIL_BYTES, 20 * 1024, 8 * 1024, 0];
    for (const budget of budgets) {
      let thumbnailBase64: string | undefined;
      if (budget > 0 && params.firstImageBytes) {
        const encoded = await this.thumbnailEncoder.encode(
          params.firstImageBytes,
          params.firstImageMime,
          DEFAULT_THUMBNAIL_MAX_DIMENSION,
          budget,
        );
        if (
          encoded &&
          encoded.bytes.byteLength > 0 &&
          encoded.bytes.byteLength <= MAX_THUMBNAIL_BYTES
        ) {
          thumbnailBase64 = base64Encode(encoded.bytes);
        }
      }

      const manifest: CloudItemPayloadV1 = {
        schemaVersion: PAYLOAD_SCHEMA_VERSION,
        pasteUuid: params.pasteUuid,
        pasteType: params.paste.pasteType,
        ...(params.paste.source ? { source: params.paste.source } : {}),
        size: params.totalPlainBytes,
        hash: params.paste.hash,
        originCreateTime: params.originCreateTime,
        targetScope: CLOUD_TARGET_SCOPE_ALL,
        appearItem: params.lightweightAppear,
        collection: { pasteItems: [] },
        ...(thumbnailBase64 ? { thumbnailBase64 } : {}),
        blobs: params.descriptors,
      };
      try {
        return await encryptPayloadV1(
          params.contentKey.keyBytes,
          params.accountId,
          manifest,
          params.pasteUuid,
          true,
        );
      } catch {
        // Retry with smaller thumbnail budget.
      }
    }

    // Final minimal fallback without appearItem metadata.
    try {
      return await encryptPayloadV1(
        params.contentKey.keyBytes,
        params.accountId,
        {
          schemaVersion: PAYLOAD_SCHEMA_VERSION,
          pasteUuid: params.pasteUuid,
          pasteType: params.paste.pasteType,
          ...(params.paste.source ? { source: params.paste.source } : {}),
          size: params.totalPlainBytes,
          hash: params.paste.hash,
          originCreateTime: params.originCreateTime,
          targetScope: CLOUD_TARGET_SCOPE_ALL,
          collection: { pasteItems: [] },
          blobs: params.descriptors,
        },
        params.pasteUuid,
        true,
      );
    } catch {
      return null;
    }
  }

  private async prepareFileUpload(
    entry: CloudOutboxEntry,
    paste: PasteData,
    kind: Exclude<CloudItemKind, "unknown">,
    contentKey: CloudContentKey,
    effectiveHardLimit: number,
    autoUploadMaxBytes: number,
    originCreateTime: number,
    createdAtSeconds: number,
  ): Promise<PrepareOutcome> {
    const appearItem = paste.pasteAppearItem;
    if (!appearItem || appearItem.type !== PasteType.FILE) {
      return { kind: "drop", reason: "missing_file_item" };
    }
    const fileItem = appearItem as FilesPasteItem;
    const names = fileItem.relativePathList ?? [];
    if (names.length === 0) {
      return { kind: "drop", reason: "empty_file_list" };
    }

    const descriptors: CloudBlobDescriptor[] = [];
    const blobRefs: PersistedUploadBlobRef[] = [];
    let totalPlainBytes = 0;

    for (let idx = 0; idx < names.length; idx++) {
      const fileName = names[idx];
      const buf = await BlobStore.get(fileItem.hash, fileName);
      if (!buf) {
        // Metadata-only local file (not read into BlobStore by offscreen) cannot be uploaded.
        return { kind: "drop", reason: `missing_file_blob:${fileName}` };
      }
      const bytes = new Uint8Array(buf);
      totalPlainBytes += bytes.byteLength;
      if (totalPlainBytes > effectiveHardLimit) {
        return {
          kind: "terminal_error",
          errorCode: CloudFailureCode.ITEM_TOO_LARGE,
          errorMessage: `File size ${totalPlainBytes} exceeds ${effectiveHardLimit}`,
          notice: {
            kind: "item_too_large",
            pasteUuid: entry.pasteUuid,
            actualBytes: totalPlainBytes,
            maxBytes: effectiveHardLimit,
            pasteType: paste.pasteType,
            message: "File exceeds 100 MiB cloud limit",
          },
        };
      }
      if (autoUploadMaxBytes > 0 && totalPlainBytes > autoUploadMaxBytes) {
        return {
          kind: "drop",
          reason: "exceeds_auto_upload_threshold",
          notice: {
            kind: "auto_upload_size_exceeded",
            pasteUuid: entry.pasteUuid,
            actualBytes: totalPlainBytes,
            maxBytes: autoUploadMaxBytes,
            pasteType: paste.pasteType,
            message: null,
          },
        };
      }

      const sha256 = sha256Hex(bytes);
      const cipherSize = computeEncryptedBlobSize(
        bytes.byteLength,
        DEFAULT_CHUNK_SIZE_BYTES,
      );
      const mimeType = guessMimeFromFileName(
        fileName,
        fileItem.identifiers[idx] || "application/octet-stream",
      );
      descriptors.push({
        idx,
        fileName,
        relativePath: fileName,
        size: bytes.byteLength,
        sha256,
        mimeType,
        kind: "file",
        chunkSize: DEFAULT_CHUNK_SIZE_BYTES,
      });
      blobRefs.push({
        idx,
        cipherSize,
        fileName,
        plainSize: bytes.byteLength,
        sha256,
        kind: "file",
        chunkSize: DEFAULT_CHUNK_SIZE_BYTES,
        sourceType: "blob_store",
        blobStoreHash: fileItem.hash,
        blobStoreFileName: fileName,
      });
    }

    const manifest: CloudItemPayloadV1 = {
      schemaVersion: PAYLOAD_SCHEMA_VERSION,
      pasteUuid: entry.pasteUuid,
      pasteType: paste.pasteType,
      ...(paste.source ? { source: paste.source } : {}),
      size: totalPlainBytes,
      hash: paste.hash,
      originCreateTime,
      targetScope: CLOUD_TARGET_SCOPE_ALL,
      appearItem: fileItem,
      collection: { pasteItems: [] },
      blobs: descriptors,
    };

    let encryptedManifest: Uint8Array<ArrayBuffer>;
    try {
      encryptedManifest = await encryptPayloadV1(
        contentKey.keyBytes,
        entry.accountId,
        manifest,
        entry.pasteUuid,
        true,
      );
    } catch {
      try {
        encryptedManifest = await encryptPayloadV1(
          contentKey.keyBytes,
          entry.accountId,
          { ...manifest, appearItem: undefined },
          entry.pasteUuid,
          true,
        );
      } catch (err) {
        const message =
          err instanceof Error
            ? err.message
            : "Encrypted file manifest exceeds 64 KiB limit";
        return {
          kind: "terminal_error",
          errorCode: "file_manifest_too_large",
          errorMessage: message,
          notice: {
            kind: "item_too_large",
            pasteUuid: entry.pasteUuid,
            actualBytes: totalPlainBytes,
            maxBytes: effectiveHardLimit,
            pasteType: paste.pasteType,
            message,
          },
        };
      }
    }

    return {
      kind: "ready",
      snapshot: {
        kind,
        keyId: contentKey.keyId,
        inlineCipherBase64: base64Encode(encryptedManifest),
        blobs: blobRefs,
        createdAtSeconds,
      },
    };
  }

  private async executePreparedUpload(
    entry: CloudOutboxEntry,
    paste: PasteData,
    snapshot: PersistedUploadSnapshot,
    contentKey: CloudContentKey,
    expectedGeneration: number,
  ): Promise<boolean> {
    const isStillAllowedToUpload = async (): Promise<boolean> => {
      if (this.runGeneration !== expectedGeneration) return false;
      const snap = await this.session.getSnapshot();
      if (this.runGeneration !== expectedGeneration) return false;
      if (snap.accountId !== entry.accountId) return false;
      return this.canProcessUploadsNow(snap);
    };

    const requeueCancelled = async (): Promise<boolean> => {
      await CloudSyncStore.markOutboxRetry(
        entry.accountId,
        entry.pasteUuid,
        entry.version,
        {
          nextRetryAt: this.clockMs(),
          lastError: null,
          lastErrorCode: null,
          incrementAttempt: false,
          nowMs: this.clockMs(),
        },
      );
      return true;
    };

    const putRequest = {
      kind: snapshot.kind,
      keyId: snapshot.keyId,
      inlineCipher: snapshot.inlineCipherBase64,
      ...(snapshot.blobs.length > 0
        ? {
            blobs: snapshot.blobs.map((b) => ({
              idx: b.idx,
              cipherSize: b.cipherSize,
            })),
          }
        : {}),
      createdAt: snapshot.createdAtSeconds,
    };

    const putRes = await this.syncClient.putItem(entry.pasteUuid, putRequest);
    if (!putRes.ok) {
      return this.handleUploadApiError(entry, paste, putRes);
    }

    if (putRes.value.complete) {
      await this.finalizeUploadSuccess(entry, paste, snapshot.keyId, putRes.value.seq);
      return false;
    }

    // Multi-step blob upload: PUT blobs to R2 -> POST /complete (with presigned refresh / missing[] retry).
    let currentTargets: readonly CloudUploadTarget[] = putRes.value.uploads;
    const blobRefByIdx = new Map(snapshot.blobs.map((b) => [b.idx, b]));

    for (
      let round = 1;
      round <= Math.max(1, this.config.maxBlobRetryAttempts);
      round++
    ) {
      if (!(await isStillAllowedToUpload())) {
        return requeueCancelled();
      }
      let needPresignRefresh = false;

      for (const target of currentTargets) {
        if (!(await isStillAllowedToUpload())) {
          return requeueCancelled();
        }
        const blobRef = blobRefByIdx.get(target.idx);
        if (!blobRef) continue;
        const plainBytes = await this.loadBlobSourceBytes(blobRef);
        if (!(await isStillAllowedToUpload())) {
          return requeueCancelled();
        }
        if (!plainBytes) {
          await CloudSyncStore.markOutboxFailed(
            entry.accountId,
            entry.pasteUuid,
            entry.version,
            {
              lastError: `missing local blob bytes for idx=${blobRef.idx}`,
              lastErrorCode: "source_blob_missing",
              nowMs: this.clockMs(),
            },
          );
          return false;
        }

        const r2Res = await this.r2Client.uploadEncryptedBlob({
          target,
          key: contentKey.keyBytes,
          accountId: entry.accountId,
          itemId: entry.pasteUuid,
          blobIdx: blobRef.idx,
          plaintext: plainBytes,
          expectedPlaintextSize: blobRef.plainSize,
          expectedPlaintextSha256: blobRef.sha256,
          chunkSize: blobRef.chunkSize,
        });

        if (!r2Res.ok) {
          if (
            r2Res.kind === "failed" &&
            r2Res.failure.code === CloudFailureCode.PRESIGNED_EXPIRED &&
            round < this.config.maxBlobRetryAttempts
          ) {
            needPresignRefresh = true;
            break;
          }
          return this.handleUploadApiError(entry, paste, r2Res);
        }
      }

      if (needPresignRefresh) {
        if (!(await isStillAllowedToUpload())) {
          return requeueCancelled();
        }
        const refreshed = await this.syncClient.putItem(entry.pasteUuid, putRequest);
        if (!refreshed.ok) {
          return this.handleUploadApiError(entry, paste, refreshed);
        }
        if (refreshed.value.complete) {
          await this.finalizeUploadSuccess(entry, paste, snapshot.keyId, refreshed.value.seq);
          return false;
        }
        currentTargets = refreshed.value.uploads;
        continue;
      }

      if (!(await isStillAllowedToUpload())) {
        return requeueCancelled();
      }
      const completeRes = await this.syncClient.completeItem(entry.pasteUuid);
      if (completeRes.ok) {
        await this.finalizeUploadSuccess(entry, paste, snapshot.keyId, completeRes.value.seq);
        return false;
      }

      if (
        completeRes.kind === "failed" &&
        completeRes.failure.status === 409 &&
        completeRes.failure.missing &&
        completeRes.failure.missing.length > 0 &&
        round < this.config.maxBlobRetryAttempts
      ) {
        if (!(await isStillAllowedToUpload())) {
          return requeueCancelled();
        }
        const missingSet = new Set(completeRes.failure.missing);
        const refreshed = await this.syncClient.putItem(entry.pasteUuid, putRequest);
        if (!refreshed.ok) {
          return this.handleUploadApiError(entry, paste, refreshed);
        }
        if (refreshed.value.complete) {
          await this.finalizeUploadSuccess(entry, paste, snapshot.keyId, refreshed.value.seq);
          return false;
        }
        currentTargets = refreshed.value.uploads.filter((u) =>
          missingSet.has(u.idx),
        );
        if (currentTargets.length === 0) {
          currentTargets = refreshed.value.uploads;
        }
        continue;
      }

      return this.handleUploadApiError(entry, paste, completeRes);
    }

    await this.requeueWithBackoff(
      entry,
      "blob upload verification retries exhausted",
      "blob_complete_retry_exhausted",
      null,
    );
    return false;
  }

  private async loadBlobSourceBytes(
    ref: PersistedUploadBlobRef,
  ): Promise<Uint8Array<ArrayBuffer> | null> {
    if (ref.sourceType === "inline_payload_json") {
      return ref.payloadJson !== undefined ? utf8Encode(ref.payloadJson) : null;
    }
    if (ref.sourceType === "image_data_url") {
      return ref.imageDataUrl ? dataUrlToBytes(ref.imageDataUrl) : null;
    }
    if (ref.blobStoreHash && ref.blobStoreFileName) {
      const buf = await BlobStore.get(ref.blobStoreHash, ref.blobStoreFileName);
      if (buf) return new Uint8Array(buf);
    }
    return null;
  }

  private async finalizeUploadSuccess(
    entry: CloudOutboxEntry,
    paste: PasteData,
    keyId: string,
    seq: number,
  ): Promise<void> {
    await CloudSyncStore.completeInFlight(
      entry.accountId,
      entry.pasteUuid,
      entry.version,
    );
    if (paste._id !== undefined) {
      await PasteStore.updateById(paste._id, {
        cloudSeq: seq,
        cloudAccountId: entry.accountId,
        cloudKeyId: keyId,
      }).catch(() => {});
      this.onPasteMutated?.();
    }
  }

  private async handleContentKeyFailure(
    entry: CloudOutboxEntry,
    result:
      | { readonly ok: false; readonly kind: "signed_out"; readonly code: string }
      | { readonly ok: false; readonly kind: "clock_skew"; readonly serverTime: number }
      | { readonly ok: false; readonly kind: "failed"; readonly failure: CloudFailure },
  ): Promise<boolean> {
    if (result.kind === "signed_out") {
      await CloudSyncStore.markOutboxRetry(
        entry.accountId,
        entry.pasteUuid,
        entry.version,
        {
          nextRetryAt: this.clockMs(),
          lastError: result.code,
          lastErrorCode: result.code,
          incrementAttempt: false,
          nowMs: this.clockMs(),
        },
      );
      return true;
    }
    if (result.kind === "clock_skew") {
      await this.requeueWithBackoff(entry, "clock_skew", "clock_skew", null);
      return false;
    }
    if (isRetryableCloudFailure(result.failure)) {
      await this.requeueWithBackoff(
        entry,
        result.failure.message ?? "content key fetch failed",
        result.failure.code,
        result.failure.retryAfterSeconds,
      );
      return false;
    }
    await CloudSyncStore.markOutboxFailed(
      entry.accountId,
      entry.pasteUuid,
      entry.version,
      {
        lastError: result.failure.message ?? "content key unavailable",
        lastErrorCode: result.failure.code,
        nowMs: this.clockMs(),
      },
    );
    return false;
  }

  private async handleUploadApiError(
    entry: CloudOutboxEntry,
    paste: PasteData,
    result:
      | { readonly ok: false; readonly kind: "signed_out"; readonly code: string }
      | { readonly ok: false; readonly kind: "clock_skew"; readonly serverTime: number }
      | { readonly ok: false; readonly kind: "failed"; readonly failure: CloudFailure },
  ): Promise<boolean> {
    if (result.kind === "signed_out") {
      await CloudSyncStore.markOutboxRetry(
        entry.accountId,
        entry.pasteUuid,
        entry.version,
        {
          nextRetryAt: this.clockMs(),
          lastError: result.code,
          lastErrorCode: result.code,
          incrementAttempt: false,
          nowMs: this.clockMs(),
        },
      );
      return true;
    }

    if (result.kind === "clock_skew") {
      await this.requeueWithBackoff(entry, "clock_skew", "clock_skew", null);
      return false;
    }

    const failure = result.failure;

    // 409 item_deleted: terminal tombstone — stop uploading and persist local tombstone immediately.
    if (isItemDeletedFailure(failure)) {
      const removed = await CloudSyncStore.recordRemoteTombstoneAndCompleteOutbox(
        entry.accountId,
        entry.pasteUuid,
        entry.version,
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
      return false;
    }

    // 402 subscription_required: downgrade session to SignedInNoPlan, emit notice, stop draining.
    if (isSubscriptionRequiredFailure(failure)) {
      await this.session.markSubscriptionRequired();
      this.onNotice?.({
        kind: "subscription_required",
        pasteUuid: entry.pasteUuid,
        message: failure.message,
      });
      await CloudSyncStore.markOutboxFailed(
        entry.accountId,
        entry.pasteUuid,
        entry.version,
        {
          lastError: failure.message ?? "subscription required",
          lastErrorCode: CloudFailureCode.SUBSCRIPTION_REQUIRED,
          nowMs: this.clockMs(),
        },
      );
      return true;
    }

    // 413 item_too_large / quota_exceeded: terminal stop + structured notice (zero retry loop).
    if (isItemTooLargeFailure(failure)) {
      this.onNotice?.({
        kind: "item_too_large",
        pasteUuid: entry.pasteUuid,
        actualBytes: paste.size,
        maxBytes: getCloudMaxBytesForPasteType(paste.pasteType),
        pasteType: paste.pasteType,
        message: failure.message,
      });
      await CloudSyncStore.markOutboxFailed(
        entry.accountId,
        entry.pasteUuid,
        entry.version,
        {
          lastError: failure.message ?? "item too large",
          lastErrorCode: CloudFailureCode.ITEM_TOO_LARGE,
          nowMs: this.clockMs(),
        },
      );
      return false;
    }

    if (isQuotaExceededFailure(failure)) {
      this.onNotice?.({
        kind: "quota_exceeded",
        pasteUuid: entry.pasteUuid,
        message: failure.message,
      });
      await CloudSyncStore.markOutboxFailed(
        entry.accountId,
        entry.pasteUuid,
        entry.version,
        {
          lastError: failure.message ?? "cloud storage or daily upload quota exceeded",
          lastErrorCode: CloudFailureCode.QUOTA_EXCEEDED,
          nowMs: this.clockMs(),
        },
      );
      return false;
    }

    if (isRetryableCloudFailure(failure)) {
      await this.requeueWithBackoff(
        entry,
        failure.message ?? `HTTP ${failure.status ?? "network"}`,
        failure.code,
        failure.retryAfterSeconds,
      );
      return false;
    }

    await CloudSyncStore.markOutboxFailed(
      entry.accountId,
      entry.pasteUuid,
      entry.version,
      {
        lastError: failure.message ?? `HTTP ${failure.status ?? "error"}`,
        lastErrorCode: failure.code,
        nowMs: this.clockMs(),
      },
    );
    return false;
  }

  private async requeueWithBackoff(
    entry: CloudOutboxEntry,
    errorMessage: string,
    errorCode: string | null,
    retryAfterSeconds: number | null,
  ): Promise<void> {
    const nextAttempt = entry.attempts + 1;
    if (nextAttempt >= this.config.maxRetryAttempts) {
      await CloudSyncStore.markOutboxFailed(
        entry.accountId,
        entry.pasteUuid,
        entry.version,
        {
          lastError: errorMessage,
          lastErrorCode: errorCode,
          nowMs: this.clockMs(),
        },
      );
      return;
    }
    const delayMs = this.computeBackoffDelayMs(nextAttempt, retryAfterSeconds);
    await CloudSyncStore.markOutboxRetry(
      entry.accountId,
      entry.pasteUuid,
      entry.version,
      {
        nextRetryAt: this.clockMs() + delayMs,
        lastError: errorMessage,
        lastErrorCode: errorCode,
        incrementAttempt: true,
        nowMs: this.clockMs(),
      },
    );
  }
}
