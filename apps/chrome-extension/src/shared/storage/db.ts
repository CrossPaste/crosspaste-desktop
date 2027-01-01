import { openDB, type IDBPDatabase } from "idb";
import type { PasteData } from "@/shared/models/paste-data";
import { generateUuidV7 } from "@/shared/cloud/uuidv7";

export const CROSSPASTE_DB_NAME = "crosspaste";
export const CROSSPASTE_DB_VERSION = 2;

export const STORE_PASTES = "pastes";
export const STORE_CLOUD_OUTBOX = "cloud_outbox";
export const STORE_CLOUD_TOMBSTONES = "cloud_tombstones";
export const STORE_CLOUD_SYNC_STATE = "cloud_sync_state";
export const STORE_CLOUD_DEVICES = "cloud_devices";

let cachedDbPromise: Promise<IDBPDatabase> | null = null;
let cachedDb: IDBPDatabase | null = null;

/**
 * Closes any cached IndexedDB connection (used during versionchange/deleteDatabase and tests).
 */
export async function closeCrossPasteDb(): Promise<void> {
  const pending = cachedDbPromise;
  const open = cachedDb;
  cachedDbPromise = null;
  cachedDb = null;
  if (open && typeof open.close === "function") {
    open.close();
    return;
  }
  if (pending) {
    try {
      const db = await pending;
      if (db && typeof db.close === "function") {
        db.close();
      }
    } catch {
      // Ignore failed open during teardown.
    }
  }
}

/**
 * Opens the unified `"crosspaste"` IndexedDB database (schema v2) with backward-compatible
 * v1 -> v2 migration:
 * - Preserves all existing `pastes` history rows, backfilling a unique UUID v7 `pasteUuid`,
 *   `remote: false`, and `originAppInstanceId` on legacy rows, and adds a unique `pasteUuid` index.
 * - Creates pure-cloud sync object stores: `cloud_outbox`, `cloud_tombstones`,
 *   `cloud_sync_state`, and `cloud_devices`.
 */
export async function openCrossPasteDb(): Promise<IDBPDatabase> {
  if (cachedDbPromise) {
    return cachedDbPromise;
  }

  const opening = openDB(CROSSPASTE_DB_NAME, CROSSPASTE_DB_VERSION, {
    async upgrade(db, oldVersion, _newVersion, transaction) {
      if (oldVersion < 1) {
        const pasteStore = db.createObjectStore(STORE_PASTES, {
          keyPath: "_id",
          autoIncrement: true,
        });
        // hash is NOT unique — matches desktop where id is the primary key
        // and multiple records with the same hash can exist temporarily
        pasteStore.createIndex("hash", "hash");
        pasteStore.createIndex("pasteState", "pasteState");
        pasteStore.createIndex("receivedAt", "receivedAt");
      }

      if (oldVersion < 2) {
        const pasteStore = transaction.objectStore(STORE_PASTES);
        if (!pasteStore.indexNames.contains("pasteUuid")) {
          pasteStore.createIndex("pasteUuid", "pasteUuid", { unique: true });
        }

        // Backfill legacy v1 rows in-place (preserving _id, timestamps, hashes, and blobs).
        // Uses synchronous crypto.getRandomValues inside generateUuidV7 so the versionchange
        // transaction stays active without external async gaps.
        const seenUuids = new Set<string>();
        let cursor = await pasteStore.openCursor();
        while (cursor) {
          const row = cursor.value as PasteData;
          let changed = false;

          if (
            typeof row.pasteUuid !== "string" ||
            row.pasteUuid.trim().length === 0 ||
            seenUuids.has(row.pasteUuid)
          ) {
            const seedTime =
              typeof row.receivedAt === "number" && row.receivedAt > 0
                ? row.receivedAt
                : Date.now();
            row.pasteUuid = generateUuidV7(seedTime);
            changed = true;
          }
          seenUuids.add(row.pasteUuid);

          if (row.remote === undefined) {
            row.remote = false;
            changed = true;
          }
          if (
            !row.originAppInstanceId &&
            typeof row.appInstanceId === "string" &&
            row.appInstanceId.length > 0
          ) {
            row.originAppInstanceId = row.appInstanceId;
            changed = true;
          }

          if (changed) {
            await cursor.update(row);
          }
          cursor = await cursor.continue();
        }

        if (!db.objectStoreNames.contains(STORE_CLOUD_OUTBOX)) {
          const outbox = db.createObjectStore(STORE_CLOUD_OUTBOX, {
            keyPath: "key",
          });
          outbox.createIndex("by_account", "accountId");
          outbox.createIndex("by_account_nextRetry", ["accountId", "nextRetryAt"]);
        }

        if (!db.objectStoreNames.contains(STORE_CLOUD_TOMBSTONES)) {
          const tombstones = db.createObjectStore(STORE_CLOUD_TOMBSTONES, {
            keyPath: "key",
          });
          tombstones.createIndex("by_account", "accountId");
          tombstones.createIndex("by_deletedAt", "deletedAt");
        }

        if (!db.objectStoreNames.contains(STORE_CLOUD_SYNC_STATE)) {
          db.createObjectStore(STORE_CLOUD_SYNC_STATE, {
            keyPath: "accountId",
          });
        }

        if (!db.objectStoreNames.contains(STORE_CLOUD_DEVICES)) {
          const devices = db.createObjectStore(STORE_CLOUD_DEVICES, {
            keyPath: "key",
          });
          devices.createIndex("by_account", "accountId");
          devices.createIndex("by_account_appInstanceId", [
            "accountId",
            "appInstanceId",
          ]);
        }
      }
    },
    blocking() {
      if (cachedDb && typeof cachedDb.close === "function") {
        cachedDb.close();
      }
      cachedDb = null;
      cachedDbPromise = null;
    },
    terminated() {
      cachedDb = null;
      cachedDbPromise = null;
    },
  });

  cachedDbPromise = opening;
  try {
    const db = await opening;
    if (cachedDbPromise === opening) {
      cachedDb = db;
    }
    return db;
  } catch (err) {
    if (cachedDbPromise === opening) {
      cachedDbPromise = null;
      cachedDb = null;
    }
    throw err;
  }
}
