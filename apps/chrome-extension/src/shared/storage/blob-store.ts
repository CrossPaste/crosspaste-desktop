import { openDB, type IDBPDatabase } from "idb";

const changeListeners = new Map<string, Set<() => void>>();

const DB_NAME = "crosspaste-blobs";
const STORE_NAME = "blobs";
const DB_VERSION = 1;

/**
 * Separate IndexedDB database for binary file storage.
 * Stores ArrayBuffer blobs keyed by "{pasteHash}/{filename}".
 */

let cachedBlobDbPromise: Promise<IDBPDatabase> | null = null;
let cachedBlobDb: IDBPDatabase | null = null;

async function getDb(): Promise<IDBPDatabase> {
  if (cachedBlobDbPromise) return cachedBlobDbPromise;
  const opening = openDB(DB_NAME, DB_VERSION, {
    upgrade(db) {
      db.createObjectStore(STORE_NAME);
    },
    blocking() {
      if (cachedBlobDb && typeof cachedBlobDb.close === "function") {
        cachedBlobDb.close();
      }
      cachedBlobDb = null;
      cachedBlobDbPromise = null;
    },
    terminated() {
      cachedBlobDb = null;
      cachedBlobDbPromise = null;
    },
  });
  cachedBlobDbPromise = opening;
  try {
    const db = await opening;
    if (cachedBlobDbPromise === opening) {
      cachedBlobDb = db;
    }
    return db;
  } catch (err) {
    if (cachedBlobDbPromise === opening) {
      cachedBlobDbPromise = null;
      cachedBlobDb = null;
    }
    throw err;
  }
}

function blobKey(pasteHash: string, fileName: string): string {
  return `${pasteHash}/${fileName}`;
}

const STAGED_BLOB_PREFIX = "__staged__:";
/** Default expiration window for orphaned staged clipboard blobs (5 minutes). */
export const DEFAULT_STAGED_BLOB_TTL_MS = 5 * 60 * 1000;

interface StoredStagedBlob {
  readonly __stagedBlob: true;
  readonly createdAt: number;
  readonly data: ArrayBuffer;
}

function isStoredStagedBlob(value: unknown): value is StoredStagedBlob {
  return (
    typeof value === "object" &&
    value !== null &&
    (value as Partial<StoredStagedBlob>).__stagedBlob === true &&
    typeof (value as Partial<StoredStagedBlob>).createdAt === "number" &&
    (value as Partial<StoredStagedBlob>).data instanceof ArrayBuffer
  );
}

function stagedBlobKey(stageId: string, fileName: string): string {
  return `${STAGED_BLOB_PREFIX}${stageId}/${fileName}`;
}

export const BlobStore = {
  /** Store a file blob */
  async put(pasteHash: string, fileName: string, data: ArrayBuffer): Promise<void> {
    const db = await getDb();
    await db.put(STORE_NAME, data, blobKey(pasteHash, fileName));
  },

  /** Store a timestamped temporary staged blob written by the offscreen clipboard reader. */
  async putStaged(
    stageId: string,
    fileName: string,
    data: ArrayBuffer,
    nowMs: number = Date.now(),
  ): Promise<void> {
    const db = await getDb();
    const record: StoredStagedBlob = {
      __stagedBlob: true,
      createdAt: nowMs,
      data,
    };
    await db.put(STORE_NAME, record, stagedBlobKey(stageId, fileName));
  },

  /**
   * Atomically promotes staged blobs (and any inline buffers) under `pasteHash`,
   * removing stale filenames under `pasteHash` and cleaning up the temporary staged keys.
   */
  async commitStaged(
    pasteHash: string,
    entries: Array<{ name: string; stageId?: string; data?: ArrayBuffer }>,
  ): Promise<void> {
    const db = await getDb();
    const prefix = `${pasteHash}/`;
    const nextNames = new Set(entries.map((e) => e.name));
    const tx = db.transaction(STORE_NAME, "readwrite");

    const resolved: Array<{ name: string; data: ArrayBuffer; stagedKey?: string }> = [];
    for (const entry of entries) {
      if (entry.stageId) {
        const sKey = stagedBlobKey(entry.stageId, entry.name);
        const raw = await tx.store.get(sKey);
        const stagedBuf = isStoredStagedBlob(raw)
          ? raw.data
          : raw instanceof ArrayBuffer
            ? raw
            : undefined;
        if (!stagedBuf) {
          throw new Error(`Staged clipboard blob missing: ${entry.name}`);
        }
        resolved.push({ name: entry.name, data: stagedBuf, stagedKey: sKey });
      } else if (entry.data) {
        resolved.push({ name: entry.name, data: entry.data });
      }
    }

    let cursor = await tx.store.openCursor(IDBKeyRange.bound(prefix, prefix + "\uffff"));
    while (cursor) {
      const fileName = (cursor.key as string).slice(prefix.length);
      if (!nextNames.has(fileName)) {
        await cursor.delete();
      }
      cursor = await cursor.continue();
    }

    for (const item of resolved) {
      await tx.store.put(item.data, blobKey(pasteHash, item.name));
      if (item.stagedKey) {
        await tx.store.delete(item.stagedKey);
      }
    }
    await tx.done;
  },

  /** Delete any temporary staged blobs for the given stage IDs. */
  async deleteStaged(stageIds: readonly string[]): Promise<void> {
    const unique = [...new Set(stageIds.filter((id) => id.length > 0))];
    if (unique.length === 0) return;
    const db = await getDb();
    const tx = db.transaction(STORE_NAME, "readwrite");
    for (const stageId of unique) {
      const prefix = `${STAGED_BLOB_PREFIX}${stageId}/`;
      let cursor = await tx.store.openCursor(
        IDBKeyRange.bound(prefix, prefix + "\uffff"),
      );
      while (cursor) {
        await cursor.delete();
        cursor = await cursor.continue();
      }
    }
    await tx.done;
  },

  /**
   * Garbage-collects orphaned temporary staged blobs whose age meets or exceeds `maxAgeMs`
   * (e.g. after IPC delivery loss, MV3 Service Worker eviction, or browser restart).
   */
  async pruneExpiredStaged(
    maxAgeMs: number = DEFAULT_STAGED_BLOB_TTL_MS,
    nowMs: number = Date.now(),
  ): Promise<number> {
    const db = await getDb();
    const tx = db.transaction(STORE_NAME, "readwrite");
    let pruned = 0;
    let cursor = await tx.store.openCursor(
      IDBKeyRange.bound(STAGED_BLOB_PREFIX, STAGED_BLOB_PREFIX + "\uffff"),
    );
    while (cursor) {
      const val = cursor.value;
      const createdAt = isStoredStagedBlob(val) ? val.createdAt : 0;
      if (maxAgeMs <= 0 || nowMs - createdAt >= maxAgeMs) {
        await cursor.delete();
        pruned += 1;
      }
      cursor = await cursor.continue();
    }
    await tx.done;
    return pruned;
  },

  /** Store multiple file blobs for a single paste */
  async putAll(
    pasteHash: string,
    files: Array<{ name: string; data: ArrayBuffer }>,
  ): Promise<void> {
    const db = await getDb();
    const tx = db.transaction(STORE_NAME, "readwrite");
    for (const file of files) {
      await tx.store.put(file.data, blobKey(pasteHash, file.name));
    }
    await tx.done;
  },

  /**
   * Atomically replace all stored blobs under `pasteHash` with `files`.
   * Removes stale filename keys left behind when same-content files are renamed.
   */
  async replaceAll(
    pasteHash: string,
    files: Array<{ name: string; data: ArrayBuffer }>,
  ): Promise<void> {
    const db = await getDb();
    const prefix = `${pasteHash}/`;
    const nextNames = new Set(files.map((f) => f.name));
    const tx = db.transaction(STORE_NAME, "readwrite");
    let cursor = await tx.store.openCursor(IDBKeyRange.bound(prefix, prefix + "\uffff"));
    while (cursor) {
      const fileName = (cursor.key as string).slice(prefix.length);
      if (!nextNames.has(fileName)) {
        await cursor.delete();
      }
      cursor = await cursor.continue();
    }
    for (const file of files) {
      await tx.store.put(file.data, blobKey(pasteHash, file.name));
    }
    await tx.done;
  },

  /** Get a single file blob */
  async get(pasteHash: string, fileName: string): Promise<ArrayBuffer | undefined> {
    const db = await getDb();
    return db.get(STORE_NAME, blobKey(pasteHash, fileName));
  },

  /** Return all stored file names for a paste without loading blob payloads. */
  async getAvailableFileNames(pasteHash: string): Promise<string[]> {
    const db = await getDb();
    const prefix = `${pasteHash}/`;
    const names: string[] = [];
    const tx = db.transaction(STORE_NAME, "readonly");
    let cursor = await tx.store.openKeyCursor(IDBKeyRange.bound(prefix, prefix + "\uffff"));
    while (cursor) {
      const key = cursor.key as string;
      names.push(key.slice(prefix.length));
      cursor = await cursor.continue();
    }
    return names;
  },

  /** Get all blobs for a paste (by hash prefix scan) */
  async getAllForPaste(pasteHash: string): Promise<Map<string, ArrayBuffer>> {
    const db = await getDb();
    const prefix = `${pasteHash}/`;
    const result = new Map<string, ArrayBuffer>();
    const tx = db.transaction(STORE_NAME, "readonly");
    let cursor = await tx.store.openCursor(IDBKeyRange.bound(prefix, prefix + "\uffff"));
    while (cursor) {
      const key = cursor.key as string;
      const fileName = key.slice(prefix.length);
      result.set(fileName, cursor.value as ArrayBuffer);
      cursor = await cursor.continue();
    }
    return result;
  },

  /** Delete all blobs for a paste */
  async deleteForPaste(pasteHash: string): Promise<void> {
    const db = await getDb();
    const prefix = `${pasteHash}/`;
    const tx = db.transaction(STORE_NAME, "readwrite");
    let cursor = await tx.store.openCursor(IDBKeyRange.bound(prefix, prefix + "\uffff"));
    while (cursor) {
      await cursor.delete();
      cursor = await cursor.continue();
    }
    await tx.done;
  },

  /** Clear all blobs */
  async clear(): Promise<void> {
    const db = await getDb();
    await db.clear(STORE_NAME);
  },

  /** Close cached IndexedDB connection (for clean teardown/tests). */
  async close(): Promise<void> {
    const pending = cachedBlobDbPromise;
    const open = cachedBlobDb;
    cachedBlobDbPromise = null;
    cachedBlobDb = null;
    if (open && typeof open.close === "function") {
      open.close();
      return;
    }
    if (pending) {
      try {
        const db = await pending;
        if (db && typeof db.close === "function") db.close();
      } catch {
        // Ignore
      }
    }
  },

  subscribe(hash: string, cb: () => void): () => void {
    if (!changeListeners.has(hash)) changeListeners.set(hash, new Set());
    changeListeners.get(hash)!.add(cb);
    return () => {
      const set = changeListeners.get(hash);
      if (set) {
        set.delete(cb);
        if (set.size === 0) changeListeners.delete(hash);
      }
    };
  },

  notifyChange(hash: string): void {
    changeListeners.get(hash)?.forEach((cb) => cb());
  },
};
