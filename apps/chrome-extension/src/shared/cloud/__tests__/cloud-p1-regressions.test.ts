import "fake-indexeddb/auto";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  CloudBlobDownloader,
  CloudFailureCode,
  CloudSyncEngine,
  DEFAULT_CLOUD_SYNC_SETTINGS,
  STORAGE_KEY_CLOUD_SYNC_SETTINGS,
  cloudFailed,
  cloudOk,
  createInitialSessionState,
  generateUuidV7,
  toSessionSnapshot,
  type CloudSessionSnapshot,
  type CloudSyncSettings,
} from "../index";
import {
  executeGuardedStartEmailCode,
  persistPendingEmailSignIn,
  readPendingEmailSignIn,
  requestCloudSignOut,
  requestUpdateCloudSettings,
  shouldApplySettingsRevision,
  shouldInvalidatePendingSignInOnSessionChange,
} from "@/shared/hooks/use-cloud-state";
import {
  PASTE_LIST_PAGE_SIZE,
  computePasteReloadLimit,
  fetchPastesRange,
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

  it("P1-7: serializes concurrent settings writes, orders broadcasts by revision, and avoids lifecycle restarts on threshold patches", async () => {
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
          get: async (keys: string | string[]) => {
            await new Promise((r) => setTimeout(r, 5));
            const list = Array.isArray(keys) ? keys : [keys];
            const out: Record<string, unknown> = {};
            for (const k of list) {
              if (k in localBacking) out[k] = structuredClone(localBacking[k]);
            }
            return out;
          },
          set: async (items: Record<string, unknown>) => {
            await new Promise((r) => setTimeout(r, 5));
            for (const [k, v] of Object.entries(items)) {
              localBacking[k] = structuredClone(v);
            }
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

    const broadcasts: Array<{
      settings: CloudSyncSettings;
      revision: number;
    }> = [];
    const engine = new CloudSyncEngine({
      session: {
        getSnapshot: async () => activeSession,
        refreshDevices: refreshDevicesMock,
      } as never,
      onBroadcast: (msg) => {
        const record = msg as Record<string, unknown>;
        if (record?.type === "CLOUD_SYNC_SETTINGS_CHANGED") {
          broadcasts.push({
            settings: record.settings as CloudSyncSettings,
            revision: record.revision as number,
          });
        }
      },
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

    // Reset threshold to 45 and inject a delayed syncLifecycleFromSession on the toggle.
    await engine.updateSettings({ autoUploadMaxSizeMib: 45 });
    broadcasts.length = 0;
    const origSync = engine.syncLifecycleFromSession.bind(engine);
    vi.spyOn(engine, "syncLifecycleFromSession").mockImplementation(async () => {
      await new Promise((r) => setTimeout(r, 25));
      await origSync();
    });

    // Interleave master toggle (slow lifecycle) + threshold change (fast):
    // broadcasts must stay strictly ordered [45 -> 10] with monotonic revisions,
    // and UI revision guard must reject the late-resolving toggle response (45).
    const [toggleRes, thresholdRes] = await Promise.all([
      engine.updateSettingsWithRevision({ enableCloudSync: false }),
      engine.updateSettingsWithRevision({ autoUploadMaxSizeMib: 10 }),
    ]);

    const finalSettings = await engine.getSettings();
    expect(finalSettings.autoUploadMaxSizeMib).toBe(10);
    expect(finalSettings.enableCloudSync).toBe(false);
    expect(broadcasts.map((b) => b.settings.autoUploadMaxSizeMib)).toEqual([
      45,
      10,
    ]);
    expect(broadcasts[1].revision).toBeGreaterThan(broadcasts[0].revision);
    expect(thresholdRes.revision).toBeGreaterThan(toggleRes.revision);
    expect(
      shouldApplySettingsRevision(thresholdRes.revision, toggleRes.revision),
    ).toBe(false);
    expect(
      shouldApplySettingsRevision(toggleRes.revision, thresholdRes.revision),
    ).toBe(true);
    engine.stop();
  });

  it("P1-8 & R2-1: reloads multi-page history in bounded PAGE_SIZE chunks and preserves items on failure", async () => {
    expect(computePasteReloadLimit(60, true)).toBe(60);
    expect(computePasteReloadLimit(12, true)).toBe(30);
    expect(computePasteReloadLimit(60, false)).toBe(30);

    const allPastes: PasteData[] = Array.from({ length: 60 }, (_, idx) => ({
      _id: idx + 1,
      id: 1_700_000_000_000 - idx,
      appInstanceId: "inst-1",
      favorite: false,
      pasteAppearItem: {
        type: PasteType.TEXT,
        identifiers: ["public.utf8-plain-text"],
        hash: `h-${idx}`,
        size: 10,
        text: `item-${idx}`,
      },
      pasteCollection: { pasteItems: [] },
      pasteType: PasteTypeInt.TEXT,
      source: "Chrome",
      size: 10,
      hash: `h-${idx}`,
      pasteState: PasteState.LOADED,
    }));

    const calls: Array<{ offset: number; limit: number }> = [];
    let failSecondPage = false;
    vi.stubGlobal("chrome", {
      runtime: {
        sendMessage: vi.fn(async (msg: Record<string, unknown>) => {
          const offset = msg.offset as number;
          const limit = msg.limit as number;
          calls.push({ offset, limit });
          if (failSecondPage && offset > 0) {
            throw new Error("Message length exceeded maximum allowed length");
          }
          return { items: allPastes.slice(offset, offset + limit) };
        }),
      },
    });

    const okRes = await fetchPastesRange(60, { query: "", pasteType: null });
    expect(okRes).not.toBeNull();
    expect(okRes?.items).toHaveLength(60);
    expect(okRes?.hasMore).toBe(true);
    // Strictly chunked into two PAGE_SIZE (30) requests, never one 60-item IPC message.
    expect(calls).toEqual([
      { offset: 0, limit: PASTE_LIST_PAGE_SIZE },
      { offset: PASTE_LIST_PAGE_SIZE, limit: PASTE_LIST_PAGE_SIZE },
    ]);

    // When a page fails, fetchPastesRange returns null so existing items are retained.
    failSecondPage = true;
    const failedRes = await fetchPastesRange(60, { query: "", pasteType: null });
    expect(failedRes).toBeNull();
  });

  it("R2-2: ignores delayed start/resend OTP response after cancelPendingSignIn", async () => {
    const sessionBacking: Record<string, unknown> = {};
    let resolveDelayedResend!: (val: unknown) => void;
    vi.stubGlobal("chrome", {
      runtime: {
        sendMessage: vi.fn(
          () =>
            new Promise((resolve) => {
              resolveDelayedResend = resolve;
            }),
        ),
      },
      storage: {
        session: {
          get: async (key: string) =>
            key in sessionBacking ? { [key]: sessionBacking[key] } : {},
          set: async (items: Record<string, unknown>) => {
            Object.assign(sessionBacking, items);
          },
          remove: async (key: string) => {
            delete sessionBacking[key];
          },
        },
      },
    });

    let currentGen = 0;
    const pendingUpdates: unknown[] = [];
    const resendPromise = executeGuardedStartEmailCode(
      "old@example.com",
      {
        nextGeneration: () => ++currentGen,
        isCurrent: (g) => g === currentGen,
      },
      (next) => {
        pendingUpdates.push(next);
        void persistPendingEmailSignIn(next);
      },
      () => {},
    );

    // User clicks "Use a different email" -> bumps generation and clears session storage.
    currentGen += 1;
    await persistPendingEmailSignIn(null);

    // Delayed resend resolves successfully afterwards.
    resolveDelayedResend(
      cloudOk({
        challengeId: "chg-stale-old",
        retryAfterSeconds: 60,
        expiresInSeconds: 600,
      }),
    );
    const result = await resendPromise;
    expect(result.ok).toBe(false);
    if (!result.ok && result.kind === "failed") {
      expect(result.failure.code).toBe(CloudFailureCode.STALE_SIGN_IN);
    }
    expect(pendingUpdates).toHaveLength(0);
    expect(await readPendingEmailSignIn()).toBeNull();
  });

  it("R2-4: surfaces settings persistence errors via requestUpdateCloudSettings", async () => {
    const sendMessage = vi.fn();
    vi.stubGlobal("chrome", {
      runtime: { sendMessage },
    });

    sendMessage.mockResolvedValueOnce({ error: "QuotaExceededError" });
    const errRes = await requestUpdateCloudSettings({ autoUploadMaxSizeMib: 5 });
    expect(errRes.ok).toBe(false);

    sendMessage.mockResolvedValueOnce({
      settings: { ...DEFAULT_CLOUD_SYNC_SETTINGS, autoUploadMaxSizeMib: 5 },
      revision: 3,
    });
    const okRes = await requestUpdateCloudSettings({ autoUploadMaxSizeMib: 5 });
    expect(okRes.ok).toBe(true);
    if (okRes.ok) {
      expect(okRes.value.settings.autoUploadMaxSizeMib).toBe(5);
      expect(okRes.value.revision).toBe(3);
    }
  });

  it("R3-1: preserves in-flight OTP sign-in across Revoked cooldown broadcasts while invalidating fresh revocations", () => {
    // Already Revoked (or LoggedOut) receiving a cooldown broadcast must NOT cancel sign-in.
    expect(
      shouldInvalidatePendingSignInOnSessionChange("Revoked", "Revoked"),
    ).toBe(false);
    expect(
      shouldInvalidatePendingSignInOnSessionChange("LoggedOut", "LoggedOut"),
    ).toBe(false);
    expect(
      shouldInvalidatePendingSignInOnSessionChange("LoggedOut", "Revoked"),
    ).toBe(false);

    // Transitioning from an active signed-in state into Revoked or completing sign-in MUST invalidate.
    expect(
      shouldInvalidatePendingSignInOnSessionChange("Ready", "Revoked"),
    ).toBe(true);
    expect(
      shouldInvalidatePendingSignInOnSessionChange("SignedInNoPlan", "Revoked"),
    ).toBe(true);
    expect(
      shouldInvalidatePendingSignInOnSessionChange("Revoked", "Ready"),
    ).toBe(true);
    expect(
      shouldInvalidatePendingSignInOnSessionChange("LoggedOut", "SignedInNoPlan"),
    ).toBe(true);
  });
});
