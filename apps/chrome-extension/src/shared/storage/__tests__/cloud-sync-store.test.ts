import "fake-indexeddb/auto";
import { openDB } from "idb";
import { beforeEach, describe, expect, it } from "vitest";
import { PasteState, type PasteData } from "@/shared/models/paste-data";
import { PasteType, PasteTypeInt } from "@/shared/models/paste-item";
import { isUuidV7 } from "@/shared/cloud/uuidv7";
import {
  CROSSPASTE_DB_NAME,
  STORE_CLOUD_DEVICES,
  STORE_CLOUD_OUTBOX,
  STORE_CLOUD_SYNC_STATE,
  STORE_CLOUD_TOMBSTONES,
  STORE_PASTES,
  closeCrossPasteDb,
  openCrossPasteDb,
} from "../db";
import { PasteStore } from "../paste-store";
import {
  CloudSyncStore,
  DEFAULT_TOMBSTONE_RETENTION_MS,
} from "../cloud-sync-store";

async function deleteDatabase(name: string): Promise<void> {
  await new Promise<void>((resolve, reject) => {
    const req = indexedDB.deleteDatabase(name);
    req.onsuccess = () => resolve();
    req.onerror = () => reject(req.error);
    req.onblocked = () => resolve();
  });
}

describe("IndexedDB v1 -> v2 schema migration and CloudSyncStore", () => {
  beforeEach(async () => {
    await closeCrossPasteDb();
    await deleteDatabase(CROSSPASTE_DB_NAME);
  });

  it("migrates legacy v1 pastes rows in-place with unique UUID v7 pasteUuid while creating all cloud sync stores", async () => {
    // 1. Seed a genuine v1 schema database matching pre-cloud extension versions.
    const v1 = await openDB(CROSSPASTE_DB_NAME, 1, {
      upgrade(db) {
        const store = db.createObjectStore(STORE_PASTES, {
          keyPath: "_id",
          autoIncrement: true,
        });
        store.createIndex("hash", "hash");
        store.createIndex("pasteState", "pasteState");
        store.createIndex("receivedAt", "receivedAt");
      },
    });

    await v1.add(STORE_PASTES, {
      id: 1000,
      appInstanceId: "legacy-inst-1",
      favorite: false,
      pasteAppearItem: {
        type: PasteType.TEXT,
        identifiers: ["text/plain"],
        hash: "h-legacy-1",
        size: 5,
        text: "alpha",
      },
      pasteCollection: { pasteItems: [] },
      pasteType: PasteTypeInt.TEXT,
      source: "Chrome",
      size: 5,
      hash: "h-legacy-1",
      pasteState: PasteState.LOADED,
      receivedAt: 1700000001000,
    });
    await v1.add(STORE_PASTES, {
      id: 2000,
      appInstanceId: "legacy-inst-1",
      favorite: true,
      pasteAppearItem: {
        type: PasteType.URL,
        identifiers: ["text/plain"],
        hash: "h-legacy-2",
        size: 19,
        url: "https://example.com",
      },
      pasteCollection: { pasteItems: [] },
      pasteType: PasteTypeInt.URL,
      source: "Chrome",
      size: 19,
      hash: "h-legacy-2",
      pasteState: PasteState.LOADED,
      receivedAt: 1700000002000,
    });
    v1.close();

    // 2. Open with v2 schema and verify all legacy rows + new stores + unique index.
    const v2 = await openCrossPasteDb();
    expect(v2.objectStoreNames.contains(STORE_PASTES)).toBe(true);
    expect(v2.objectStoreNames.contains(STORE_CLOUD_OUTBOX)).toBe(true);
    expect(v2.objectStoreNames.contains(STORE_CLOUD_TOMBSTONES)).toBe(true);
    expect(v2.objectStoreNames.contains(STORE_CLOUD_SYNC_STATE)).toBe(true);
    expect(v2.objectStoreNames.contains(STORE_CLOUD_DEVICES)).toBe(true);

    const items = await PasteStore.getItems(0, 10);
    expect(items).toHaveLength(2);
    expect(items[0].hash).toBe("h-legacy-2");
    expect(items[1].hash).toBe("h-legacy-1");

    for (const item of items) {
      expect(item.pasteUuid).toBeDefined();
      expect(isUuidV7(item.pasteUuid!)).toBe(true);
      expect(item.remote).toBe(false);
      expect(item.originAppInstanceId).toBe("legacy-inst-1");
      const found = await PasteStore.getByUuid(item.pasteUuid!);
      expect(found?._id).toBe(item._id);
    }
    expect(items[0].pasteUuid).not.toBe(items[1].pasteUuid);

    // Unique index rejects duplicate pasteUuid inserts.
    await expect(
      PasteStore.createPasteData({
        ...items[0],
        _id: undefined,
        hash: "different-hash",
      } as PasteData),
    ).rejects.toThrow();
  });

  it("enforces version-guarded outbox updates, atomic L0 tombstones, 30-day pruning, and device presence", async () => {
    const acc = "acc-1";
    const uuid = "01950000-0000-7000-8000-000000000001";

    const id = await PasteStore.createPasteData({
      id: 100,
      appInstanceId: "inst-self",
      pasteUuid: uuid,
      remote: false,
      favorite: false,
      pasteAppearItem: {
        type: PasteType.TEXT,
        identifiers: ["text/plain"],
        hash: "h-1",
        size: 4,
        text: "test",
      },
      pasteCollection: { pasteItems: [] },
      pasteType: PasteTypeInt.TEXT,
      source: "Chrome",
      size: 4,
      hash: "h-1",
      pasteState: PasteState.LOADED,
      receivedAt: 100,
    });
    expect(id).not.toBeNull();

    // Enqueue upload and claim it in-flight.
    const enqueued = await CloudSyncStore.enqueueUpload({
      accountId: acc,
      pasteUuid: uuid,
      localPasteId: id!,
      nowMs: 1000,
    });
    expect(enqueued?.op).toBe("UPLOAD");
    const claimed = await CloudSyncStore.claimOutboxEntry(acc, uuid, 1001);
    expect(claimed?.status).toBe("in_flight");

    // Concurrent user delete overwrites outbox row with DELETE + tombstone and bumps version.
    const delEntry = await CloudSyncStore.recordLocalDeleteAndEnqueue(acc, uuid, 1005);
    expect(delEntry.op).toBe("DELETE");
    expect(delEntry.version).toBeGreaterThan(claimed!.version);
    expect(await CloudSyncStore.hasTombstone(acc, uuid)).toBe(true);

    // Stale in-flight upload MUST NOT delete or overwrite the newer DELETE entry.
    expect(
      await CloudSyncStore.completeInFlight(acc, uuid, claimed!.version),
    ).toBe(false);
    const remaining = await CloudSyncStore.listOutboxByAccount(acc);
    expect(remaining).toHaveLength(1);
    expect(remaining[0].op).toBe("DELETE");

    // Re-enqueuing an upload for a tombstoned pasteUuid is rejected.
    expect(
      await CloudSyncStore.enqueueUpload({ accountId: acc, pasteUuid: uuid, nowMs: 1010 }),
    ).toBeNull();

    // Atomic L0 remote tombstone deletes local paste, clears outbox, persists tombstone, advances lastSeq.
    const applied = await CloudSyncStore.applyRemoteTombstoneAndAdvanceSeq(
      acc,
      uuid,
      42,
      2000,
    );
    expect(applied.deletedLocalPasteId).toBe(id);
    expect(applied.lastSeq).toBe(42);
    expect(await PasteStore.getByUuid(uuid)).toBeUndefined();
    expect(await CloudSyncStore.listOutboxByAccount(acc)).toHaveLength(0);
    expect((await CloudSyncStore.getSyncState(acc))?.lastSeq).toBe(42);

    // 30-day tombstone pruning removes expired records only.
    await CloudSyncStore.upsertTombstone(acc, "01950000-0000-7000-8000-000000000099", 500_000_000_000);
    const pruned = await CloudSyncStore.pruneExpiredTombstones(
      2000 + DEFAULT_TOMBSTONE_RETENTION_MS + 1,
    );
    expect(pruned).toBe(1);
    expect(await CloudSyncStore.hasTombstone(acc, uuid)).toBe(false);
    expect(
      await CloudSyncStore.hasTombstone(acc, "01950000-0000-7000-8000-000000000099"),
    ).toBe(true);

    // Device list & presence snapshot / delta.
    await CloudSyncStore.replaceAccountDevices(
      acc,
      [
        {
          deviceId: "dev-mac",
          appInstanceId: "inst-mac",
          name: "MacBook Pro",
          platform: "macos",
          createdAt: 100,
          lastSeenAt: 100,
          online: false,
          isCurrent: false,
          isOwner: true,
          canRemove: false,
        },
        {
          deviceId: "dev-ext",
          appInstanceId: "inst-self",
          name: "Chrome on macOS",
          platform: "extension",
          createdAt: 200,
          lastSeenAt: 200,
          online: false,
          isCurrent: true,
          isOwner: false,
          canRemove: true,
        },
      ],
      3000,
    );
    const snap = await CloudSyncStore.applyPresenceSnapshot(acc, ["dev-ext"], [], 3001);
    expect(snap.find((d) => d.deviceId === "dev-ext")?.online).toBe(true);
    expect(snap.find((d) => d.deviceId === "dev-mac")?.online).toBe(false);

    const delta = await CloudSyncStore.applyPresenceDelta(
      acc,
      { deviceId: "dev-mac", online: true, lastSeenAt: 9999 },
      3002,
    );
    expect(delta?.online).toBe(true);
    expect(delta?.lastSeenAt).toBe(9999);
  });
});
