import type { PasteData } from "@/shared/models/paste-data";
import { PasteState } from "@/shared/models/paste-data";
import { PASTE_TYPE_FROM_INT, PasteType } from "@/shared/models/paste-item";
import type { PasteItem } from "@/shared/models/paste-item";
import { getMaxStoredPasteSize } from "@/shared/paste/limits";
import {
  computeClipboardSignature,
  extractComparablePlainText,
} from "@/shared/paste/clipboard-signature";
import { generateUuidV7 } from "@/shared/cloud/uuidv7";
import { openCrossPasteDb, STORE_PASTES } from "./db";

const STORE_NAME = STORE_PASTES;
const MAX_ITEMS = 100;

/** Collect all BlobStore lookup hashes referenced by a PasteData record. */
export function collectPasteBlobHashes(data: PasteData): string[] {
  const hashes = new Set<string>();
  const inspect = (item: PasteItem | null | undefined) => {
    if (!item) return;
    if ((item.type === PasteType.FILE || item.type === PasteType.IMAGE) && item.hash) {
      hashes.add(item.hash);
    }
  };
  inspect(data.pasteAppearItem);
  for (const item of data.pasteCollection?.pasteItems ?? []) {
    inspect(item);
  }
  return [...hashes];
}

export interface LocalCopyResult {
  hash: string;
  signature: string;
  pasteType: number;
  needsSanitizeSuppression: boolean;
  plainText: string;
}

export interface CreatePasteOptions {
  /** Override maximum allowed item size (defaults to `getMaxStoredPasteSize(data)`). */
  maxSize?: number;
}

export const PasteStore = {
  /**
   * Create a new paste record (LOADED state).
   * Matches desktop flow: always insert a new record, then remove old same-hash entries.
   * Automatically assigns a canonical UUID v7 `pasteUuid` when omitted.
   * Returns the new record's _id, or null if rejected (oversized).
   */
  async createPasteData(
    data: PasteData,
    options?: CreatePasteOptions,
  ): Promise<number | null> {
    const maxSize = options?.maxSize ?? getMaxStoredPasteSize(data);
    if (data.size > maxSize) return null;

    const receivedAt = data.receivedAt ?? Date.now();
    const pasteUuid =
      typeof data.pasteUuid === "string" && data.pasteUuid.trim().length > 0
        ? data.pasteUuid.trim()
        : generateUuidV7(receivedAt);

    const db = await openCrossPasteDb();
    const id = (await db.add(STORE_NAME, {
      ...data,
      pasteUuid,
      remote: data.remote ?? false,
      originAppInstanceId: data.originAppInstanceId ?? data.appInstanceId,
      pasteState: PasteState.LOADED,
      receivedAt,
    })) as number;

    return id;
  },

  /** Fetch a single paste record by auto-increment `_id`. */
  async getById(id: number): Promise<PasteData | undefined> {
    const db = await openCrossPasteDb();
    return (await db.get(STORE_NAME, id)) as PasteData | undefined;
  },

  /** Fetch a single paste record by canonical unique `pasteUuid`. */
  async getByUuid(pasteUuid: string): Promise<PasteData | undefined> {
    const trimmed = pasteUuid.trim();
    if (trimmed.length === 0) return undefined;
    const db = await openCrossPasteDb();
    const tx = db.transaction(STORE_NAME, "readonly");
    const result = (await tx.store.index("pasteUuid").get(trimmed)) as
      | PasteData
      | undefined;
    await tx.done;
    return result;
  },

  /** Patch fields on an existing record by `_id`. Returns the updated record or null if missing. */
  async updateById(
    id: number,
    patch: Partial<PasteData>,
  ): Promise<PasteData | null> {
    const db = await openCrossPasteDb();
    const tx = db.transaction(STORE_NAME, "readwrite");
    const existing = (await tx.store.get(id)) as PasteData | undefined;
    if (!existing) {
      await tx.done;
      return null;
    }
    const updated: PasteData = { ...existing, ...patch, _id: existing._id };
    await tx.store.put(updated);
    await tx.done;
    return updated;
  },

  /** Atomically update an existing record by `pasteUuid`. Returns updated record or null if missing. */
  async updateByUuid(
    pasteUuid: string,
    updater: (existing: PasteData) => PasteData,
  ): Promise<PasteData | null> {
    const trimmed = pasteUuid.trim();
    if (trimmed.length === 0) return null;
    const db = await openCrossPasteDb();
    const tx = db.transaction(STORE_NAME, "readwrite");
    const existing = (await tx.store.index("pasteUuid").get(trimmed)) as
      | PasteData
      | undefined;
    if (!existing) {
      await tx.done;
      return null;
    }
    const updated = updater(existing);
    updated._id = existing._id;
    await tx.store.put(updated);
    await tx.done;
    return updated;
  },

  /**
   * L3 24-hour hash deduplication lookup: finds the most recent non-deleted record
   * matching `(hash, pasteType)` within `receivedAt >= minReceivedAt`, optionally
   * constrained to the same origin (`originAppInstanceId` / `originDeviceId` / `appInstanceId`).
   */
  async findRecentByHashAndType(params: {
    hash: string;
    pasteType: number;
    minReceivedAt: number;
    originAppInstanceId?: string;
    originDeviceId?: string;
  }): Promise<PasteData | undefined> {
    if (!params.hash) return undefined;
    const db = await openCrossPasteDb();
    const tx = db.transaction(STORE_NAME, "readonly");
    const hashIndex = tx.store.index("hash");
    let best: PasteData | undefined;

    let cursor = await hashIndex.openCursor(params.hash);
    while (cursor) {
      const entry = cursor.value as PasteData;
      const receivedAt = entry.receivedAt ?? 0;
      if (
        entry.pasteState === PasteState.LOADED &&
        entry.pasteType === params.pasteType &&
        receivedAt >= params.minReceivedAt
      ) {
        const originMatches =
          (!params.originAppInstanceId && !params.originDeviceId) ||
          (params.originAppInstanceId !== undefined &&
            (entry.originAppInstanceId === params.originAppInstanceId ||
              entry.appInstanceId === params.originAppInstanceId)) ||
          (params.originDeviceId !== undefined &&
            entry.originDeviceId === params.originDeviceId);
        if (
          originMatches &&
          (!best || receivedAt > (best.receivedAt ?? 0))
        ) {
          best = entry;
        }
      }
      cursor = await cursor.continue();
    }

    await tx.done;
    return best;
  },

  /**
   * Delete old entries with the same hash, excluding the given id.
   * Returns candidate blob hashes from the removed rows (callers must check
   * `filterUnreferencedBlobHashes` before deleting from `BlobStore`).
   */
  async markDeleteSameHash(excludeId: number, hash: string): Promise<string[]> {
    const db = await openCrossPasteDb();
    const tx = db.transaction(STORE_NAME, "readwrite");
    const hashIndex = tx.store.index("hash");
    const candidateHashes = new Set<string>();

    let cursor = await hashIndex.openCursor(hash);
    while (cursor) {
      const entry = cursor.value as PasteData;
      if (entry._id !== excludeId) {
        for (const h of collectPasteBlobHashes(entry)) {
          candidateHashes.add(h);
        }
        await cursor.delete();
      }
      cursor = await cursor.continue();
    }

    await tx.done;
    return [...candidateHashes];
  },

  /**
   * Delete oldest LOADED items if over limit, reclaiming IndexedDB rows immediately.
   * Returns candidate blob hashes from evicted rows (callers must check
   * `filterUnreferencedBlobHashes` before deleting from `BlobStore`).
   */
  async evictOverLimit(): Promise<string[]> {
    const db = await openCrossPasteDb();
    const tx = db.transaction(STORE_NAME, "readwrite");
    const stateIndex = tx.store.index("pasteState");
    const loadedCount = await stateIndex.count(PasteState.LOADED);

    if (loadedCount <= MAX_ITEMS) {
      await tx.done;
      return [];
    }

    const candidateHashes = new Set<string>();
    const timeIndex = tx.store.index("receivedAt");
    let cursor = await timeIndex.openCursor();
    let toDelete = loadedCount - MAX_ITEMS;

    while (cursor && toDelete > 0) {
      const entry = cursor.value as PasteData;
      if (entry.pasteState === PasteState.LOADED) {
        for (const h of collectPasteBlobHashes(entry)) {
          candidateHashes.add(h);
        }
        await cursor.delete();
        toDelete--;
      }
      cursor = await cursor.continue();
    }

    await tx.done;
    return [...candidateHashes];
  },

  /**
   * Return the subset of `candidateHashes` that are no longer referenced by any
   * remaining `LOADED` record in IndexedDB and are therefore safe to delete from `BlobStore`.
   */
  async filterUnreferencedBlobHashes(candidateHashes: Iterable<string>): Promise<string[]> {
    const remaining = new Set<string>();
    for (const h of candidateHashes) {
      if (h) remaining.add(h);
    }
    if (remaining.size === 0) return [];

    const db = await openCrossPasteDb();
    const tx = db.transaction(STORE_NAME, "readonly");
    const stateIndex = tx.store.index("pasteState");
    let cursor = await stateIndex.openCursor(PasteState.LOADED);

    while (cursor && remaining.size > 0) {
      const entry = cursor.value as PasteData;
      for (const h of collectPasteBlobHashes(entry)) {
        remaining.delete(h);
      }
      cursor = await cursor.continue();
    }

    await tx.done;
    return [...remaining];
  },

  /**
   * Purge any legacy DELETED records left behind by earlier extension versions.
   */
  async purgeDeleted(): Promise<void> {
    const db = await openCrossPasteDb();
    const tx = db.transaction(STORE_NAME, "readwrite");
    const stateIndex = tx.store.index("pasteState");

    let cursor = await stateIndex.openCursor(PasteState.DELETED);
    while (cursor) {
      await cursor.delete();
      cursor = await cursor.continue();
    }

    await tx.done;
  },

  /** Get LOADED items sorted by receivedAt descending */
  async getItems(offset: number, limit: number): Promise<PasteData[]> {
    const db = await openCrossPasteDb();
    const tx = db.transaction(STORE_NAME, "readonly");
    const index = tx.store.index("receivedAt");
    const items: PasteData[] = [];

    let cursor = await index.openCursor(null, "prev");
    let skipped = 0;

    while (cursor && items.length < limit) {
      const entry = cursor.value as PasteData;
      if (entry.pasteState === PasteState.LOADED) {
        if (skipped >= offset) {
          items.push(entry);
        } else {
          skipped++;
        }
      }
      cursor = await cursor.continue();
    }

    return items;
  },

  /**
   * Latest receivedAt among non-deleted entries with the given hash, or null.
   * Used to detect clipboard echo loops during ingestion.
   */
  async latestReceivedAtByHash(hash: string): Promise<number | null> {
    const db = await openCrossPasteDb();
    const tx = db.transaction(STORE_NAME, "readonly");
    const hashIndex = tx.store.index("hash");
    let latest: number | null = null;

    let cursor = await hashIndex.openCursor(hash);
    while (cursor) {
      const entry = cursor.value as PasteData;
      if (entry.pasteState !== PasteState.DELETED && entry.receivedAt !== undefined) {
        if (latest === null || entry.receivedAt > latest) latest = entry.receivedAt;
      }
      cursor = await cursor.continue();
    }

    await tx.done;
    return latest;
  },

  /** Delete a paste by auto-increment ID. Returns candidate blob hashes if found, or null. */
  async deleteById(id: number): Promise<string[] | null> {
    const db = await openCrossPasteDb();
    const existing = await db.get(STORE_NAME, id);
    if (!existing) return null;

    const entry = existing as PasteData;
    await db.delete(STORE_NAME, id);
    return collectPasteBlobHashes(entry);
  },

  /** Delete a paste by auto-increment ID and return both deleted entry metadata and candidate blob hashes. */
  async deleteByIdReturningEntry(
    id: number,
  ): Promise<{ entry: PasteData; candidateBlobHashes: string[] } | null> {
    const db = await openCrossPasteDb();
    const existing = (await db.get(STORE_NAME, id)) as PasteData | undefined;
    if (!existing) return null;

    await db.delete(STORE_NAME, id);
    return {
      entry: existing,
      candidateBlobHashes: collectPasteBlobHashes(existing),
    };
  },

  /** Delete a paste by canonical `pasteUuid`. Returns deleted ID & candidate blob hashes, or null. */
  async deleteByUuid(
    pasteUuid: string,
  ): Promise<{ deletedId: number; candidateBlobHashes: string[] } | null> {
    const trimmed = pasteUuid.trim();
    if (trimmed.length === 0) return null;
    const db = await openCrossPasteDb();
    const tx = db.transaction(STORE_NAME, "readwrite");
    const existing = (await tx.store.index("pasteUuid").get(trimmed)) as
      | PasteData
      | undefined;
    if (!existing || existing._id === undefined) {
      await tx.done;
      return null;
    }
    const deletedId = existing._id;
    const candidateBlobHashes = collectPasteBlobHashes(existing);
    await tx.store.delete(deletedId);
    await tx.done;
    return { deletedId, candidateBlobHashes };
  },

  /**
   * Move a paste to the top by updating its receivedAt to now.
   * Returns metadata needed by the clipboard poller to suppress echo loops cleanly.
   */
  async moveToTop(id: number): Promise<LocalCopyResult | null> {
    const db = await openCrossPasteDb();
    const entry = await db.get(STORE_NAME, id);
    if (!entry) return null;
    const paste = entry as PasteData;
    paste.receivedAt = Date.now();
    await db.put(STORE_NAME, paste);

    const allItems: PasteItem[] = [];
    if (paste.pasteAppearItem) allItems.push(paste.pasteAppearItem);
    allItems.push(...(paste.pasteCollection?.pasteItems ?? []));
    const needsSanitizeSuppression = allItems.some(
      (item) => item.type === PasteType.HTML || item.type === PasteType.IMAGE,
    );

    return {
      hash: paste.hash,
      signature: computeClipboardSignature(paste),
      pasteType: paste.pasteType,
      needsSanitizeSuppression,
      plainText: extractComparablePlainText(paste),
    };
  },

  /** Clear all stored pastes */
  async clear(): Promise<void> {
    const db = await openCrossPasteDb();
    await db.clear(STORE_NAME);
  },

  /** Search LOADED items with optional text query and type filter */
  async searchItems(
    query: string,
    pasteType: number | null,
    offset: number,
    limit: number,
  ): Promise<PasteData[]> {
    const db = await openCrossPasteDb();
    const tx = db.transaction(STORE_NAME, "readonly");
    const index = tx.store.index("receivedAt");
    const items: PasteData[] = [];
    const lowerQuery = query.toLowerCase();

    let cursor = await index.openCursor(null, "prev");
    let skipped = 0;

    while (cursor && items.length < limit) {
      const entry = cursor.value as PasteData;
      if (entry.pasteState === PasteState.LOADED) {
        const matchesType = pasteType === null || entry.pasteType === pasteType;
        const matchesQuery = !lowerQuery || matchPasteText(entry, lowerQuery);

        if (matchesType && matchesQuery) {
          if (skipped >= offset) {
            items.push(entry);
          } else {
            skipped++;
          }
        }
      }
      cursor = await cursor.continue();
    }

    return items;
  },

  /** Get total LOADED item count */
  async count(): Promise<number> {
    const db = await openCrossPasteDb();
    const tx = db.transaction(STORE_NAME, "readonly");
    const stateIndex = tx.store.index("pasteState");
    return stateIndex.count(PasteState.LOADED);
  },
};

/** Extract searchable text from a PasteItem */
function extractItemText(item: PasteItem): string {
  switch (item.type) {
    case "text":
      return item.text;
    case "url":
      return item.url;
    case "html":
      return item.html;
    case "files":
    case "images":
      return item.relativePathList.join(" ");
    case "color":
      return item.color.toString(16);
    case "rtf":
      return item.rtf;
    default:
      return "";
  }
}

/** Check if a PasteData matches a lowercase query string */
function matchPasteText(data: PasteData, lowerQuery: string): boolean {
  // Check source
  if (data.source?.toLowerCase().includes(lowerQuery)) return true;

  // Check type label
  const typeLabel = PASTE_TYPE_FROM_INT[data.pasteType];
  if (typeLabel?.toLowerCase().includes(lowerQuery)) return true;

  // Check appear item
  if (data.pasteAppearItem) {
    if (extractItemText(data.pasteAppearItem).toLowerCase().includes(lowerQuery)) return true;
  }

  // Check collection items
  for (const item of data.pasteCollection.pasteItems) {
    if (extractItemText(item).toLowerCase().includes(lowerQuery)) return true;
  }

  return false;
}
