/**
 * IndexedDB storage layer for pure-cloud clipboard synchronization:
 * - `cloud_outbox`: persistent outbound UPLOAD / DELETE queue with retry backoff,
 *   version-guarded in-flight claims, and cached byte-exact PUT snapshots.
 * - `cloud_tombstones`: 30-day `(accountId, pasteUuid, deletedAt)` tombstones
 *   preventing deleted items from ever resurrecting.
 * - `cloud_sync_state`: per-account monotonic `lastSeq` cursor and bootstrap watermark.
 * - `cloud_devices`: per-account device list with live WebSocket online presence.
 *
 * Shares the `"crosspaste"` IndexedDB database with `PasteStore` so L0 remote tombstones
 * and local explicit deletes execute in a single atomic multi-store transaction.
 */

import type { PasteData } from "@/shared/models/paste-data";
import type { CloudBlobKind } from "@/shared/cloud/payload";
import type { CloudDevice, CloudItemKind } from "@/shared/cloud/types";
import { isValidCloudItemId } from "@/shared/cloud/uuidv7";
import {
  openCrossPasteDb,
  STORE_CLOUD_DEVICES,
  STORE_CLOUD_OUTBOX,
  STORE_CLOUD_SYNC_STATE,
  STORE_CLOUD_TOMBSTONES,
  STORE_PASTES,
} from "./db";
import { collectPasteBlobHashes } from "./paste-store";

export const DEFAULT_TOMBSTONE_RETENTION_MS = 30 * 24 * 60 * 60 * 1000;

export type CloudOutboxOp = "UPLOAD" | "DELETE";
export type CloudOutboxStatus = "pending" | "in_flight" | "failed";

export interface PersistedUploadBlobRef {
  readonly idx: number;
  readonly cipherSize: number;
  readonly fileName: string;
  readonly plainSize: number;
  readonly sha256: string;
  readonly kind: CloudBlobKind;
  readonly chunkSize: number;
  readonly sourceType: "blob_store" | "inline_payload_json" | "image_data_url";
  readonly blobStoreHash?: string;
  readonly blobStoreFileName?: string;
  readonly payloadJson?: string;
  readonly imageDataUrl?: string;
}

/**
 * Byte-exact cached PUT request snapshot persisted before the first `PUT /v1/items/{itemId}`
 * so retries across network failures or SW restarts replay identical `inlineCipher` and
 * `blobs` declarations (required by `crosspaste-cloud` `putMatchesExisting`).
 */
export interface PersistedUploadSnapshot {
  readonly kind: Exclude<CloudItemKind, "unknown">;
  readonly keyId: string;
  readonly inlineCipherBase64: string;
  readonly blobs: readonly PersistedUploadBlobRef[];
  readonly createdAtSeconds: number;
}

export interface CloudOutboxEntry {
  /** Composite key: `${accountId}:${pasteUuid}` */
  key: string;
  accountId: string;
  pasteUuid: string;
  itemId: string;
  localPasteId?: number;
  op: CloudOutboxOp;
  status: CloudOutboxStatus;
  /** Monotonic counter guarding in-flight updates against concurrent DELETE/supersede. */
  version: number;
  attempts: number;
  nextRetryAt: number;
  lastError: string | null;
  lastErrorCode: string | null;
  createdAt: number;
  updatedAt: number;
  uploadSnapshot?: PersistedUploadSnapshot;
}

export interface CloudTombstoneRecord {
  /** Composite key: `${accountId}:${pasteUuid}` */
  key: string;
  accountId: string;
  pasteUuid: string;
  deletedAt: number;
}

export interface CloudSyncStateRecord {
  accountId: string;
  lastSeq: number;
  /** Unix ms timestamp of the last completed catch-up; `> 0` indicates bootstrap completed. */
  lastSyncAt: number;
  updatedAt: number;
}

export interface CloudDeviceRecord extends CloudDevice {
  /** Composite key: `${accountId}:${deviceId}` */
  key: string;
  accountId: string;
  updatedAt: number;
}

export interface RemoteTombstoneApplyResult {
  deletedLocalPasteId: number | null;
  candidateBlobHashes: string[];
  lastSeq: number;
}

export interface AtomicLocalDeleteResult {
  entry: PasteData;
  candidateBlobHashes: string[];
  cloudDeleteAccountId: string | null;
  cloudOutboxEntry: CloudOutboxEntry | null;
}

export function compositeCloudKey(accountId: string, id: string): string {
  return `${accountId.trim()}:${id.trim()}`;
}

export const CloudSyncStore = {
  // ─── Sync State (`cloud_sync_state`) ──────────────────────────────────

  async getSyncState(accountId: string): Promise<CloudSyncStateRecord | null> {
    const acc = accountId.trim();
    if (!acc) return null;
    const db = await openCrossPasteDb();
    const record = (await db.get(STORE_CLOUD_SYNC_STATE, acc)) as
      | CloudSyncStateRecord
      | undefined;
    return record ?? null;
  },

  async advanceLastSeq(
    accountId: string,
    seq: number,
    nowMs: number = Date.now(),
  ): Promise<CloudSyncStateRecord> {
    const acc = accountId.trim();
    const db = await openCrossPasteDb();
    const tx = db.transaction(STORE_CLOUD_SYNC_STATE, "readwrite");
    const existing = (await tx.store.get(acc)) as CloudSyncStateRecord | undefined;
    const nextSeq = Math.max(existing?.lastSeq ?? 0, Math.max(0, seq));
    const updated: CloudSyncStateRecord = {
      accountId: acc,
      lastSeq: nextSeq,
      lastSyncAt: Math.max(existing?.lastSyncAt ?? 0, nowMs),
      updatedAt: nowMs,
    };
    await tx.store.put(updated);
    await tx.done;
    return updated;
  },

  // ─── Tombstones (`cloud_tombstones`) ──────────────────────────────────

  async hasTombstone(accountId: string, pasteUuid: string): Promise<boolean> {
    const acc = accountId.trim();
    const uuid = pasteUuid.trim();
    if (!acc || !uuid) return false;
    const db = await openCrossPasteDb();
    const existing = await db.get(
      STORE_CLOUD_TOMBSTONES,
      compositeCloudKey(acc, uuid),
    );
    return existing !== undefined;
  },

  async upsertTombstone(
    accountId: string,
    pasteUuid: string,
    deletedAt: number = Date.now(),
  ): Promise<CloudTombstoneRecord> {
    const acc = accountId.trim();
    const uuid = pasteUuid.trim();
    const key = compositeCloudKey(acc, uuid);
    const db = await openCrossPasteDb();
    const tx = db.transaction(STORE_CLOUD_TOMBSTONES, "readwrite");
    const existing = (await tx.store.get(key)) as CloudTombstoneRecord | undefined;
    const record: CloudTombstoneRecord = {
      key,
      accountId: acc,
      pasteUuid: uuid,
      deletedAt: Math.max(existing?.deletedAt ?? 0, deletedAt),
    };
    await tx.store.put(record);
    await tx.done;
    return record;
  },

  async listTombstones(accountId: string): Promise<CloudTombstoneRecord[]> {
    const acc = accountId.trim();
    if (!acc) return [];
    const db = await openCrossPasteDb();
    const tx = db.transaction(STORE_CLOUD_TOMBSTONES, "readonly");
    const rows = (await tx.store.index("by_account").getAll(acc)) as CloudTombstoneRecord[];
    await tx.done;
    return rows;
  },

  async pruneExpiredTombstones(
    cutoffMs: number = Date.now() - DEFAULT_TOMBSTONE_RETENTION_MS,
  ): Promise<number> {
    const db = await openCrossPasteDb();
    const tx = db.transaction(STORE_CLOUD_TOMBSTONES, "readwrite");
    const index = tx.store.index("by_deletedAt");
    let pruned = 0;
    let cursor = await index.openCursor(IDBKeyRange.upperBound(cutoffMs, true));
    while (cursor) {
      await cursor.delete();
      pruned += 1;
      cursor = await cursor.continue();
    }
    await tx.done;
    return pruned;
  },

  /**
   * L0 atomic remote tombstone transaction across `cloud_tombstones`, `pastes`,
   * `cloud_outbox`, and `cloud_sync_state`:
   * 1. Persists tombstone `(accountId, pasteUuid, nowMs)`.
   * 2. Deletes any matching local paste row by unique `pasteUuid` index.
   * 3. Removes any queued `cloud_outbox` entry for `(accountId, pasteUuid)`.
   * 4. Advances `cloud_sync_state[accountId].lastSeq` monotonically.
   */
  async applyRemoteTombstoneAndAdvanceSeq(
    accountId: string,
    pasteUuid: string,
    seq: number,
    nowMs: number = Date.now(),
  ): Promise<RemoteTombstoneApplyResult> {
    const acc = accountId.trim();
    const uuid = pasteUuid.trim();
    const key = compositeCloudKey(acc, uuid);

    const db = await openCrossPasteDb();
    const tx = db.transaction(
      [
        STORE_CLOUD_TOMBSTONES,
        STORE_PASTES,
        STORE_CLOUD_OUTBOX,
        STORE_CLOUD_SYNC_STATE,
      ],
      "readwrite",
    );

    const tombStore = tx.objectStore(STORE_CLOUD_TOMBSTONES);
    const pasteStore = tx.objectStore(STORE_PASTES);
    const outboxStore = tx.objectStore(STORE_CLOUD_OUTBOX);
    const syncStateStore = tx.objectStore(STORE_CLOUD_SYNC_STATE);

    // 1. Persist tombstone first.
    const prevTomb = (await tombStore.get(key)) as CloudTombstoneRecord | undefined;
    await tombStore.put({
      key,
      accountId: acc,
      pasteUuid: uuid,
      deletedAt: Math.max(prevTomb?.deletedAt ?? 0, nowMs),
    } satisfies CloudTombstoneRecord);

    // 2. Remove matching local paste by unique pasteUuid index.
    let deletedLocalPasteId: number | null = null;
    let candidateBlobHashes: string[] = [];
    const localPaste = (await pasteStore.index("pasteUuid").get(uuid)) as
      | PasteData
      | undefined;
    if (localPaste && localPaste._id !== undefined) {
      deletedLocalPasteId = localPaste._id;
      candidateBlobHashes = collectPasteBlobHashes(localPaste);
      await pasteStore.delete(localPaste._id);
    }

    // 3. Cancel any queued outbox entry for this pasteUuid.
    await outboxStore.delete(key);

    // 4. Advance lastSeq monotonically inside the same atomic transaction.
    const prevState = (await syncStateStore.get(acc)) as
      | CloudSyncStateRecord
      | undefined;
    const nextSeq = Math.max(prevState?.lastSeq ?? 0, Math.max(0, seq));
    await syncStateStore.put({
      accountId: acc,
      lastSeq: nextSeq,
      lastSyncAt: Math.max(prevState?.lastSyncAt ?? 0, nowMs),
      updatedAt: nowMs,
    } satisfies CloudSyncStateRecord);

    await tx.done;
    return {
      deletedLocalPasteId,
      candidateBlobHashes,
      lastSeq: nextSeq,
    };
  },

  // ─── Outbox (`cloud_outbox`) ──────────────────────────────────────────

  /**
   * Atomically checks `cloud_tombstones` and enqueues an `UPLOAD` entry.
   * Returns `null` if the item is already tombstoned or already queued for `DELETE`.
   */
  async enqueueUpload(params: {
    accountId: string;
    pasteUuid: string;
    localPasteId?: number;
    nowMs?: number;
  }): Promise<CloudOutboxEntry | null> {
    const acc = params.accountId.trim();
    const uuid = params.pasteUuid.trim();
    if (!acc || !uuid) return null;
    const now = params.nowMs ?? Date.now();
    const key = compositeCloudKey(acc, uuid);

    const db = await openCrossPasteDb();
    const tx = db.transaction([STORE_CLOUD_TOMBSTONES, STORE_CLOUD_OUTBOX], "readwrite");
    const tombStore = tx.objectStore(STORE_CLOUD_TOMBSTONES);
    const outboxStore = tx.objectStore(STORE_CLOUD_OUTBOX);

    const existingTomb = await tombStore.get(key);
    if (existingTomb !== undefined) {
      await tx.done;
      return null;
    }

    const existing = (await outboxStore.get(key)) as CloudOutboxEntry | undefined;
    if (existing?.op === "DELETE") {
      await tx.done;
      return null;
    }

    const entry: CloudOutboxEntry = {
      key,
      accountId: acc,
      pasteUuid: uuid,
      itemId: uuid,
      localPasteId: params.localPasteId ?? existing?.localPasteId,
      op: "UPLOAD",
      status: "pending",
      version: (existing?.version ?? 0) + 1,
      attempts: 0,
      nextRetryAt: now,
      lastError: null,
      lastErrorCode: null,
      createdAt: existing?.createdAt ?? now,
      updatedAt: now,
      uploadSnapshot: existing?.uploadSnapshot,
    };
    await outboxStore.put(entry);
    await tx.done;
    return entry;
  },

  /**
   * Atomically writes a local tombstone and enqueues/overwrites a `DELETE` outbox entry
   * inside one transaction so an item deleted explicitly by the user can never resurrect
   * or be overwritten by an in-flight upload.
   */
  async recordLocalDeleteAndEnqueue(
    accountId: string,
    pasteUuid: string,
    nowMs: number = Date.now(),
  ): Promise<CloudOutboxEntry> {
    const acc = accountId.trim();
    const uuid = pasteUuid.trim();
    const key = compositeCloudKey(acc, uuid);

    const db = await openCrossPasteDb();
    const tx = db.transaction([STORE_CLOUD_TOMBSTONES, STORE_CLOUD_OUTBOX], "readwrite");
    const tombStore = tx.objectStore(STORE_CLOUD_TOMBSTONES);
    const outboxStore = tx.objectStore(STORE_CLOUD_OUTBOX);

    const prevTomb = (await tombStore.get(key)) as CloudTombstoneRecord | undefined;
    await tombStore.put({
      key,
      accountId: acc,
      pasteUuid: uuid,
      deletedAt: Math.max(prevTomb?.deletedAt ?? 0, nowMs),
    } satisfies CloudTombstoneRecord);

    const existing = (await outboxStore.get(key)) as CloudOutboxEntry | undefined;
    const entry: CloudOutboxEntry = {
      key,
      accountId: acc,
      pasteUuid: uuid,
      itemId: uuid,
      op: "DELETE",
      status: "pending",
      version: (existing?.version ?? 0) + 1,
      attempts: 0,
      nextRetryAt: nowMs,
      lastError: null,
      lastErrorCode: null,
      createdAt: existing?.createdAt ?? nowMs,
      updatedAt: nowMs,
    };
    await outboxStore.put(entry);
    await tx.done;
    return entry;
  },

  /**
   * Atomically deletes a local `pastes` row AND, when the row is associated with a signed-in
   * cloud account, records the local tombstone and enqueues a `DELETE` outbox entry within ONE
   * IndexedDB readwrite transaction. If the transaction fails, the local paste row remains intact
   * and no partial delete occurs.
   */
  async deleteLocalPasteAtomically(params: {
    pasteId: number;
    activeAccountId?: string | null;
    nowMs?: number;
  }): Promise<AtomicLocalDeleteResult | null> {
    const now = params.nowMs ?? Date.now();
    const activeAcc = (params.activeAccountId ?? "").trim();

    const db = await openCrossPasteDb();
    const tx = db.transaction(
      [STORE_PASTES, STORE_CLOUD_TOMBSTONES, STORE_CLOUD_OUTBOX],
      "readwrite",
    );
    const pasteStore = tx.objectStore(STORE_PASTES);
    const tombStore = tx.objectStore(STORE_CLOUD_TOMBSTONES);
    const outboxStore = tx.objectStore(STORE_CLOUD_OUTBOX);

    const entry = (await pasteStore.get(params.pasteId)) as PasteData | undefined;
    if (!entry) {
      await tx.done;
      return null;
    }

    const candidateBlobHashes = collectPasteBlobHashes(entry);
    await pasteStore.delete(params.pasteId);

    let cloudDeleteAccountId: string | null = null;
    let cloudOutboxEntry: CloudOutboxEntry | null = null;
    const pasteUuid = entry.pasteUuid?.trim() ?? "";
    const entryAccountId = entry.cloudAccountId?.trim() ?? "";
    // Only propagate DELETE when signed in AND the item belongs to the active account
    // (either unattributed local paste captured under the active account, or bound to it).
    const targetAccountId =
      activeAcc.length > 0 &&
      (entryAccountId.length === 0 || entryAccountId === activeAcc)
        ? activeAcc
        : "";

    if (targetAccountId && isValidCloudItemId(pasteUuid)) {
      const key = compositeCloudKey(targetAccountId, pasteUuid);
      const prevTomb = (await tombStore.get(key)) as
        | CloudTombstoneRecord
        | undefined;
      await tombStore.put({
        key,
        accountId: targetAccountId,
        pasteUuid,
        deletedAt: Math.max(prevTomb?.deletedAt ?? 0, now),
      } satisfies CloudTombstoneRecord);

      const existing = (await outboxStore.get(key)) as
        | CloudOutboxEntry
        | undefined;
      cloudOutboxEntry = {
        key,
        accountId: targetAccountId,
        pasteUuid,
        itemId: pasteUuid,
        op: "DELETE",
        status: "pending",
        version: (existing?.version ?? 0) + 1,
        attempts: 0,
        nextRetryAt: now,
        lastError: null,
        lastErrorCode: null,
        createdAt: existing?.createdAt ?? now,
        updatedAt: now,
      };
      await outboxStore.put(cloudOutboxEntry);
      cloudDeleteAccountId = targetAccountId;
    }

    await tx.done;
    return {
      entry,
      candidateBlobHashes,
      cloudDeleteAccountId,
      cloudOutboxEntry,
    };
  },

  /**
   * Resets any `in_flight` rows interrupted by Service Worker suspension/crash back to `pending`.
   */
  async resetInFlightToPending(
    accountId: string,
    nowMs: number = Date.now(),
  ): Promise<number> {
    const acc = accountId.trim();
    if (!acc) return 0;
    const db = await openCrossPasteDb();
    const tx = db.transaction(STORE_CLOUD_OUTBOX, "readwrite");
    let count = 0;
    let cursor = await tx.store.index("by_account").openCursor(acc);
    while (cursor) {
      const entry = cursor.value as CloudOutboxEntry;
      if (entry.status === "in_flight") {
        entry.status = "pending";
        entry.nextRetryAt = Math.min(entry.nextRetryAt, nowMs);
        entry.updatedAt = nowMs;
        await cursor.update(entry);
        count += 1;
      }
      cursor = await cursor.continue();
    }
    await tx.done;
    return count;
  },

  async listOutboxByAccount(accountId: string): Promise<CloudOutboxEntry[]> {
    const acc = accountId.trim();
    if (!acc) return [];
    const db = await openCrossPasteDb();
    const tx = db.transaction(STORE_CLOUD_OUTBOX, "readonly");
    const rows = (await tx.store.index("by_account").getAll(acc)) as CloudOutboxEntry[];
    await tx.done;
    rows.sort((a, b) => a.createdAt - b.createdAt);
    return rows;
  },

  async listDueOutbox(
    accountId: string,
    nowMs: number = Date.now(),
    limit = 20,
    options?: { includeUploads?: boolean },
  ): Promise<CloudOutboxEntry[]> {
    const acc = accountId.trim();
    if (!acc) return [];
    const includeUploads = options?.includeUploads ?? true;
    const db = await openCrossPasteDb();
    const tx = db.transaction(STORE_CLOUD_OUTBOX, "readonly");
    const index = tx.store.index("by_account_nextRetry");
    const range = IDBKeyRange.bound([acc, 0], [acc, nowMs]);
    const due: CloudOutboxEntry[] = [];
    let cursor = await index.openCursor(range);
    while (cursor && due.length < limit) {
      const entry = cursor.value as CloudOutboxEntry;
      if (
        entry.status === "pending" &&
        (includeUploads || entry.op !== "UPLOAD")
      ) {
        due.push(entry);
      }
      cursor = await cursor.continue();
    }
    await tx.done;
    return due;
  },

  async claimOutboxEntry(
    accountId: string,
    pasteUuid: string,
    nowMs: number = Date.now(),
  ): Promise<CloudOutboxEntry | null> {
    const key = compositeCloudKey(accountId, pasteUuid);
    const db = await openCrossPasteDb();
    const tx = db.transaction(STORE_CLOUD_OUTBOX, "readwrite");
    const existing = (await tx.store.get(key)) as CloudOutboxEntry | undefined;
    if (!existing || existing.status !== "pending") {
      await tx.done;
      return null;
    }
    const claimed: CloudOutboxEntry = {
      ...existing,
      status: "in_flight",
      updatedAt: nowMs,
    };
    await tx.store.put(claimed);
    await tx.done;
    return claimed;
  },

  async saveUploadSnapshot(
    accountId: string,
    pasteUuid: string,
    expectedVersion: number,
    snapshot: PersistedUploadSnapshot,
    nowMs: number = Date.now(),
  ): Promise<boolean> {
    const key = compositeCloudKey(accountId, pasteUuid);
    const db = await openCrossPasteDb();
    const tx = db.transaction(STORE_CLOUD_OUTBOX, "readwrite");
    const existing = (await tx.store.get(key)) as CloudOutboxEntry | undefined;
    if (!existing || existing.version !== expectedVersion) {
      await tx.done;
      return false;
    }
    await tx.store.put({
      ...existing,
      uploadSnapshot: snapshot,
      updatedAt: nowMs,
    } satisfies CloudOutboxEntry);
    await tx.done;
    return true;
  },

  async completeInFlight(
    accountId: string,
    pasteUuid: string,
    expectedVersion: number,
  ): Promise<boolean> {
    const key = compositeCloudKey(accountId, pasteUuid);
    const db = await openCrossPasteDb();
    const tx = db.transaction(STORE_CLOUD_OUTBOX, "readwrite");
    const existing = (await tx.store.get(key)) as CloudOutboxEntry | undefined;
    if (!existing || existing.version !== expectedVersion) {
      await tx.done;
      return false;
    }
    await tx.store.delete(key);
    await tx.done;
    return true;
  },

  async markOutboxRetry(
    accountId: string,
    pasteUuid: string,
    expectedVersion: number,
    params: {
      nextRetryAt: number;
      lastError: string | null;
      lastErrorCode: string | null;
      incrementAttempt: boolean;
      nowMs?: number;
    },
  ): Promise<boolean> {
    const key = compositeCloudKey(accountId, pasteUuid);
    const now = params.nowMs ?? Date.now();
    const db = await openCrossPasteDb();
    const tx = db.transaction(STORE_CLOUD_OUTBOX, "readwrite");
    const existing = (await tx.store.get(key)) as CloudOutboxEntry | undefined;
    if (!existing || existing.version !== expectedVersion) {
      await tx.done;
      return false;
    }
    await tx.store.put({
      ...existing,
      status: "pending",
      attempts: params.incrementAttempt ? existing.attempts + 1 : existing.attempts,
      nextRetryAt: params.nextRetryAt,
      lastError: params.lastError,
      lastErrorCode: params.lastErrorCode,
      updatedAt: now,
    } satisfies CloudOutboxEntry);
    await tx.done;
    return true;
  },

  async markOutboxFailed(
    accountId: string,
    pasteUuid: string,
    expectedVersion: number,
    params: {
      lastError: string | null;
      lastErrorCode: string | null;
      nowMs?: number;
    },
  ): Promise<boolean> {
    const key = compositeCloudKey(accountId, pasteUuid);
    const now = params.nowMs ?? Date.now();
    const db = await openCrossPasteDb();
    const tx = db.transaction(STORE_CLOUD_OUTBOX, "readwrite");
    const existing = (await tx.store.get(key)) as CloudOutboxEntry | undefined;
    if (!existing || existing.version !== expectedVersion) {
      await tx.done;
      return false;
    }
    await tx.store.put({
      ...existing,
      status: "failed",
      lastError: params.lastError,
      lastErrorCode: params.lastErrorCode,
      updatedAt: now,
    } satisfies CloudOutboxEntry);
    await tx.done;
    return true;
  },

  /**
   * Handles terminal `409 item_deleted` returned during an upload attempt:
   * atomically records a local tombstone, removes the in-flight outbox entry (version-guarded),
   * and deletes the local paste row if still present.
   */
  async recordRemoteTombstoneAndCompleteOutbox(
    accountId: string,
    pasteUuid: string,
    expectedVersion: number,
    nowMs: number = Date.now(),
  ): Promise<{ deletedLocalPasteId: number | null; candidateBlobHashes: string[] }> {
    const acc = accountId.trim();
    const uuid = pasteUuid.trim();
    const key = compositeCloudKey(acc, uuid);

    const db = await openCrossPasteDb();
    const tx = db.transaction(
      [STORE_CLOUD_TOMBSTONES, STORE_CLOUD_OUTBOX, STORE_PASTES],
      "readwrite",
    );
    const tombStore = tx.objectStore(STORE_CLOUD_TOMBSTONES);
    const outboxStore = tx.objectStore(STORE_CLOUD_OUTBOX);
    const pasteStore = tx.objectStore(STORE_PASTES);

    const prevTomb = (await tombStore.get(key)) as CloudTombstoneRecord | undefined;
    await tombStore.put({
      key,
      accountId: acc,
      pasteUuid: uuid,
      deletedAt: Math.max(prevTomb?.deletedAt ?? 0, nowMs),
    } satisfies CloudTombstoneRecord);

    const existingOutbox = (await outboxStore.get(key)) as
      | CloudOutboxEntry
      | undefined;
    if (existingOutbox && existingOutbox.version === expectedVersion) {
      await outboxStore.delete(key);
    }

    let deletedLocalPasteId: number | null = null;
    let candidateBlobHashes: string[] = [];
    const localPaste = (await pasteStore.index("pasteUuid").get(uuid)) as
      | PasteData
      | undefined;
    if (localPaste && localPaste._id !== undefined) {
      deletedLocalPasteId = localPaste._id;
      candidateBlobHashes = collectPasteBlobHashes(localPaste);
      await pasteStore.delete(localPaste._id);
    }

    await tx.done;
    return { deletedLocalPasteId, candidateBlobHashes };
  },

  async retryFailedOutbox(
    accountId: string,
    nowMs: number = Date.now(),
  ): Promise<number> {
    const acc = accountId.trim();
    if (!acc) return 0;
    const db = await openCrossPasteDb();
    const tx = db.transaction(STORE_CLOUD_OUTBOX, "readwrite");
    let retried = 0;
    let cursor = await tx.store.index("by_account").openCursor(acc);
    while (cursor) {
      const entry = cursor.value as CloudOutboxEntry;
      if (entry.status === "failed") {
        entry.status = "pending";
        entry.attempts = 0;
        entry.nextRetryAt = nowMs;
        entry.lastError = null;
        entry.lastErrorCode = null;
        entry.updatedAt = nowMs;
        await cursor.update(entry);
        retried += 1;
      }
      cursor = await cursor.continue();
    }
    await tx.done;
    return retried;
  },

  // ─── Devices & Presence (`cloud_devices`) ─────────────────────────────

  async replaceAccountDevices(
    accountId: string,
    devices: readonly CloudDevice[],
    nowMs: number = Date.now(),
  ): Promise<CloudDeviceRecord[]> {
    const acc = accountId.trim();
    if (!acc) return [];
    const db = await openCrossPasteDb();
    const tx = db.transaction(STORE_CLOUD_DEVICES, "readwrite");

    let cursor = await tx.store.index("by_account").openCursor(acc);
    while (cursor) {
      await cursor.delete();
      cursor = await cursor.continue();
    }

    const records: CloudDeviceRecord[] = [];
    for (const dev of devices) {
      const record: CloudDeviceRecord = {
        ...dev,
        key: compositeCloudKey(acc, dev.deviceId),
        accountId: acc,
        updatedAt: nowMs,
      };
      await tx.store.put(record);
      records.push(record);
    }

    await tx.done;
    return records;
  },

  async listAccountDevices(accountId: string): Promise<CloudDeviceRecord[]> {
    const acc = accountId.trim();
    if (!acc) return [];
    const db = await openCrossPasteDb();
    const tx = db.transaction(STORE_CLOUD_DEVICES, "readonly");
    const rows = (await tx.store.index("by_account").getAll(acc)) as CloudDeviceRecord[];
    await tx.done;
    return rows;
  },

  async applyPresenceSnapshot(
    accountId: string,
    onlineDeviceIds: Iterable<string>,
    onlineAppInstanceIds: Iterable<string>,
    nowMs: number = Date.now(),
  ): Promise<CloudDeviceRecord[]> {
    const acc = accountId.trim();
    if (!acc) return [];
    const deviceSet = new Set(onlineDeviceIds);
    const appSet = new Set(onlineAppInstanceIds);

    const db = await openCrossPasteDb();
    const tx = db.transaction(STORE_CLOUD_DEVICES, "readwrite");
    const updated: CloudDeviceRecord[] = [];
    let cursor = await tx.store.index("by_account").openCursor(acc);
    while (cursor) {
      const rec = cursor.value as CloudDeviceRecord;
      const online =
        deviceSet.has(rec.deviceId) ||
        (rec.appInstanceId.length > 0 && appSet.has(rec.appInstanceId));
      const next: CloudDeviceRecord = {
        ...rec,
        online,
        updatedAt: nowMs,
      };
      await cursor.update(next);
      updated.push(next);
      cursor = await cursor.continue();
    }
    await tx.done;
    return updated;
  },

  async applyPresenceDelta(
    accountId: string,
    delta: {
      deviceId?: string;
      appInstanceId?: string;
      online: boolean;
      lastSeenAt?: number | null;
    },
    nowMs: number = Date.now(),
  ): Promise<CloudDeviceRecord | null> {
    const acc = accountId.trim();
    if (!acc) return null;
    const db = await openCrossPasteDb();
    const tx = db.transaction(STORE_CLOUD_DEVICES, "readwrite");

    let existing: CloudDeviceRecord | undefined;
    if (delta.deviceId) {
      existing = (await tx.store.get(
        compositeCloudKey(acc, delta.deviceId),
      )) as CloudDeviceRecord | undefined;
    }
    if (!existing && delta.appInstanceId) {
      existing = (await tx.store
        .index("by_account_appInstanceId")
        .get([acc, delta.appInstanceId])) as CloudDeviceRecord | undefined;
    }
    if (!existing) {
      await tx.done;
      return null;
    }

    const updated: CloudDeviceRecord = {
      ...existing,
      online: delta.online,
      lastSeenAt:
        delta.lastSeenAt !== undefined && delta.lastSeenAt !== null
          ? delta.lastSeenAt
          : existing.lastSeenAt,
      updatedAt: nowMs,
    };
    await tx.store.put(updated);
    await tx.done;
    return updated;
  },

  async clearAllCloudStores(): Promise<void> {
    const db = await openCrossPasteDb();
    const tx = db.transaction(
      [
        STORE_CLOUD_OUTBOX,
        STORE_CLOUD_TOMBSTONES,
        STORE_CLOUD_SYNC_STATE,
        STORE_CLOUD_DEVICES,
      ],
      "readwrite",
    );
    await Promise.all([
      tx.objectStore(STORE_CLOUD_OUTBOX).clear(),
      tx.objectStore(STORE_CLOUD_TOMBSTONES).clear(),
      tx.objectStore(STORE_CLOUD_SYNC_STATE).clear(),
      tx.objectStore(STORE_CLOUD_DEVICES).clear(),
    ]);
    await tx.done;
  },
};
