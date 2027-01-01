import { createHash } from "node:crypto";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  DEFAULT_CLOUD_SYNC_SETTINGS,
  type CloudDevice,
  type CloudItem,
  type CloudItemPayloadV1,
  type CloudSessionSnapshot,
  type CloudSyncSettings,
} from "@/shared/cloud";
import {
  ACCOUNT_FINGERPRINT_PREFIX,
  DESKTOP_CONFLICT_NOTIFICATION_ICON_PATH,
  DESKTOP_CONFLICT_NOTIFICATION_ID,
  computeAccountFingerprint,
  parseNativeHostMessage,
  type DesktopConflictState,
  type ExtensionStatusFrame,
} from "@/shared/conflict/desktop-conflict-types";
import { PasteTypeInt } from "@/shared/models/paste-item";
import {
  DesktopConflictManager,
  STORAGE_KEY_DESKTOP_CONFLICT_PREFS,
  STORAGE_KEY_DESKTOP_CONFLICT_SESSION,
  STORAGE_KEY_DESKTOP_CONFLICT_STATE,
  detectHostDesktopPlatform,
} from "../desktop-conflict-manager";
import {
  NATIVE_HOST_RECONNECT_ALARM,
  NATIVE_HOST_RECONNECT_ALARM_PERIOD_MINUTES,
  NativeHostClient,
} from "../native-host";

function makeSession(overrides: Partial<CloudSessionSnapshot> = {}): CloudSessionSnapshot {
  return {
    status: "Ready",
    accountId: "acc_secret_01HXYZ",
    deviceId: "dev_ext_1",
    email: "user@example.com",
    entitlement: {
      plan: "cloud_monthly",
      entitlementEndsAt: null,
      entitlementResolved: true,
      quota: {
        storageBytes: 1024 * 1024 * 1024,
        maxItemBytes: 100 * 1024 * 1024,
        retentionDays: 30,
      },
      usedBytes: 0,
    },
    canDeleteAccount: true,
    lastCheckedAt: 1000,
    revokedReason: null,
    revokedAt: null,
    resendCooldownUntil: null,
    resendCooldownEmail: null,
    ...overrides,
  };
}

function makeSignedOutSession(): CloudSessionSnapshot {
  return makeSession({
    status: "LoggedOut",
    accountId: null,
    deviceId: null,
    email: null,
    entitlement: {
      plan: "none",
      entitlementEndsAt: null,
      entitlementResolved: false,
      quota: { storageBytes: 0, maxItemBytes: 0, retentionDays: 0 },
      usedBytes: 0,
    },
  });
}

function makeMockChrome(
  localStore: Record<string, unknown>,
  sessionStore: Record<string, unknown>,
) {
  const makeArea = (backing: Record<string, unknown>) => ({
    get: vi.fn(async (keys?: string | string[] | Record<string, unknown> | null) => {
      if (keys == null) return { ...backing };
      const list =
        typeof keys === "string"
          ? [keys]
          : Array.isArray(keys)
            ? keys
            : Object.keys(keys);
      const out: Record<string, unknown> = {};
      for (const k of list) {
        if (k in backing) out[k] = backing[k];
      }
      return out;
    }),
    set: vi.fn(async (items: Record<string, unknown>) => {
      Object.assign(backing, items);
    }),
    remove: vi.fn(async (keys: string | string[]) => {
      for (const k of Array.isArray(keys) ? keys : [keys]) {
        delete backing[k];
      }
    }),
  });

  const badgeText = vi.fn(async () => {});
  const badgeBg = vi.fn(async () => {});
  const badgeTextColor = vi.fn(async () => {});
  const actionTitle = vi.fn(async () => {});
  const notifCreate = vi.fn(
    async (_id: string, _opts: { iconUrl?: string; title?: string; message?: string }) =>
      DESKTOP_CONFLICT_NOTIFICATION_ID,
  );
  const notifClear = vi.fn(async () => true);
  const alarmsCreate = vi.fn(async () => {});
  const alarmsGet = vi.fn(async () => undefined);
  const alarmsClear = vi.fn(async () => true);

  vi.stubGlobal("chrome", {
    storage: {
      local: makeArea(localStore),
      session: makeArea(sessionStore),
    },
    runtime: {
      id: "aajpcfbdbnaidaaljamjpmmjcfebhmlh",
      getURL: vi.fn((p: string) => `chrome-extension://aajpcfbdbnaidaaljamjpmmjcfebhmlh/${p}`),
      getPlatformInfo: vi.fn(async () => ({ os: "mac", arch: "arm64" })),
    },
    action: {
      setBadgeText: badgeText,
      setBadgeBackgroundColor: badgeBg,
      setBadgeTextColor: badgeTextColor,
      setTitle: actionTitle,
    },
    notifications: {
      create: notifCreate,
      clear: notifClear,
    },
    alarms: {
      create: alarmsCreate,
      get: alarmsGet,
      clear: alarmsClear,
    },
  });

  return {
    badgeText,
    badgeBg,
    badgeTextColor,
    actionTitle,
    notifCreate,
    notifClear,
    alarmsCreate,
    alarmsGet,
    alarmsClear,
  };
}

function makeRemotePayload(
  overrides: Partial<CloudItemPayloadV1> = {},
): CloudItemPayloadV1 {
  return {
    schemaVersion: 1,
    pasteUuid: "01950000-0000-7000-8000-000000000999",
    pasteType: PasteTypeInt.TEXT,
    size: 11,
    hash: "hash-hello-world",
    originCreateTime: 100_500,
    collection: { pasteItems: [] },
    blobs: [],
    ...overrides,
  };
}

function makeRemoteItem(overrides: Partial<CloudItem> = {}): CloudItem {
  return {
    itemId: "01950000-0000-7000-8000-000000000999",
    seq: 10,
    kind: "text",
    originDeviceId: "dev_mac_desktop_1",
    originAppInstanceId: "inst_mac_desktop_1",
    keyId: "key_1",
    cipherSize: 128,
    inlineCipher: "AAAA",
    blobCount: 0,
    createdAt: 100,
    deleted: false,
    ...overrides,
  };
}

describe("computeAccountFingerprint & parseNativeHostMessage", () => {
  it("matches Rust compute_account_fingerprint byte-for-byte", () => {
    const accountId = "acc_secret_01HXYZ";
    const expected = createHash("sha256")
      .update(`${ACCOUNT_FINGERPRINT_PREFIX}${accountId}`)
      .digest("hex")
      .slice(0, 16);

    expect(computeAccountFingerprint(accountId)).toBe(expected);
    expect(computeAccountFingerprint(`  ${accountId}  `)).toBe(expected);
    expect(computeAccountFingerprint("   ")).toBeNull();
    expect(computeAccountFingerprint(null)).toBeNull();
  });

  it("parses structured heartbeats, legacy fallback heartbeats, and rejects invalid frames", () => {
    const structured = parseNativeHostMessage(
      {
        status: "running",
        cloudSignedIn: true,
        cloudSyncEnabled: true,
        accountFingerprint: "0123456789ABCDEF",
      },
      5000,
    );
    expect(structured).toEqual({
      status: "running",
      cloudSignedIn: true,
      cloudSyncEnabled: true,
      accountFingerprint: "0123456789abcdef",
      receivedAt: 5000,
    });

    const legacy = parseNativeHostMessage({ status: "running" }, 6000);
    expect(legacy).toEqual({
      status: "running",
      cloudSignedIn: null,
      cloudSyncEnabled: null,
      accountFingerprint: null,
      receivedAt: 6000,
    });

    expect(parseNativeHostMessage({ status: "stopped" })).toBeNull();
    expect(parseNativeHostMessage({ type: "hello" })).toBeNull();
    expect(parseNativeHostMessage(null)).toBeNull();
  });

  it("maps Chrome platform info across macOS, Windows, Linux, and non-PC platforms", async () => {
    for (const [chromeOs, expected] of [
      ["mac", "macos"],
      ["win", "windows"],
      ["linux", "linux"],
      ["cros", null],
      ["android", null],
    ] as const) {
      vi.stubGlobal("chrome", {
        runtime: {
          getPlatformInfo: vi.fn(async () => ({ os: chromeOs, arch: "x86-64" })),
        },
      });
      expect(await detectHostDesktopPlatform()).toBe(expected);
    }
    vi.unstubAllGlobals();
  });
});

describe("DesktopConflictManager Level-1, Level-2, Override, and SW Restart", () => {
  beforeEach(() => {
    vi.unstubAllGlobals();
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it("covers full Level-1 matrix (cloud signed-in same/different account, unsigned desktop, exit recovery)", async () => {
    const localStore: Record<string, unknown> = { ui_language: "zh" };
    const sessionStore: Record<string, unknown> = {};
    const chromeMocks = makeMockChrome(localStore, sessionStore);

    let now = 100_000;
    let currentSession = makeSession();
    let currentSettings: CloudSyncSettings = { ...DEFAULT_CLOUD_SYNC_SETTINGS };
    const protectionTransitions: Array<{ prevPaused: boolean; nextPaused: boolean }> = [];
    const broadcasts: unknown[] = [];

    const manager = new DesktopConflictManager({
      getCloudState: async () => ({
        session: currentSession,
        settings: currentSettings,
      }),
      listAccountDevices: async () => [],
      detectHostOs: async () => "macos",
      clockMs: () => now,
      onBroadcast: (msg) => broadcasts.push(msg),
      onProtectionChanged: ({ prev, next }) => {
        protectionTransitions.push({
          prevPaused: prev.uploadPaused,
          nextPaused: next.uploadPaused,
        });
      },
    });

    await manager.hydrate();
    expect(await manager.isUploadPaused()).toBe(false);

    // 1. Desktop starts WITHOUT Cloud sign-in -> desktop_running_local, amber "!" badge, paused, notified.
    let state = await manager.onNativeHostHeartbeat({
      status: "running",
      cloudSignedIn: false,
      cloudSyncEnabled: false,
      accountFingerprint: null,
      receivedAt: now,
    });
    expect(state.kind).toBe("desktop_running_local");
    expect(state.accountMatch).toBe("none");
    expect(state.capturePaused).toBe(true);
    expect(state.uploadPaused).toBe(true);
    expect(chromeMocks.badgeText).toHaveBeenLastCalledWith({ text: "!" });
    expect(chromeMocks.badgeBg).toHaveBeenLastCalledWith({ color: "#D97706" });
    expect(chromeMocks.notifCreate).toHaveBeenCalledTimes(1);
    expect(chromeMocks.notifCreate.mock.calls[0]?.[1]?.iconUrl).toContain(
      DESKTOP_CONFLICT_NOTIFICATION_ICON_PATH,
    );

    // 2. Desktop signs into SAME cloud account & enables cloud sync -> escalates to desktop_cloud_duplicate_risk!
    now += 2_000; // within 30s throttle, but escalation from local -> cloud_duplicate_risk notifies immediately
    const sameFp = computeAccountFingerprint(currentSession.accountId)!;
    state = await manager.onNativeHostHeartbeat({
      status: "running",
      cloudSignedIn: true,
      cloudSyncEnabled: true,
      accountFingerprint: sameFp,
      receivedAt: now,
    });
    expect(state.kind).toBe("desktop_cloud_duplicate_risk");
    expect(state.accountMatch).toBe("same");
    expect(state.capturePaused).toBe(true);
    expect(state.uploadPaused).toBe(true);
    expect(chromeMocks.badgeBg).toHaveBeenLastCalledWith({ color: "#DC2626" });
    expect(chromeMocks.notifCreate).toHaveBeenCalledTimes(2);

    // 3. Desktop switches to DIFFERENT cloud account with cloud sync enabled -> still desktop_cloud_duplicate_risk with accountMatch="different" and stays paused.
    now += 2_000;
    const diffFp = computeAccountFingerprint("acc_other_99999")!;
    state = await manager.onNativeHostHeartbeat({
      status: "running",
      cloudSignedIn: true,
      cloudSyncEnabled: true,
      accountFingerprint: diffFp,
      receivedAt: now,
    });
    expect(state.kind).toBe("desktop_cloud_duplicate_risk");
    expect(state.accountMatch).toBe("different");
    expect(state.uploadPaused).toBe(true);
    // Same episode key -> throttled, no duplicate notification spam.
    expect(chromeMocks.notifCreate).toHaveBeenCalledTimes(2);

    // 4. Desktop exits -> clears conflict, clears badge & notification, resumes capture & upload!
    now += 5_000;
    state = await manager.onNativeHostDisconnected();
    expect(state.kind).toBe("none");
    expect(state.desktopConnected).toBe(false);
    expect(state.capturePaused).toBe(false);
    expect(state.uploadPaused).toBe(false);
    expect(chromeMocks.badgeText).toHaveBeenLastCalledWith({ text: "" });
    expect(chromeMocks.notifClear).toHaveBeenCalledWith(
      DESKTOP_CONFLICT_NOTIFICATION_ID,
    );
    expect(protectionTransitions).toEqual([
      { prevPaused: false, nextPaused: true },
      { prevPaused: true, nextPaused: false },
    ]);

    // 5. Extension signed out while Desktop is running -> desktop_running_local & paused.
    currentSession = makeSignedOutSession();
    now += 40_000;
    state = await manager.onNativeHostHeartbeat({
      status: "running",
      cloudSignedIn: true,
      cloudSyncEnabled: true,
      accountFingerprint: sameFp,
      receivedAt: now,
    });
    expect(state.kind).toBe("desktop_running_local");
    expect(state.extensionCloudSignedIn).toBe(false);
    expect(state.uploadPaused).toBe(true);
    // >30s after previous notification & new episode -> notifies once again.
    expect(chromeMocks.notifCreate).toHaveBeenCalledTimes(3);
  });

  it("supports explicit user override persisted in chrome.storage.local", async () => {
    const localStore: Record<string, unknown> = {};
    const sessionStore: Record<string, unknown> = {};
    const chromeMocks = makeMockChrome(localStore, sessionStore);

    const session = makeSession();
    const fp = computeAccountFingerprint(session.accountId)!;

    const manager = new DesktopConflictManager({
      getCloudState: async () => ({
        session,
        settings: { ...DEFAULT_CLOUD_SYNC_SETTINGS },
      }),
      listAccountDevices: async () => [],
      detectHostOs: async () => "macos",
      clockMs: () => 200_000,
    });

    await manager.onNativeHostHeartbeat({
      status: "running",
      cloudSignedIn: true,
      cloudSyncEnabled: true,
      accountFingerprint: fp,
      receivedAt: 200_000,
    });
    expect(await manager.isUploadPaused()).toBe(true);

    // User confirms secondary dialog -> override enabled, upload & capture unpaused while warning & badge stay visible.
    let state = await manager.setAllowSyncDespiteConflict(true);
    expect(state.kind).toBe("desktop_cloud_duplicate_risk");
    expect(state.allowSyncDespiteConflict).toBe(true);
    expect(state.capturePaused).toBe(false);
    expect(state.uploadPaused).toBe(false);
    expect(chromeMocks.badgeText).toHaveBeenLastCalledWith({ text: "!" });
    expect(localStore[STORAGE_KEY_DESKTOP_CONFLICT_PREFS]).toMatchObject({
      allowSyncDespiteConflict: true,
    });

    // Restoring protection pauses immediately.
    state = await manager.setAllowSyncDespiteConflict(false);
    expect(state.allowSyncDespiteConflict).toBe(false);
    expect(state.capturePaused).toBe(true);
    expect(state.uploadPaused).toBe(true);
  });

  it("detects Level-2 same-OS same-hash short-window duplicates (both orders) and honors 'another PC' whitelist", async () => {
    const localStore: Record<string, unknown> = {};
    const sessionStore: Record<string, unknown> = {};
    const chromeMocks = makeMockChrome(localStore, sessionStore);

    let now = 1_700_000_000_000;
    const session = makeSession();
    const devices: CloudDevice[] = [
      {
        deviceId: "dev_mac_desktop_1",
        appInstanceId: "inst_mac_1",
        name: "MacBook Pro",
        platform: "macos",
        createdAt: 1,
        lastSeenAt: 100,
        online: true,
        isCurrent: false,
        isOwner: true,
        canRemove: true,
      },
      {
        deviceId: "dev_win_desktop_1",
        appInstanceId: "inst_win_1",
        name: "Windows Workstation",
        platform: "windows",
        createdAt: 1,
        lastSeenAt: 100,
        online: true,
        isCurrent: false,
        isOwner: false,
        canRemove: true,
      },
      {
        deviceId: "dev_iphone_1",
        appInstanceId: "inst_ios_1",
        name: "iPhone",
        platform: "ios",
        createdAt: 1,
        lastSeenAt: 100,
        online: true,
        isCurrent: false,
        isOwner: false,
        canRemove: true,
      },
    ];

    const manager = new DesktopConflictManager({
      getCloudState: async () => ({
        session,
        settings: { ...DEFAULT_CLOUD_SYNC_SETTINGS },
      }),
      listAccountDevices: async () => devices,
      detectHostOs: async () => "macos",
      clockMs: () => now,
    });

    await manager.hydrate();

    // 1. Local capture at t = 500_000.
    await manager.onLocalPasteCaptured({
      accountId: session.accountId!,
      hash: "hash-dup-1",
      pasteType: PasteTypeInt.TEXT,
      pasteUuid: "01950000-0000-7000-8000-000000000001",
    });

    // 1a. Same hash from Windows or iPhone on a macOS host -> MUST NOT trigger!
    now += 1_000;
    let state = await manager.onRemoteItemExamined({
      accountId: session.accountId!,
      selfDeviceId: session.deviceId!,
      item: makeRemoteItem({ originDeviceId: "dev_win_desktop_1" }),
      payload: makeRemotePayload({
        pasteUuid: "01950000-0000-7000-8000-000000000002",
        hash: "hash-dup-1",
        originCreateTime: now,
      }),
    });
    expect(state.kind).toBe("none");

    state = await manager.onRemoteItemExamined({
      accountId: session.accountId!,
      selfDeviceId: session.deviceId!,
      item: makeRemoteItem({ originDeviceId: "dev_iphone_1" }),
      payload: makeRemotePayload({
        pasteUuid: "01950000-0000-7000-8000-000000000003",
        hash: "hash-dup-1",
        originCreateTime: now,
      }),
    });
    expect(state.kind).toBe("none");

    // 1b. Historical catch-up item (originCreateTime 2 hours old) from same-OS Mac -> MUST NOT trigger!
    state = await manager.onRemoteItemExamined({
      accountId: session.accountId!,
      selfDeviceId: session.deviceId!,
      item: makeRemoteItem({ originDeviceId: "dev_mac_desktop_1" }),
      payload: makeRemotePayload({
        pasteUuid: "01950000-0000-7000-8000-000000000004",
        hash: "hash-dup-1",
        originCreateTime: now - 2 * 60 * 60 * 1000,
      }),
    });
    expect(state.kind).toBe("none");

    // 1c. Same-OS Mac desktop item within 5s with matching hash + pasteType -> TRIGGERS heuristic_duplicate_detected!
    now += 1_500; // total 2.5s after local capture
    state = await manager.onRemoteItemExamined({
      accountId: session.accountId!,
      selfDeviceId: session.deviceId!,
      item: makeRemoteItem({ originDeviceId: "dev_mac_desktop_1" }),
      payload: makeRemotePayload({
        pasteUuid: "01950000-0000-7000-8000-000000000005",
        hash: "hash-dup-1",
        originCreateTime: now - 500,
      }),
    });
    expect(state.kind).toBe("heuristic_duplicate_detected");
    expect(state.capturePaused).toBe(true);
    expect(state.uploadPaused).toBe(true);
    expect(state.heuristicMatch?.originDeviceId).toBe("dev_mac_desktop_1");
    expect(state.heuristicMatch?.originDeviceName).toBe("MacBook Pro");
    expect(chromeMocks.badgeText).toHaveBeenLastCalledWith({ text: "!" });
    expect(chromeMocks.notifCreate).toHaveBeenCalledTimes(1);

    // 2. User clicks "This is another PC (ignore)" -> whitelists dev_mac_desktop_1, clears alert & badge!
    now += 1_000;
    state = await manager.ignoreHeuristicDevice("dev_mac_desktop_1");
    expect(state.kind).toBe("none");
    expect(state.uploadPaused).toBe(false);
    expect(state.ignoredHeuristicDevices).toHaveLength(1);
    expect(state.ignoredHeuristicDevices[0].deviceId).toBe("dev_mac_desktop_1");
    expect(chromeMocks.badgeText).toHaveBeenLastCalledWith({ text: "" });

    // Future identical copy from that whitelisted Mac MUST NOT re-trigger!
    now += 1_000;
    await manager.onLocalPasteCaptured({
      accountId: session.accountId!,
      hash: "hash-dup-2",
      pasteType: PasteTypeInt.TEXT,
      pasteUuid: "01950000-0000-7000-8000-000000000006",
    });
    now += 500;
    state = await manager.onRemoteItemExamined({
      accountId: session.accountId!,
      selfDeviceId: session.deviceId!,
      item: makeRemoteItem({ originDeviceId: "dev_mac_desktop_1" }),
      payload: makeRemotePayload({
        pasteUuid: "01950000-0000-7000-8000-000000000007",
        hash: "hash-dup-2",
        originCreateTime: now,
      }),
    });
    expect(state.kind).toBe("none");

    // 3. Remove from whitelist -> Order B (desktop remote arrives BEFORE local poll) triggers immediately!
    state = await manager.unignoreHeuristicDevice("dev_mac_desktop_1");
    expect(state.ignoredHeuristicDevices).toHaveLength(0);

    now += 20_000;
    await manager.onRemoteItemExamined({
      accountId: session.accountId!,
      selfDeviceId: session.deviceId!,
      item: makeRemoteItem({ originDeviceId: "dev_mac_desktop_1" }),
      payload: makeRemotePayload({
        pasteUuid: "01950000-0000-7000-8000-000000000008",
        hash: "hash-order-b",
        originCreateTime: now,
      }),
    });
    now += 800; // Chrome 1s poll catches up 800ms after desktop uploaded
    state = await manager.onLocalPasteCaptured({
      accountId: session.accountId!,
      hash: "hash-order-b",
      pasteType: PasteTypeInt.TEXT,
      pasteUuid: "01950000-0000-7000-8000-000000000009",
    });
    expect(state.kind).toBe("heuristic_duplicate_detected");
    expect(state.uploadPaused).toBe(true);

    // 4. Outside 5s window -> does NOT trigger after dismiss.
    await manager.dismissHeuristicConflict();
    expect((await manager.getState()).kind).toBe("none");
    now += 10_000;
    await manager.onLocalPasteCaptured({
      accountId: session.accountId!,
      hash: "hash-outside-window",
      pasteType: PasteTypeInt.TEXT,
      pasteUuid: "01950000-0000-7000-8000-000000000010",
    });
    now += 5_500; // > 5000ms
    state = await manager.onRemoteItemExamined({
      accountId: session.accountId!,
      selfDeviceId: session.deviceId!,
      item: makeRemoteItem({ originDeviceId: "dev_mac_desktop_1" }),
      payload: makeRemotePayload({
        pasteUuid: "01950000-0000-7000-8000-000000000011",
        hash: "hash-outside-window",
        originCreateTime: now,
      }),
    });
    expect(state.kind).toBe("none");
  });

  it("recovers conflict state & preferences across MV3 Service Worker restart without re-notifying", async () => {
    const localStore: Record<string, unknown> = {};
    const sessionStore: Record<string, unknown> = {};
    const chromeMocks = makeMockChrome(localStore, sessionStore);

    const session = makeSession();
    const fp = computeAccountFingerprint(session.accountId)!;

    // First SW lifetime: Desktop connects -> persists to session storage and sends 1 notification.
    const sw1 = new DesktopConflictManager({
      getCloudState: async () => ({
        session,
        settings: { ...DEFAULT_CLOUD_SYNC_SETTINGS },
      }),
      listAccountDevices: async () => [],
      detectHostOs: async () => "macos",
      clockMs: () => 800_000,
    });
    await sw1.onNativeHostHeartbeat({
      status: "running",
      cloudSignedIn: true,
      cloudSyncEnabled: true,
      accountFingerprint: fp,
      receivedAt: 800_000,
    });
    expect(chromeMocks.notifCreate).toHaveBeenCalledTimes(1);
    expect(sessionStore[STORAGE_KEY_DESKTOP_CONFLICT_SESSION]).toBeDefined();
    expect(
      (sessionStore[STORAGE_KEY_DESKTOP_CONFLICT_STATE] as DesktopConflictState)
        .kind,
    ).toBe("desktop_cloud_duplicate_risk");

    // Simulate MV3 SW termination + cold restart: brand-new DesktopConflictManager instance.
    const sw2 = new DesktopConflictManager({
      getCloudState: async () => ({
        session,
        settings: { ...DEFAULT_CLOUD_SYNC_SETTINGS },
      }),
      listAccountDevices: async () => [],
      detectHostOs: async () => "macos",
      clockMs: () => 805_000,
    });
    const hydrated = await sw2.hydrate();
    expect(hydrated.kind).toBe("desktop_cloud_duplicate_risk");
    expect(hydrated.desktopConnected).toBe(true);
    expect(hydrated.uploadPaused).toBe(true);
    expect(await sw2.isUploadPaused()).toBe(true);
    expect(chromeMocks.badgeText).toHaveBeenLastCalledWith({ text: "!" });

    // Reconnecting bridge delivers same heartbeat -> stays paused, ZERO duplicate notification!
    await sw2.onNativeHostHeartbeat({
      status: "running",
      cloudSignedIn: true,
      cloudSyncEnabled: true,
      accountFingerprint: fp,
      receivedAt: 805_000,
    });
    expect(chromeMocks.notifCreate).toHaveBeenCalledTimes(1);
  });

  it("keeps the 5s heuristic window accurate and never blocks local captures during a slow >5s device refresh", async () => {
    const localStore: Record<string, unknown> = {};
    const sessionStore: Record<string, unknown> = {};
    makeMockChrome(localStore, sessionStore);

    let now = 1_700_000_000_000;
    const session = makeSession();
    let resolveDevices!: (devices: readonly CloudDevice[]) => void;
    const refreshDevicesMock = vi.fn(
      () =>
        new Promise<readonly CloudDevice[]>((resolve) => {
          resolveDevices = resolve;
        }),
    );

    const manager = new DesktopConflictManager({
      getCloudState: async () => ({
        session,
        settings: { ...DEFAULT_CLOUD_SYNC_SETTINGS },
      }),
      listAccountDevices: async () => [],
      refreshAccountDevices: refreshDevicesMock,
      detectHostOs: async () => "macos",
      clockMs: () => now,
    });
    await manager.hydrate();

    // t = 0: Remote item arrives from unknown device -> slow /v1/devices refresh starts OUTSIDE queue.
    const remotePromise = manager.onRemoteItemExamined({
      accountId: session.accountId!,
      selfDeviceId: session.deviceId!,
      item: makeRemoteItem({ originDeviceId: "dev_mac_slow_1" }),
      payload: makeRemotePayload({
        pasteUuid: "01950000-0000-7000-8000-000000000701",
        hash: "hash-slow-refresh",
        originCreateTime: now,
      }),
    });

    // t = +600ms: Local capture MUST complete immediately without blocking on the slow network fetch.
    now += 600;
    const localState = await manager.onLocalPasteCaptured({
      accountId: session.accountId!,
      hash: "hash-slow-refresh",
      pasteType: PasteTypeInt.TEXT,
      pasteUuid: "01950000-0000-7000-8000-000000000702",
      capturedAt: now,
    });
    expect(localState.kind).toBe("none");
    expect(refreshDevicesMock).toHaveBeenCalledTimes(1);

    // t = +5600ms (total 5.6s later): Device list resolves -> original event timestamps (600ms apart)
    // still match the 5s window and immediately trigger heuristic_duplicate_detected!
    now += 5_000;
    resolveDevices([
      {
        deviceId: "dev_mac_slow_1",
        appInstanceId: "inst_mac_slow_1",
        name: "Mac Studio",
        platform: "macos",
        createdAt: 1,
        lastSeenAt: 100,
        online: true,
        isCurrent: false,
        isOwner: true,
        canRemove: true,
      },
    ]);

    const finalState = await remotePromise;
    expect(finalState.kind).toBe("heuristic_duplicate_detected");
    expect(finalState.capturePaused).toBe(true);
    expect(finalState.uploadPaused).toBe(true);
    expect(finalState.heuristicMatch?.originDeviceId).toBe("dev_mac_slow_1");
  });

  it("discards stale in-flight heuristic lookup results if native desktop connected and exited meanwhile", async () => {
    const localStore: Record<string, unknown> = {};
    const sessionStore: Record<string, unknown> = {};
    makeMockChrome(localStore, sessionStore);

    let now = 1_700_000_000_000;
    const session = makeSession();
    let resolveDevices!: (devices: readonly CloudDevice[]) => void;
    const refreshDevicesMock = vi.fn(
      () =>
        new Promise<readonly CloudDevice[]>((resolve) => {
          resolveDevices = resolve;
        }),
    );

    const manager = new DesktopConflictManager({
      getCloudState: async () => ({
        session,
        settings: { ...DEFAULT_CLOUD_SYNC_SETTINGS },
      }),
      listAccountDevices: async () => [],
      refreshAccountDevices: refreshDevicesMock,
      detectHostOs: async () => "macos",
      clockMs: () => now,
    });
    await manager.hydrate();

    // Seed local capture, then trigger a remote lookup that stalls on /v1/devices.
    await manager.onLocalPasteCaptured({
      accountId: session.accountId!,
      hash: "hash-stale-gen",
      pasteType: PasteTypeInt.TEXT,
      pasteUuid: "01950000-0000-7000-8000-000000000751",
      capturedAt: now,
    });
    now += 200;
    const remotePromise = manager.onRemoteItemExamined({
      accountId: session.accountId!,
      selfDeviceId: session.deviceId!,
      item: makeRemoteItem({ originDeviceId: "dev_mac_stale_1" }),
      payload: makeRemotePayload({
        pasteUuid: "01950000-0000-7000-8000-000000000752",
        hash: "hash-stale-gen",
        originCreateTime: now,
      }),
    });
    await vi.waitFor(() => {
      expect(refreshDevicesMock).toHaveBeenCalledTimes(1);
    });

    // While /v1/devices is still in flight, native desktop connects and then exits cleanly.
    now += 300;
    await manager.onNativeHostHeartbeat({
      status: "running",
      cloudSignedIn: true,
      cloudSyncEnabled: true,
      accountFingerprint: computeAccountFingerprint(session.accountId)!,
      receivedAt: now,
    });
    now += 300;
    await manager.onNativeHostDisconnected();
    expect((await manager.getState()).kind).toBe("none");

    // Stale /v1/devices response arrives late -> MUST be discarded so extension stays resumed!
    resolveDevices([
      {
        deviceId: "dev_mac_stale_1",
        appInstanceId: "inst_mac_stale_1",
        name: "MacBook Pro",
        platform: "macos",
        createdAt: 1,
        lastSeenAt: 100,
        online: true,
        isCurrent: false,
        isOwner: true,
        canRemove: true,
      },
    ]);
    await remotePromise;

    const finalState = await manager.getState();
    expect(finalState.kind).toBe("none");
    expect(finalState.capturePaused).toBe(false);
    expect(finalState.uploadPaused).toBe(false);
  });

  it("uses accurate non-paused notification copy when manual override is enabled and clears stale notifications on toggle", async () => {
    const localStore: Record<string, unknown> = { ui_language: "en" };
    const sessionStore: Record<string, unknown> = {};
    const chromeMocks = makeMockChrome(localStore, sessionStore);

    let now = 1_700_000_000_000;
    const session = makeSession();
    const fp = computeAccountFingerprint(session.accountId)!;

    const manager = new DesktopConflictManager({
      getCloudState: async () => ({
        session,
        settings: { ...DEFAULT_CLOUD_SYNC_SETTINGS },
      }),
      listAccountDevices: async () => [
        {
          deviceId: "dev_mac_override_1",
          appInstanceId: "inst_mac_1",
          name: "MacBook Pro",
          platform: "macos",
          createdAt: 1,
          lastSeenAt: 100,
          online: true,
          isCurrent: false,
          isOwner: true,
          canRemove: true,
        },
      ],
      detectHostOs: async () => "macos",
      clockMs: () => now,
    });
    await manager.hydrate();
    await manager.setAllowSyncDespiteConflict(true);
    expect(chromeMocks.notifClear).toHaveBeenCalledWith(
      DESKTOP_CONFLICT_NOTIFICATION_ID,
    );

    // 1. Local desktop heartbeat while override is ON -> notification must NOT claim paused.
    await manager.onNativeHostHeartbeat({
      status: "running",
      cloudSignedIn: false,
      cloudSyncEnabled: false,
      accountFingerprint: null,
      receivedAt: now,
    });
    const localNotif = chromeMocks.notifCreate.mock.calls.at(-1)?.[1];
    expect(localNotif?.title).toContain("Still Syncing");
    expect(localNotif?.message?.toLowerCase()).not.toContain("paused");

    // 2. Escalate to cloud duplicate risk while override is ON -> title must NOT say "Prevented".
    now += 1_000;
    await manager.onNativeHostHeartbeat({
      status: "running",
      cloudSignedIn: true,
      cloudSyncEnabled: true,
      accountFingerprint: fp,
      receivedAt: now,
    });
    const cloudNotif = chromeMocks.notifCreate.mock.calls.at(-1)?.[1];
    expect(cloudNotif?.title).not.toContain("Prevented");
    expect(cloudNotif?.message).toContain("override is enabled");

    // 3. Disconnect native host and trigger heuristic duplicate while override is ON -> must NOT claim paused.
    await manager.onNativeHostDisconnected();
    now += 40_000;
    await manager.onLocalPasteCaptured({
      accountId: session.accountId!,
      hash: "hash-heur-override",
      pasteType: PasteTypeInt.TEXT,
      pasteUuid: "01950000-0000-7000-8000-000000000801",
      capturedAt: now,
    });
    now += 500;
    await manager.onRemoteItemExamined({
      accountId: session.accountId!,
      selfDeviceId: session.deviceId!,
      item: makeRemoteItem({ originDeviceId: "dev_mac_override_1" }),
      payload: makeRemotePayload({
        pasteUuid: "01950000-0000-7000-8000-000000000802",
        hash: "hash-heur-override",
        originCreateTime: now,
      }),
    });
    const heurNotif = chromeMocks.notifCreate.mock.calls.at(-1)?.[1];
    expect(heurNotif?.title).toContain("Still Syncing");
    expect(heurNotif?.message?.toLowerCase()).not.toContain("paused");
  });
});

describe("NativeHostClient alarm reconnect and bidirectional extension_status", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    vi.unstubAllGlobals();
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it("pushes extension_status on connect, schedules chrome.alarms on disconnect, and reconnects promptly", async () => {
    const localStore: Record<string, unknown> = {};
    const sessionStore: Record<string, unknown> = {};
    const chromeMocks = makeMockChrome(localStore, sessionStore);

    type PortCallbacks = {
      msg?: (m: unknown) => void;
      disconnect?: () => void;
      postMessage: ReturnType<typeof vi.fn>;
    };
    const ports: PortCallbacks[] = [];

    const connectNativeMock = vi.fn(() => {
      const entry: PortCallbacks = { postMessage: vi.fn() };
      ports.push(entry);
      return {
        onMessage: {
          addListener: (cb: (m: unknown) => void) => {
            entry.msg = cb;
          },
        },
        onDisconnect: {
          addListener: (cb: () => void) => {
            entry.disconnect = cb;
          },
        },
        postMessage: entry.postMessage,
        disconnect: vi.fn(),
      };
    });
    (chrome.runtime as unknown as { connectNative: unknown }).connectNative =
      connectNativeMock;

    const heartbeats: unknown[] = [];
    const disconnects: string[] = [];
    const extFrame: ExtensionStatusFrame = {
      type: "extension_status",
      cloudSyncEnabled: true,
      cloudSignedIn: true,
      accountFingerprint: "0123456789abcdef",
      extensionId: "aajpcfbdbnaidaaljamjpmmjcfebhmlh",
    };

    const client = new NativeHostClient({ clockMs: () => 1_000 });
    const initPromise = client.init({
      onHeartbeat: (hb) => {
        heartbeats.push(hb);
      },
      onDisconnected: (reason) => {
        disconnects.push(reason);
      },
      getExtensionStatus: () => extFrame,
    });

    // Initial attempt disconnects (desktop not running yet) -> schedules chrome.alarms + fast timer.
    expect(connectNativeMock).toHaveBeenCalledTimes(1);
    ports[0].disconnect?.();
    const probe = await initPromise;
    expect(probe.connected).toBe(false);
    expect(chromeMocks.alarmsCreate).toHaveBeenCalledWith(
      NATIVE_HOST_RECONNECT_ALARM,
      { periodInMinutes: NATIVE_HOST_RECONNECT_ALARM_PERIOD_MINUTES },
    );

    // Fast timer triggers reconnect in 3 seconds -> desktop is now running and sends structured heartbeat.
    await vi.advanceTimersByTimeAsync(3_000);
    expect(connectNativeMock).toHaveBeenCalledTimes(2);
    ports[1].msg?.({
      status: "running",
      cloudSignedIn: true,
      cloudSyncEnabled: true,
      accountFingerprint: "0123456789abcdef",
    });
    await vi.advanceTimersByTimeAsync(0);

    expect(client.isConnected()).toBe(true);
    expect(heartbeats).toHaveLength(1);
    expect(chromeMocks.alarmsClear).toHaveBeenCalledWith(
      NATIVE_HOST_RECONNECT_ALARM,
    );
    expect(ports[1].postMessage).toHaveBeenCalledWith(extFrame);

    // Duplicate extension_status frame is deduplicated; changed frame is sent immediately.
    client.sendExtensionStatus(extFrame);
    expect(ports[1].postMessage).toHaveBeenCalledTimes(1);

    const updatedFrame: ExtensionStatusFrame = {
      ...extFrame,
      cloudSyncEnabled: false,
    };
    client.sendExtensionStatus(updatedFrame);
    expect(ports[1].postMessage).toHaveBeenCalledTimes(2);
    expect(ports[1].postMessage).toHaveBeenLastCalledWith(updatedFrame);

    // Desktop exits -> onDisconnected fires and reconnect alarm is re-armed.
    ports[1].disconnect?.();
    await vi.advanceTimersByTimeAsync(0);
    expect(client.isConnected()).toBe(false);
    expect(disconnects).toHaveLength(1);
    expect(chromeMocks.alarmsCreate).toHaveBeenCalledTimes(2);

    client.stop();
  });
});
