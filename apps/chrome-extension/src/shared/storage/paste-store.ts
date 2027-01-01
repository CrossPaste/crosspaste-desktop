import { openDB, type IDBPDatabase } from "idb";
import type { PasteData } from "@/shared/models/paste-data";
import { PasteState } from "@/shared/models/paste-data";
import { PASTE_TYPE_FROM_INT, PasteType } from "@/shared/models/paste-item";
import type { PasteItem } from "@/shared/models/paste-item";
import { MAX_ITEM_SIZE } from "@/shared/paste/limits";
import {
  computeClipboardSignature,
  extractComparablePlainText,
} from "@/shared/paste/clipboard-signature";

const DB_NAME = "crosspaste";
const STORE_NAME = "pastes";
const DB_VERSION = 1;
const MAX_ITEMS = 100;

async function getDb(): Promise<IDBPDatabase> {
  return openDB(DB_NAME, DB_VERSION, {
    upgrade(db) {
      const store = db.createObjectStore(STORE_NAME, {
        keyPath: "_id",
        autoIncrement: true,
      });
      // hash is NOT unique — matches desktop where id is the primary key
      // and multiple records with the same hash can exist temporarily
      store.createIndex("hash", "hash");
      store.createIndex("pasteState", "pasteState");
      store.createIndex("receivedAt", "receivedAt");
    },
  });
}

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

export const PasteStore = {
  /**
   * Create a new paste record (LOADED state).
   * Matches desktop flow: always insert a new record, then remove old same-hash entries.
   * Returns the new record's _id, or null if rejected (oversized).
   */
  async createPasteData(data: PasteData): Promise<number | null> {
    if (data.size > MAX_ITEM_SIZE) return null;

    const db = await getDb();
    const id = (await db.add(STORE_NAME, {
      ...data,
      pasteState: PasteState.LOADED,
      receivedAt: data.receivedAt ?? Date.now(),
    })) as number;

    return id;
  },

  /**
   * Delete old entries with the same hash, excluding the given id.
   * Returns candidate blob hashes from the removed rows (callers must check
   * `filterUnreferencedBlobHashes` before deleting from `BlobStore`).
   */
  async markDeleteSameHash(excludeId: number, hash: string): Promise<string[]> {
    const db = await getDb();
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
    const db = await getDb();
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

    const db = await getDb();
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
    const db = await getDb();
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
    const db = await getDb();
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
    const db = await getDb();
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
    const db = await getDb();
    const existing = await db.get(STORE_NAME, id);
    if (!existing) return null;

    const entry = existing as PasteData;
    await db.delete(STORE_NAME, id);
    return collectPasteBlobHashes(entry);
  },

  /**
   * Move a paste to the top by updating its receivedAt to now.
   * Returns metadata needed by the clipboard poller to suppress echo loops cleanly.
   */
  async moveToTop(id: number): Promise<LocalCopyResult | null> {
    const db = await getDb();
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
    const db = await getDb();
    await db.clear(STORE_NAME);
  },

  /** Search LOADED items with optional text query and type filter */
  async searchItems(
    query: string,
    pasteType: number | null,
    offset: number,
    limit: number,
  ): Promise<PasteData[]> {
    const db = await getDb();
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
    const db = await getDb();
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
