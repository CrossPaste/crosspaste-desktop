import "fake-indexeddb/auto";
import { describe, expect, it } from "vitest";
import {
  DEFAULT_CLOUD_STORAGE_QUOTA_BYTES,
  DEFAULT_CLOUD_SYNC_SETTINGS,
  CloudFailureCode,
  clampAutoUploadMaxSizeMib,
  computeRemainingDays,
  computeStorageUsage,
  createInitialSessionState,
  deriveSubscriptionBadgeState,
  formatCloudNotice,
  formatEntitlementEndDate,
  formatPlatformDisplayName,
  getAvatarInitial,
  isCloudDeletablePaste,
  mapAuthStartFailureKey,
  mapAuthVerifyFailureKey,
  mapDeviceRemoveFailureKey,
  normalizePlatformKind,
  resolvePasteOrigin,
  resolveSidePanelLinkStatus,
  sortCloudDevices,
  toSessionSnapshot,
  type CloudDevice,
  type CloudSessionSnapshot,
} from "../index";
import { INITIAL_DESKTOP_CONFLICT_STATE } from "@/shared/conflict/desktop-conflict-types";
import { buildTranslator } from "@/shared/i18n/i18n-core";
import type { PasteData } from "@/shared/models/paste-data";
import { PasteType, PasteTypeInt } from "@/shared/models/paste-item";

function makeSession(
  overrides: Partial<CloudSessionSnapshot> = {},
): CloudSessionSnapshot {
  return {
    ...toSessionSnapshot(createInitialSessionState()),
    ...overrides,
  };
}

function makeDevice(overrides: Partial<CloudDevice> = {}): CloudDevice {
  return {
    deviceId: "dev-1",
    appInstanceId: "inst-1",
    name: "MacBook Pro",
    platform: "macos",
    createdAt: 1_700_000_000,
    lastSeenAt: 1_700_001_000,
    online: false,
    isCurrent: false,
    isOwner: false,
    canRemove: true,
    ...overrides,
  };
}

function makePaste(overrides: Partial<PasteData> = {}): PasteData {
  return {
    _id: 1,
    id: 1_700_000_000_000,
    appInstanceId: "inst-local",
    favorite: false,
    pasteAppearItem: {
      type: PasteType.TEXT,
      identifiers: ["public.utf8-plain-text"],
      hash: "h1",
      size: 5,
      text: "hello",
    },
    pasteCollection: { pasteItems: [] },
    pasteType: PasteTypeInt.TEXT,
    source: "Chrome",
    size: 5,
    hash: "h1",
    pasteState: 1,
    receivedAt: 1_700_000_000_000,
    ...overrides,
  };
}

describe("Cloud Side Panel view-model helpers", () => {
  const t = buildTranslator("en");
  const nowMs = Date.UTC(2027, 0, 10, 0, 0, 0);
  const nowSecs = Math.floor(nowMs / 1000);

  it("classifies subscription badge states accurately (active / expired / unsubscribed)", () => {
    const activeMonthly = makeSession({
      status: "Ready",
      entitlement: {
        plan: "cloud_monthly",
        entitlementEndsAt: nowSecs + 86_400 * 10,
        entitlementResolved: true,
        quota: { storageBytes: 5_368_709_120, maxItemBytes: 104_857_600, retentionDays: 30 },
        usedBytes: 1024,
      },
    });
    expect(deriveSubscriptionBadgeState(activeMonthly, nowMs)).toBe("active");
    expect(computeRemainingDays(activeMonthly, nowMs)).toBe(10);
    expect(formatEntitlementEndDate(activeMonthly.entitlement.entitlementEndsAt)).toBe(
      "2027-01-20",
    );

    const lifetime = makeSession({
      status: "Ready",
      entitlement: {
        plan: "cloud_lifetime",
        entitlementEndsAt: null,
        entitlementResolved: true,
        quota: { storageBytes: 5_368_709_120, maxItemBytes: 104_857_600, retentionDays: 30 },
        usedBytes: 0,
      },
    });
    expect(deriveSubscriptionBadgeState(lifetime, nowMs)).toBe("active");
    expect(computeRemainingDays(lifetime, nowMs)).toBeNull();

    const expired = makeSession({
      status: "SignedInNoPlan",
      entitlement: {
        plan: "none",
        entitlementEndsAt: nowSecs - 3600,
        entitlementResolved: true,
        quota: { storageBytes: 5_368_709_120, maxItemBytes: 104_857_600, retentionDays: 30 },
        usedBytes: 0,
      },
    });
    expect(deriveSubscriptionBadgeState(expired, nowMs)).toBe("expired");

    const unsubscribed = makeSession({
      status: "SignedInNoPlan",
      entitlement: {
        plan: "none",
        entitlementEndsAt: null,
        entitlementResolved: true,
        quota: { storageBytes: 0, maxItemBytes: 0, retentionDays: 0 },
        usedBytes: 0,
      },
    });
    expect(deriveSubscriptionBadgeState(unsubscribed, nowMs)).toBe("unsubscribed");
  });

  it("computes 5 GB storage usage meter ratios and warning/critical thresholds", () => {
    const fallback = computeStorageUsage(0, 0);
    expect(fallback.quotaBytes).toBe(DEFAULT_CLOUD_STORAGE_QUOTA_BYTES);
    expect(fallback.ratio).toBe(0);
    expect(fallback.label).toBe("0 B / 5.0 GB");

    const warn = computeStorageUsage(4.2 * 1024 ** 3, 5 * 1024 ** 3);
    expect(warn.isWarning).toBe(true);
    expect(warn.isCritical).toBe(false);
    expect(warn.percent).toBe(84);

    const crit = computeStorageUsage(4.9 * 1024 ** 3, 5 * 1024 ** 3);
    expect(crit.isWarning).toBe(false);
    expect(crit.isCritical).toBe(true);
    expect(crit.percent).toBe(98);
  });

  it("resolves pure-cloud sync link status including desktop conflict pause", () => {
    const activeSession = makeSession({
      status: "Ready",
      accountId: "acc-1",
      entitlement: {
        plan: "cloud_yearly",
        entitlementEndsAt: nowSecs + 86_400 * 30,
        entitlementResolved: true,
        quota: { storageBytes: 5_368_709_120, maxItemBytes: 104_857_600, retentionDays: 30 },
        usedBytes: 0,
      },
    });

    expect(
      resolveSidePanelLinkStatus({
        session: activeSession,
        settings: DEFAULT_CLOUD_SYNC_SETTINGS,
        linkState: "connected",
        conflictState: INITIAL_DESKTOP_CONFLICT_STATE,
        nowMs,
      }),
    ).toBe("connected");

    expect(
      resolveSidePanelLinkStatus({
        session: activeSession,
        settings: DEFAULT_CLOUD_SYNC_SETTINGS,
        linkState: "connecting",
        conflictState: INITIAL_DESKTOP_CONFLICT_STATE,
        nowMs,
      }),
    ).toBe("reconnecting");

    expect(
      resolveSidePanelLinkStatus({
        session: activeSession,
        settings: DEFAULT_CLOUD_SYNC_SETTINGS,
        linkState: "connected",
        conflictState: {
          ...INITIAL_DESKTOP_CONFLICT_STATE,
          kind: "desktop_cloud_duplicate_risk",
          desktopConnected: true,
          capturePaused: true,
          uploadPaused: true,
        },
        nowMs,
      }),
    ).toBe("paused_desktop_conflict");

    expect(
      resolveSidePanelLinkStatus({
        session: activeSession,
        settings: { ...DEFAULT_CLOUD_SYNC_SETTINGS, enableCloudSync: false },
        linkState: "connected",
        conflictState: INITIAL_DESKTOP_CONFLICT_STATE,
        nowMs,
      }),
    ).toBe("inactive");
  });

  it("maps auth and device management failures to the right i18n keys", () => {
    expect(
      mapAuthStartFailureKey({
        status: null,
        code: null,
        message: "network error",
        retryAfterSeconds: null,
      }),
    ).toBe("account_network_error");
    expect(
      mapAuthStartFailureKey({
        status: 429,
        code: CloudFailureCode.RATE_LIMITED,
        message: null,
        retryAfterSeconds: 60,
      }),
    ).toBe("account_email_rate_limited");
    expect(
      mapAuthVerifyFailureKey({
        status: 401,
        code: CloudFailureCode.UNAUTHORIZED,
        message: null,
        retryAfterSeconds: null,
      }),
    ).toBe("account_email_code_invalid");
    expect(
      mapAuthVerifyFailureKey({
        status: null,
        code: CloudFailureCode.SESSION_PERSIST_FAILED,
        message: "disk full",
        retryAfterSeconds: null,
      }),
    ).toBe("account_sign_in_save_failed");
    expect(
      mapDeviceRemoveFailureKey({
        status: 403,
        code: CloudFailureCode.DEVICE_MANAGE_FORBIDDEN,
        message: null,
        retryAfterSeconds: null,
      }),
    ).toBe("account_device_manage_owner_only");
  });

  it("sorts devices deterministically and normalizes platform icons/names", () => {
    const sorted = sortCloudDevices([
      makeDevice({ deviceId: "old", name: "Linux Box", platform: "linux", online: false, lastSeenAt: 100 }),
      makeDevice({ deviceId: "cur", name: "Chrome", platform: "extension", isCurrent: true, online: true }),
      makeDevice({ deviceId: "on", name: "iPhone", platform: "ios", online: true, lastSeenAt: 50 }),
      makeDevice({ deviceId: "recent", name: "Windows PC", platform: "windows", online: false, lastSeenAt: 200 }),
    ]);

    expect(sorted.map((d) => d.deviceId)).toEqual(["cur", "on", "recent", "old"]);
    expect(normalizePlatformKind("extension")).toBe("extension");
    expect(normalizePlatformKind("macOS")).toBe("macos");
    expect(normalizePlatformKind("Android")).toBe("android");
    expect(formatPlatformDisplayName("extension", t)).toBe("Chrome Extension");
    expect(formatPlatformDisplayName("ios", t)).toBe("iOS");
    expect(getAvatarInitial("alice@example.com")).toBe("A");
  });

  it("resolves paste origins, cloud-deletable checks, notices, and auto-upload threshold clamping", () => {
    const devices = [
      makeDevice({ deviceId: "dev-mac", appInstanceId: "mac-1", name: "MacBook Pro" }),
    ];
    const localPaste = makePaste({ remote: false, cloudSeq: 12 });
    expect(resolvePasteOrigin(localPaste, devices, t)).toEqual({
      isRemote: false,
      label: "This device",
      platformKind: "extension",
      synced: true,
    });

    const remotePaste = makePaste({
      remote: true,
      originDeviceId: "dev-mac",
      pasteUuid: "01950000-0000-7000-8000-000000000001",
      cloudAccountId: "acc-1",
    });
    expect(resolvePasteOrigin(remotePaste, devices, t)).toEqual({
      isRemote: true,
      label: "MacBook Pro",
      platformKind: "macos",
      synced: true,
    });

    const signedIn = makeSession({ status: "Ready", accountId: "acc-1" });
    const otherAcc = makeSession({ status: "Ready", accountId: "acc-2" });
    expect(isCloudDeletablePaste(remotePaste, signedIn)).toBe(true);
    expect(isCloudDeletablePaste(remotePaste, otherAcc)).toBe(false);
    expect(isCloudDeletablePaste(remotePaste, makeSession())).toBe(false);

    const quotaNotice = formatCloudNotice(
      { kind: "quota_exceeded", pasteUuid: "u1", message: null },
      t,
    );
    expect(quotaNotice.severity).toBe("error");
    expect(quotaNotice.title).toContain("quota");

    const imgLimit = formatCloudNotice(
      {
        kind: "item_too_large",
        pasteUuid: "u2",
        actualBytes: 30 * 1024 * 1024,
        maxBytes: 25 * 1024 * 1024,
        pasteType: PasteTypeInt.IMAGE,
        message: null,
      },
      t,
    );
    expect(imgLimit.title).toContain("25 MB");

    const fileLimit = formatCloudNotice(
      {
        kind: "item_too_large",
        pasteUuid: "u3",
        actualBytes: 120 * 1024 * 1024,
        maxBytes: 100 * 1024 * 1024,
        pasteType: PasteTypeInt.FILE,
        message: null,
      },
      t,
    );
    expect(fileLimit.title).toContain("100 MB");

    expect(clampAutoUploadMaxSizeMib(0)).toBe(1);
    expect(clampAutoUploadMaxSizeMib(150)).toBe(100);
    expect(clampAutoUploadMaxSizeMib(25)).toBe(25);
    expect(clampAutoUploadMaxSizeMib(undefined)).toBe(25);
  });

  it("enforces autoUploadMaxSizeMib threshold in CloudOutbox and emits auto_upload_size_exceeded notice", async () => {
    const { CloudOutbox } = await import("../cloud-outbox");
    const { CloudSyncStore } = await import("@/shared/storage/cloud-sync-store");
    const { PasteStore } = await import("@/shared/storage/paste-store");
    const { BlobStore } = await import("@/shared/storage/blob-store");
    const { generateUuidV7 } = await import("../uuidv7");

    await CloudSyncStore.clearAllCloudStores();
    await PasteStore.clear();
    await BlobStore.clear();

    const pasteUuid = generateUuidV7(Date.now());
    const fileBytes = new Uint8Array(2 * 1024 * 1024); // 2 MiB
    fileBytes.fill(0x41);
    await BlobStore.put("file-hash-2mb", "report.pdf", fileBytes.buffer);

    const storedId = await PasteStore.createPasteData({
      id: Date.now(),
      appInstanceId: "inst-local",
      pasteUuid,
      remote: false,
      favorite: false,
      pasteAppearItem: {
        type: PasteType.FILE,
        identifiers: ["application/pdf"],
        hash: "file-hash-2mb",
        size: fileBytes.byteLength,
        count: 1,
        relativePathList: ["report.pdf"],
        fileInfoTreeMap: {},
      },
      pasteCollection: { pasteItems: [] },
      pasteType: PasteTypeInt.FILE,
      source: "Chrome",
      size: fileBytes.byteLength,
      hash: "file-hash-2mb",
      pasteState: 1,
      receivedAt: Date.now(),
    });
    expect(storedId).not.toBeNull();

    const notices: unknown[] = [];
    const putCalls: unknown[] = [];
    const fakeSession = {
      getSnapshot: async () =>
        makeSession({
          status: "Ready",
          accountId: "acc-thresh",
          deviceId: "dev-ext",
          entitlement: {
            plan: "cloud_yearly",
            entitlementEndsAt: nowSecs + 86_400 * 30,
            entitlementResolved: true,
            quota: {
              storageBytes: 5 * 1024 * 1024 * 1024,
              maxItemBytes: 100 * 1024 * 1024,
              retentionDays: 30,
            },
            usedBytes: 0,
          },
        }),
      getContentKey: async () => ({
        ok: true as const,
        value: {
          keyId: "key-1",
          algorithm: "AES-256-GCM" as const,
          keyBytes: new Uint8Array(32).fill(7),
          createdAt: nowSecs,
        },
      }),
    };
    const fakeSyncClient = {
      baseUrl: "https://api.crosspastecloud.com",
      listItems: async () => ({ ok: false as const, kind: "failed" as const, failure: { status: 500, code: null, message: null, retryAfterSeconds: null } }),
      getItem: async () => ({ ok: false as const, kind: "failed" as const, failure: { status: 500, code: null, message: null, retryAfterSeconds: null } }),
      putItem: async (itemId: string) => {
        putCalls.push(itemId);
        return { ok: true as const, value: { itemId, complete: true as const, seq: 1, uploads: [] } };
      },
      patchItemManifest: async () => ({ ok: false as const, kind: "failed" as const, failure: { status: 500, code: null, message: null, retryAfterSeconds: null } }),
      completeItem: async () => ({ ok: false as const, kind: "failed" as const, failure: { status: 500, code: null, message: null, retryAfterSeconds: null } }),
      getItemDownloads: async () => ({ ok: false as const, kind: "failed" as const, failure: { status: 500, code: null, message: null, retryAfterSeconds: null } }),
      deleteItem: async () => ({ ok: true as const, value: undefined }),
    };
    const fakeR2 = {
      uploadEncryptedBlob: async () => ({ ok: false as const, kind: "failed" as const, failure: { status: 500, code: null, message: null, retryAfterSeconds: null } }),
      downloadDecryptedBlob: async () => ({ ok: false as const, kind: "failed" as const, failure: { status: 500, code: null, message: null, retryAfterSeconds: null } }),
    };

    const outbox = new CloudOutbox({
      session: fakeSession as never,
      syncClient: fakeSyncClient,
      r2Client: fakeR2,
      // Configure 1 MiB auto-upload threshold -> 2 MiB file should be skipped gracefully.
      getAutoUploadMaxBytes: async () => 1 * 1024 * 1024,
      onNotice: (n) => notices.push(n),
    });

    await CloudSyncStore.enqueueUpload({
      accountId: "acc-thresh",
      pasteUuid,
      localPasteId: storedId ?? undefined,
    });
    await outbox.drainDueOnce("acc-thresh");

    expect(putCalls).toHaveLength(0);
    expect(notices).toHaveLength(1);
    expect((notices[0] as { kind: string }).kind).toBe("auto_upload_size_exceeded");
    const remaining = await CloudSyncStore.listOutboxByAccount("acc-thresh");
    expect(remaining).toHaveLength(0);

    await CloudSyncStore.clearAllCloudStores();
    await PasteStore.clear();
    await BlobStore.clear();
  });
});
