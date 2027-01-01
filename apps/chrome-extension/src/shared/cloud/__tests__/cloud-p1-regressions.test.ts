import "fake-indexeddb/auto";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  CloudBlobDownloader,
  CloudSyncEngine,
  DEFAULT_CLOUD_SYNC_SETTINGS,
  STORAGE_KEY_CLOUD_SYNC_SETTINGS,
  cloudFailed,
  cloudOk,
  createInitialSessionState,
  generateUuidV7,
  toSessionSnapshot,
  type CloudSessionSnapshot,
} from "../index";
import {
  persistPendingEmailSignIn,
  readPendingEmailSignIn,
  requestCloudSignOut,
} from "@/shared/hooks/use-cloud-state";
import {
  computePasteReloadLimit,
  requestDeletePaste,
} from "@/shared/hooks/use-paste-list";
import { PasteState, type PasteData } from "@/shared/models/paste-data";
import { PasteType, PasteTypeInt } from "@/shared/models/paste-item";
import {
  CLOUD_MAX_FILE_BYTES,
  CLOUD_MAX_IMAGE_BYTES,
} from "@/shared/paste/limits";
import {
  collectPasteItems,
  detectOversizedClipboardMedia,
} from "@/shared/paste/paste-collector";
import { BlobStore } from "@/shared/storage/blob-store";
import { CloudSyncStore } from "@/shared/storage/cloud-sync-store";
import { PasteStore } from "@/shared/storage/paste-store";

function makeSession(
  overrides: Partial<CloudSessionSnapshot> = {},
): CloudSessionSnapshot {
  return {
    ...toSessionSnapshot(createInitialSessionState()),
    ...overrides,
  };
}

describe("Cloud Side Panel P1 regression hardening", () => {
  beforeEach(async () => {
    await CloudSyncStore.clearAllCloudStores();
    await PasteStore.clear();
    await BlobStore.clear();
  });

  afterEach(async () => {
    vi.unstubAllGlobals();
    await CloudSyncStore.clearAllCloudStores();
    await PasteStore.clear();
    await BlobStore.clear();
  });

  it("P1-1 & P1-2: reports sign-out and delete failures instead of faking success", async () => {
    const sendMessage = vi.fn();
    vi.stubGlobal("chrome", {
      runtime: { sendMessage },
    });

    sendMessage.mockResolvedValueOnce({ error: "storage_clear_failed" });
    const signOutErr = await requestCloudSignOut();
    expect(signOutErr.ok).toBe(false);

    sendMessage.mockResolvedValueOnce({
      session: makeSession({ status: "LoggedOut" }),
    });
    const signOutOk = await requestCloudSignOut();
    expect(signOutOk.ok).toBe(true);

    sendMessage.mockResolvedValueOnce({
      success: false,
      error: "idb_tx_aborted",
    });
    expect(await requestDeletePaste(42)).toBe(false);

    sendMessage.mockResolvedValueOnce({ success: true });
    expect(await requestDeletePaste(42)).toBe(true);
  });

  it("P1-3: persists unexpired pending OTP challenge in session storage and auto-prunes expired entries", async () => {
    const backing: Record<string, unknown> = {};
    vi.stubGlobal("chrome", {
      storage: {
        session: {
          get: async (key: string) =>
            key in backing ? { [key]: backing[key] } : {},
          set: async (items: Record<string, unknown>) => {
            Object.assign(backing, items);
          },
          remove: async (key: string) => {
            delete backing[key];
          },
        },
      },
    });

    const now = Date.now();
    await persistPendingEmailSignIn({
      email: "user@example.com",
      challengeId: "chg-live",
      expiresAtMs: now + 300_000,
      cooldownUntilMs: now + 60_000,
    });
    const restored = await readPendingEmailSignIn();
    expect(restored?.email).toBe("user@example.com");
    expect(restored?.challengeId).toBe("chg-live");

    await persistPendingEmailSignIn({
      email: "user@example.com",
      challengeId: "chg-expired",
      expiresAtMs: now - 1_000,
      cooldownUntilMs: now - 1_000,
    });
    expect(await readPendingEmailSignIn()).toBeNull();
    expect(Object.keys(backing)).toHaveLength(0);
  });

  it("P1-4: serves already-cached cloud files locally after sign-out while still rejecting uncached remote fetches", async () => {
    const pasteUuid = generateUuidV7(Date.now());
    const fileA = new Uint8Array([1, 2, 3, 4]);
    const fileB = new Uint8Array([5, 6, 7, 8, 9]);
    await BlobStore.put("multi-hash-cached", "a.txt", fileA.buffer);
    await BlobStore.put("multi-hash-cached", "b.txt", fileB.buffer);

    const paste: PasteData = {
      id: Date.now(),
      appInstanceId: "inst-remote",
      pasteUuid,
      cloudAccountId: "acc-signed-out",
      remote: true,
      favorite: false,
      pasteAppearItem: {
        type: PasteType.FILE,
        identifiers: ["text/plain", "text/plain"],
        hash: "multi-hash-cached",
        size: fileA.byteLength + fileB.byteLength,
        count: 2,
        relativePathList: ["a.txt", "b.txt"],
        fileInfoTreeMap: {},
      },
      pasteCollection: { pasteItems: [] },
      pasteType: PasteTypeInt.FILE,
      source: "Finder",
      size: fileA.byteLength + fileB.byteLength,
      hash: "multi-hash-cached",
      pasteState: PasteState.LOADED,
      cloudBlobs: [
        {
          idx: 0,
          fileName: "a.txt",
          size: fileA.byteLength,
          sha256: "a".repeat(64),
          kind: "file",
          chunkSize: 4 * 1024 * 1024,
          status: "downloaded",
        },
        {
          idx: 1,
          fileName: "b.txt",
          size: fileB.byteLength,
          sha256: "b".repeat(64),
          kind: "file",
          chunkSize: 4 * 1024 * 1024,
          status: "downloaded",
        },
      ],
    };
    await PasteStore.createPasteData(paste);

    const browserDownloads: string[] = [];
    const downloader = new CloudBlobDownloader({
      session: {
        getSnapshot: async () => makeSession({ status: "LoggedOut", accountId: null }),
      } as never,
      syncClient: {
        getItemDownloads: vi.fn(),
      } as never,
      r2Client: {
        downloadDecryptedBlob: vi.fn(),
      } as never,
      triggerBrowserDownload: async (p) => {
        browserDownloads.push(p.fileName);
        return true;
      },
    });

    const cachedRes = await downloader.downloadForPaste(pasteUuid, {
      triggerBrowserDownload: true,
    });
    expect(cachedRes.ok).toBe(true);
    expect(browserDownloads).toEqual(["a.txt", "b.txt"]);

    // Once local cache is missing, remote download still enforces signed-in account.
    await BlobStore.deleteForPaste("multi-hash-cached");
    const uncachedRes = await downloader.downloadForPaste(pasteUuid, {
      triggerBrowserDownload: true,
    });
    expect(uncachedRes.ok).toBe(false);
    if (!uncachedRes.ok) {
      expect(uncachedRes.code).toBe("unauthorized");
    }
  });

  it("P1-5: leaves unprocessed multi-file blobs pending instead of stuck downloading on first blob HTTP 500", async () => {
    const pasteUuid = generateUuidV7(Date.now());
    const storedId = await PasteStore.createPasteData({
      id: Date.now(),
      appInstanceId: "inst-remote",
      pasteUuid,
      cloudAccountId: "acc-1",
      remote: true,
      favorite: false,
      pasteAppearItem: {
        type: PasteType.FILE,
        identifiers: ["application/pdf", "application/pdf"],
        hash: "multi-fail-hash",
        size: 4096,
        count: 2,
        relativePathList: ["first.pdf", "second.pdf"],
        fileInfoTreeMap: {},
      },
      pasteCollection: { pasteItems: [] },
      pasteType: PasteTypeInt.FILE,
      source: "Finder",
      size: 4096,
      hash: "multi-fail-hash",
      pasteState: PasteState.LOADED,
      cloudBlobs: [
        {
          idx: 0,
          fileName: "first.pdf",
          size: 2048,
          sha256: "a".repeat(64),
          kind: "file",
          chunkSize: 4 * 1024 * 1024,
          status: "pending",
        },
        {
          idx: 1,
          fileName: "second.pdf",
          size: 2048,
          sha256: "b".repeat(64),
          kind: "file",
          chunkSize: 4 * 1024 * 1024,
          status: "pending",
        },
      ],
    });
    expect(storedId).not.toBeNull();

    const downloader = new CloudBlobDownloader({
      session: {
        getSnapshot: async () =>
          makeSession({ status: "Ready", accountId: "acc-1" }),
        getContentKey: async () =>
          cloudOk({
            keyId: "k1",
            algorithm: "AES-256-GCM" as const,
            keyBytes: new Uint8Array(32).fill(9),
            createdAt: 1_700_000_000,
          }),
      } as never,
      syncClient: {
        getItemDownloads: async () =>
          cloudOk({
            blobs: [
              { idx: 0, url: "https://r2.invalid/0", cipherSize: 2100, expiresAt: 9999999999 },
              { idx: 1, url: "https://r2.invalid/1", cipherSize: 2100, expiresAt: 9999999999 },
            ],
          }),
      } as never,
      r2Client: {
        downloadDecryptedBlob: async () =>
          cloudFailed({ status: 500, code: "internal_error", message: "boom" }),
      } as never,
    });

    const res = await downloader.downloadForPaste(pasteUuid);
    expect(res.ok).toBe(false);

    const refreshed = await PasteStore.getById(storedId!);
    expect(refreshed?.cloudBlobs?.map((b) => b.status)).toEqual([
      "failed",
      "pending",
    ]);
  });

  it("P1-6: detects oversized >100 MiB files and >25 MiB images even when collectPasteItems returns null", () => {
    const hugeFileResult = {
      text: null,
      html: null,
      htmlBackgroundColor: null,
      rtf: null,
      imageDataUrl: null,
      files: [
        {
          name: "archive.zip",
          size: CLOUD_MAX_FILE_BYTES + 1024 * 1024,
          mimeType: "application/zip",
          dataUrl: null,
        },
      ],
    };
    expect(collectPasteItems(hugeFileResult)).toBeNull();
    const fileRejection = detectOversizedClipboardMedia(hugeFileResult);
    expect(fileRejection?.pasteType).toBe(PasteTypeInt.FILE);
    expect(fileRejection?.maxBytes).toBe(CLOUD_MAX_FILE_BYTES);
    expect(fileRejection?.actualBytes).toBe(CLOUD_MAX_FILE_BYTES + 1024 * 1024);

    const hugeStagedImgResult = {
      text: null,
      html: null,
      htmlBackgroundColor: null,
      rtf: null,
      imageDataUrl: null,
      stagedImage: {
        name: "huge.png",
        size: CLOUD_MAX_IMAGE_BYTES + 1024 * 1024,
        mimeType: "image/png",
        contentHash: "hash-img",
      },
      files: null,
    };
    expect(collectPasteItems(hugeStagedImgResult)).toBeNull();
    const imgRejection = detectOversizedClipboardMedia(hugeStagedImgResult);
    expect(imgRejection?.pasteType).toBe(PasteTypeInt.IMAGE);
    expect(imgRejection?.maxBytes).toBe(CLOUD_MAX_IMAGE_BYTES);
  });

  it("P1-7: serializes concurrent settings writes and avoids sync lifecycle restarts for non-enableCloudSync patches", async () => {
    const localBacking: Record<string, unknown> = {
      [STORAGE_KEY_CLOUD_SYNC_SETTINGS]: {
        ...DEFAULT_CLOUD_SYNC_SETTINGS,
        enableCloudSync: true,
        autoUploadMaxSizeMib: 45,
      },
    };
    vi.stubGlobal("chrome", {
      storage: {
        local: {
          get: async (key: string) => {
            await new Promise((r) => setTimeout(r, 5));
            return key in localBacking ? { [key]: localBacking[key] } : {};
          },
          set: async (items: Record<string, unknown>) => {
            await new Promise((r) => setTimeout(r, 5));
            Object.assign(localBacking, items);
          },
        },
      },
    });

    const refreshDevicesMock = vi.fn(async () =>
      cloudOk({ devices: [], maxDevices: 5, canManageDevices: true }),
    );
    const activeSession = makeSession({
      status: "Ready",
      accountId: "acc-settings",
      deviceId: "dev-ext",
      entitlement: {
        plan: "cloud_yearly",
        entitlementEndsAt: Math.floor(Date.now() / 1000) + 86_400 * 30,
        entitlementResolved: true,
        quota: {
          storageBytes: 5 * 1024 * 1024 * 1024,
          maxItemBytes: 100 * 1024 * 1024,
          retentionDays: 30,
        },
        usedBytes: 0,
      },
    });

    const engine = new CloudSyncEngine({
      session: {
        getSnapshot: async () => activeSession,
        refreshDevices: refreshDevicesMock,
      } as never,
    });
    const catchUpSpy = vi
      .spyOn(engine.listener, "catchUpOnce")
      .mockResolvedValue({
        examined: 0,
        lastSeq: 0,
        status: "completed",
        retryAfterSeconds: null,
      });
    const drainSpy = vi
      .spyOn(engine.outbox, "triggerDrain")
      .mockResolvedValue(0);

    // 20 rapid threshold updates must NOT trigger full sync lifecycle restarts.
    for (let i = 0; i < 20; i++) {
      await engine.updateSettings({ autoUploadMaxSizeMib: 5 + i });
    }
    expect(refreshDevicesMock).not.toHaveBeenCalled();
    expect(catchUpSpy).not.toHaveBeenCalled();
    expect(drainSpy).not.toHaveBeenCalled();

    // Concurrent slider update (10 MiB) + toggle off (enableCloudSync: false) must both survive.
    await Promise.all([
      engine.updateSettings({ autoUploadMaxSizeMib: 10 }),
      engine.updateSettings({ enableCloudSync: false }),
    ]);

    const finalSettings = await engine.getSettings();
    expect(finalSettings.autoUploadMaxSizeMib).toBe(10);
    expect(finalSettings.enableCloudSync).toBe(false);
    engine.stop();
  });

  it("P1-8: preserves loaded pagination window size across PASTE_UPDATED reloads", () => {
    expect(computePasteReloadLimit(60, true)).toBe(60);
    expect(computePasteReloadLimit(12, true)).toBe(30);
    expect(computePasteReloadLimit(60, false)).toBe(30);
  });
});
