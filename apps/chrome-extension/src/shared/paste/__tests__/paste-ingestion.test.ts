import { beforeEach, describe, expect, it, vi } from "vitest";
import { PasteState, type PasteData } from "@/shared/models/paste-data";
import { PasteType, PasteTypeInt } from "@/shared/models/paste-item";
import { CLOUD_MAX_FILE_BYTES } from "@/shared/paste/limits";

interface StoredRow extends PasteData {
  _id: number;
}

const rows = new Map<number, StoredRow>();
let nextAutoId = 1;

function createInMemoryIdb() {
  const makeCursor = (entries: StoredRow[]) => {
    let idx = 0;
    const build = (): unknown => {
      if (idx >= entries.length) return null;
      const current = entries[idx];
      return {
        value: current,
        async update(updated: StoredRow) {
          rows.set(current._id, { ...updated });
        },
        async delete() {
          rows.delete(current._id);
        },
        async continue() {
          idx++;
          return build();
        },
      };
    };
    return build();
  };

  const makeIndex = (field: "hash" | "pasteState" | "receivedAt") => ({
    async count(query?: unknown) {
      let n = 0;
      for (const row of rows.values()) {
        if (query === undefined || row[field] === query) n++;
      }
      return n;
    },
    async openCursor(query?: unknown, direction: "next" | "prev" = "next") {
      const filtered = [...rows.values()].filter((row) =>
        query == null ? true : row[field] === query,
      );
      filtered.sort((a, b) => {
        const av = a[field] ?? 0;
        const bv = b[field] ?? 0;
        const cmp = av < bv ? -1 : av > bv ? 1 : a._id - b._id;
        return direction === "prev" ? -cmp : cmp;
      });
      return makeCursor(filtered);
    },
  });

  return {
    async add(_store: string, value: PasteData) {
      const id = nextAutoId++;
      rows.set(id, { ...value, _id: id });
      return id;
    },
    async get(_store: string, id: number) {
      return rows.get(id);
    },
    async put(_store: string, value: StoredRow) {
      rows.set(value._id, { ...value });
    },
    async delete(_store: string, id: number) {
      rows.delete(id);
    },
    async clear() {
      rows.clear();
    },
    transaction() {
      return {
        store: {
          index: (name: "hash" | "pasteState" | "receivedAt") => makeIndex(name),
        },
        done: Promise.resolve(),
      };
    },
  };
}

vi.mock("idb", () => ({
  openDB: vi.fn(async () => createInMemoryIdb()),
}));

const blobMap = new Map<string, ArrayBuffer>();
vi.mock("@/shared/storage/blob-store", () => ({
  BlobStore: {
    putAll: vi.fn(async (hash: string, files: Array<{ name: string; data: ArrayBuffer }>) => {
      for (const f of files) blobMap.set(`${hash}/${f.name}`, f.data);
    }),
    get: vi.fn(async (hash: string, name: string) => blobMap.get(`${hash}/${name}`)),
    deleteForPaste: vi.fn(async (hash: string) => {
      for (const key of [...blobMap.keys()]) {
        if (key.startsWith(`${hash}/`)) blobMap.delete(key);
      }
    }),
  },
}));

import { ingestPaste } from "../paste-ingestion";
import { BlobStore } from "@/shared/storage/blob-store";

function makeFilePaste(hash: string, fileName: string, receivedAt: number, size = 16): PasteData {
  return {
    id: receivedAt,
    appInstanceId: "inst-1",
    favorite: false,
    pasteAppearItem: {
      type: PasteType.FILE,
      identifiers: ["application/octet-stream"],
      hash,
      size,
      count: 1,
      relativePathList: [fileName],
      fileInfoTreeMap: { [fileName]: { type: "file", size, hash } },
    },
    pasteCollection: { pasteItems: [] },
    pasteType: PasteTypeInt.FILE,
    source: "Chrome",
    size,
    hash,
    pasteState: PasteState.LOADED,
    receivedAt,
  };
}

function makeTextPaste(hash: string, text: string, receivedAt: number): PasteData {
  return {
    id: receivedAt,
    appInstanceId: "inst-1",
    favorite: false,
    pasteAppearItem: {
      type: PasteType.TEXT,
      identifiers: ["text/plain"],
      hash,
      size: text.length,
      text,
    },
    pasteCollection: { pasteItems: [] },
    pasteType: PasteTypeInt.TEXT,
    source: "Chrome",
    size: text.length,
    hash,
    pasteState: PasteState.LOADED,
    receivedAt,
  };
}

describe("ingestPaste deduplication, eviction, and blob safety", () => {
  beforeEach(() => {
    rows.clear();
    blobMap.clear();
    nextAutoId = 1;
    vi.clearAllMocks();
  });

  it("keeps newly written blobs when re-ingesting an existing file hash (File -> Text -> File)", async () => {
    const broadcast = vi.fn();
    const payload = new Uint8Array([1, 2, 3, 4]).buffer;

    await ingestPaste(makeFilePaste("h-file", "a.bin", 1000), broadcast, async () => {
      await BlobStore.putAll("h-file", [{ name: "a.bin", data: payload }]);
    });
    await ingestPaste(makeTextPaste("h-text", "hello", 2000), broadcast);
    await ingestPaste(makeFilePaste("h-file", "a.bin", 3000), broadcast, async () => {
      await BlobStore.putAll("h-file", [{ name: "a.bin", data: payload }]);
    });

    // Duplicate old file row was deleted; active file row and its blob remain intact.
    expect(rows.size).toBe(2);
    expect(await BlobStore.get("h-file", "a.bin")).toBeDefined();
  });

  it("does not write blobs when an oversized item is rejected", async () => {
    const broadcast = vi.fn();
    const storeBlobs = vi.fn(async () => {});

    const id = await ingestPaste(
      makeFilePaste("h-big", "huge.png", 1000, CLOUD_MAX_FILE_BYTES + 1),
      broadcast,
      storeBlobs,
    );

    expect(id).toBeNull();
    expect(storeBlobs).not.toHaveBeenCalled();
    expect(rows.size).toBe(0);
    expect(broadcast).not.toHaveBeenCalled();
  });

  it("reclaims evicted rows immediately and cleans up their unreferenced blobs", async () => {
    const broadcast = vi.fn();
    const payload = new Uint8Array([9]).buffer;

    for (let i = 0; i < 121; i++) {
      const hash = `h-${i}`;
      await ingestPaste(makeFilePaste(hash, `f-${i}.bin`, 1000 + i), broadcast, async () => {
        await BlobStore.putAll(hash, [{ name: `f-${i}.bin`, data: payload }]);
      });
    }

    // Exactly 100 active rows remain — zero hidden DELETED rows left in IndexedDB.
    expect(rows.size).toBe(100);
    expect(await BlobStore.get("h-0", "f-0.bin")).toBeUndefined();
    expect(await BlobStore.get("h-20", "f-20.bin")).toBeUndefined();
    expect(await BlobStore.get("h-21", "f-21.bin")).toBeDefined();
    expect(await BlobStore.get("h-120", "f-120.bin")).toBeDefined();
  });
});
