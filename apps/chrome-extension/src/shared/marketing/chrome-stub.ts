import {
  getMarketingPastes,
  invalidateMarketingCache,
} from "./marketing-fixtures";
import {
  DEFAULT_CLOUD_SYNC_SETTINGS,
  cloudFailed,
  cloudOk,
  createInitialSessionState,
  isValidEmail,
  normalizeEmail,
  toSessionSnapshot,
  type CloudDevice,
  type CloudSessionSnapshot,
  type CloudSyncNotice,
  type CloudSyncSettings,
} from "@/shared/cloud";
import {
  INITIAL_DESKTOP_CONFLICT_STATE,
  type DesktopConflictState,
} from "@/shared/conflict/desktop-conflict-types";

type Listener = (
  msg: Record<string, unknown>,
  sender?: unknown,
  sendResponse?: (r: unknown) => void,
) => void | boolean;

const LANGUAGE_STORAGE_KEY = "ui_language";
const messageListeners = new Set<Listener>();

function broadcast(msg: Record<string, unknown>): void {
  for (const fn of messageListeners) {
    try {
      fn(msg);
    } catch {
      /* swallow listener errors so one bad listener doesn't break others */
    }
  }
}

const nowSecs = () => Math.floor(Date.now() / 1000);

function defaultStubDevices(): CloudDevice[] {
  const now = nowSecs();
  return [
    {
      deviceId: "dev-ext-current",
      appInstanceId: "ext-current",
      name: "Chrome on macOS",
      platform: "extension",
      clientVersion: "3.0.1",
      createdAt: now - 86400 * 14,
      lastSeenAt: now,
      online: true,
      isCurrent: true,
      isOwner: true,
      canRemove: false,
    },
    {
      deviceId: "dev-mac-studio",
      appInstanceId: "mac-studio",
      name: "MacBook Pro",
      platform: "macos",
      clientVersion: "3.0.1",
      createdAt: now - 86400 * 30,
      lastSeenAt: now - 15,
      online: true,
      isCurrent: false,
      isOwner: false,
      canRemove: true,
    },
    {
      deviceId: "dev-win-workstation",
      appInstanceId: "win-workstation",
      name: "Windows Workstation",
      platform: "windows",
      clientVersion: "3.0.1",
      createdAt: now - 86400 * 10,
      lastSeenAt: now - 3600 * 2,
      online: false,
      isCurrent: false,
      isOwner: false,
      canRemove: true,
    },
    {
      deviceId: "dev-iphone",
      appInstanceId: "ios-iphone",
      name: "iPhone 16 Pro",
      platform: "ios",
      clientVersion: "3.0.0",
      createdAt: now - 86400 * 7,
      lastSeenAt: now - 60 * 12,
      online: false,
      isCurrent: false,
      isOwner: false,
      canRemove: true,
    },
    {
      deviceId: "dev-pixel",
      appInstanceId: "android-pixel",
      name: "Pixel 9",
      platform: "android",
      clientVersion: "3.0.0",
      createdAt: now - 86400 * 4,
      lastSeenAt: now - 86400,
      online: false,
      isCurrent: false,
      isOwner: false,
      canRemove: true,
    },
  ];
}

let stubSession: CloudSessionSnapshot = toSessionSnapshot(
  createInitialSessionState(),
);
let stubSettings: CloudSyncSettings = { ...DEFAULT_CLOUD_SYNC_SETTINGS };
let stubSettingsRevision = 0;
let stubDevices: CloudDevice[] = defaultStubDevices();
let stubConflictState: DesktopConflictState = {
  ...INITIAL_DESKTOP_CONFLICT_STATE,
};
let stubNotice: CloudSyncNotice | null = null;
let stubLinkState: "disconnected" | "connecting" | "connected" = "disconnected";
let stubPendingEmail = "";
let stubCloudDemoPastes: unknown[] | null = null;
let stubFailNextDownload = false;

function buildSignedInStubSession(
  email: string,
  plan: "none" | "cloud_yearly" = "cloud_yearly",
): CloudSessionSnapshot {
  const subscribed = plan !== "none";
  return {
    status: subscribed ? "Ready" : "SignedInNoPlan",
    accountId: "acc-demo-001",
    deviceId: "dev-ext-current",
    email,
    entitlement: {
      plan,
      entitlementEndsAt: subscribed ? nowSecs() + 86400 * 180 : null,
      entitlementResolved: true,
      quota: {
        storageBytes: 5 * 1024 * 1024 * 1024,
        maxItemBytes: 100 * 1024 * 1024,
        retentionDays: 30,
      },
      usedBytes: subscribed ? Math.round(1.35 * 1024 * 1024 * 1024) : 0,
    },
    canDeleteAccount: true,
    lastCheckedAt: Date.now(),
    revokedReason: null,
    revokedAt: null,
    resendCooldownUntil: null,
    resendCooldownEmail: null,
  };
}

/** Allows interactive browser verification scripts to switch preview states cleanly. */
export const marketingCloudDebug = {
  setScenario(
    scenario:
      | "logged_out"
      | "unsubscribed"
      | "active"
      | "expired"
      | "conflict"
      | "quota_exceeded",
  ) {
    if (scenario === "logged_out") {
      stubSession = toSessionSnapshot(createInitialSessionState());
      stubLinkState = "disconnected";
      stubConflictState = { ...INITIAL_DESKTOP_CONFLICT_STATE };
      stubNotice = null;
    } else if (scenario === "unsubscribed") {
      stubSession = buildSignedInStubSession("alex@crosspaste.com", "none");
      stubLinkState = "connected";
      stubConflictState = { ...INITIAL_DESKTOP_CONFLICT_STATE };
      stubNotice = {
        kind: "subscription_required",
        pasteUuid: "01950000-0000-7000-8000-000000000001",
        message: null,
      };
    } else if (scenario === "expired") {
      stubSession = {
        ...buildSignedInStubSession("alex@crosspaste.com", "none"),
        entitlement: {
          plan: "none",
          entitlementEndsAt: nowSecs() - 86400 * 3,
          entitlementResolved: true,
          quota: {
            storageBytes: 5 * 1024 * 1024 * 1024,
            maxItemBytes: 100 * 1024 * 1024,
            retentionDays: 30,
          },
          usedBytes: Math.round(0.42 * 1024 * 1024 * 1024),
        },
      };
      stubLinkState = "disconnected";
      stubConflictState = { ...INITIAL_DESKTOP_CONFLICT_STATE };
      stubNotice = null;
    } else if (scenario === "conflict") {
      stubSession = buildSignedInStubSession("alex@crosspaste.com", "cloud_yearly");
      stubLinkState = "connected";
      stubConflictState = {
        ...INITIAL_DESKTOP_CONFLICT_STATE,
        kind: "desktop_cloud_duplicate_risk",
        desktopConnected: true,
        desktopCloudSignedIn: true,
        desktopCloudSyncEnabled: true,
        accountMatch: "same",
        capturePaused: true,
        uploadPaused: true,
      };
      stubNotice = null;
    } else if (scenario === "quota_exceeded") {
      stubSession = {
        ...buildSignedInStubSession("alex@crosspaste.com", "cloud_yearly"),
        entitlement: {
          plan: "cloud_yearly",
          entitlementEndsAt: nowSecs() + 86400 * 180,
          entitlementResolved: true,
          quota: {
            storageBytes: 5 * 1024 * 1024 * 1024,
            maxItemBytes: 100 * 1024 * 1024,
            retentionDays: 30,
          },
          usedBytes: Math.round(4.92 * 1024 * 1024 * 1024),
        },
      };
      stubLinkState = "connected";
      stubConflictState = { ...INITIAL_DESKTOP_CONFLICT_STATE };
      stubNotice = {
        kind: "quota_exceeded",
        pasteUuid: "01950000-0000-7000-8000-000000000002",
        message: null,
      };
    } else {
      stubSession = buildSignedInStubSession("alex@crosspaste.com", "cloud_yearly");
      stubLinkState = "connected";
      stubConflictState = { ...INITIAL_DESKTOP_CONFLICT_STATE };
      stubNotice = null;
    }
    stubDevices = defaultStubDevices();
    broadcast({ type: "CLOUD_SESSION_CHANGED", session: stubSession });
    broadcast({ type: "CLOUD_LINK_STATE_CHANGED", linkState: stubLinkState });
    broadcast({
      type: "CLOUD_DEVICES_UPDATED",
      devices: stubDevices,
      maxDevices: 5,
      canManageDevices: true,
    });
    broadcast({
      type: "DESKTOP_CONFLICT_CHANGED",
      conflictState: stubConflictState,
    });
    if (stubNotice) {
      broadcast({ type: "CLOUD_SYNC_NOTICE", notice: stubNotice });
    } else {
      broadcast({ type: "CLOUD_SYNC_NOTICE_CLEARED" });
    }
  },
  setCloudDemoPastes(enabled: boolean, failNextDownload = false) {
    stubFailNextDownload = failNextDownload;
    if (!enabled) {
      stubCloudDemoPastes = null;
      broadcast({ type: "PASTE_UPDATED" });
      return;
    }
    const now = Date.now();
    // 1x1 colorful SVG data URL thumbnail for instant cloud thumbnail preview
    const thumbSvg =
      "data:image/svg+xml;base64," +
      btoa(
        `<svg xmlns="http://www.w3.org/2000/svg" width="320" height="200"><defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop offset="0%" stop-color="#3B82F6"/><stop offset="100%" stop-color="#A855F7"/></linearGradient></defs><rect width="320" height="200" fill="url(#g)"/><text x="160" y="108" fill="white" font-family="sans-serif" font-size="18" text-anchor="middle">Cloud Photo Thumbnail</text></svg>`,
      );
    stubCloudDemoPastes = [
      {
        _id: 101,
        id: now - 30_000,
        appInstanceId: "mac-studio",
        originDeviceId: "dev-mac-studio",
        originAppInstanceId: "mac-studio",
        pasteUuid: "01950000-0000-7000-8000-000000000101",
        cloudAccountId: "acc-demo-001",
        cloudSeq: 41,
        remote: true,
        favorite: false,
        pasteAppearItem: {
          type: "images",
          identifiers: ["image/png"],
          hash: "cloud-img-101",
          size: 3_456_789,
          count: 1,
          relativePathList: ["design-spec.png"],
          fileInfoTreeMap: {},
        },
        pasteCollection: { pasteItems: [] },
        pasteType: 4,
        source: "Figma",
        size: 3_456_789,
        hash: "cloud-img-101",
        pasteState: 1,
        receivedAt: now - 30_000,
        thumbnailDataUrl: thumbSvg,
        cloudBlobs: [
          {
            idx: 0,
            fileName: "design-spec.png",
            size: 3_456_789,
            sha256: "demo",
            mimeType: "image/png",
            kind: "image",
            chunkSize: 4_194_304,
            status: "pending",
          },
        ],
      },
      {
        _id: 102,
        id: now - 120_000,
        appInstanceId: "win-workstation",
        originDeviceId: "dev-win-workstation",
        originAppInstanceId: "win-workstation",
        pasteUuid: "01950000-0000-7000-8000-000000000102",
        cloudAccountId: "acc-demo-001",
        cloudSeq: 40,
        remote: true,
        favorite: false,
        pasteAppearItem: {
          type: "files",
          identifiers: ["application/pdf"],
          hash: "cloud-file-102",
          size: 12_582_912,
          count: 1,
          relativePathList: ["Q1-Roadmap-2027.pdf"],
          fileInfoTreeMap: {},
        },
        pasteCollection: { pasteItems: [] },
        pasteType: 3,
        source: "Explorer",
        size: 12_582_912,
        hash: "cloud-file-102",
        pasteState: 1,
        receivedAt: now - 120_000,
        cloudBlobs: [
          {
            idx: 0,
            fileName: "Q1-Roadmap-2027.pdf",
            size: 12_582_912,
            sha256: "demo-file",
            mimeType: "application/pdf",
            kind: "file",
            chunkSize: 4_194_304,
            status: "pending",
          },
        ],
      },
      {
        _id: 103,
        id: now - 240_000,
        appInstanceId: "ios-iphone",
        originDeviceId: "dev-iphone",
        originAppInstanceId: "ios-iphone",
        pasteUuid: "01950000-0000-7000-8000-000000000103",
        cloudAccountId: "acc-demo-001",
        cloudSeq: 39,
        remote: true,
        favorite: false,
        pasteAppearItem: {
          type: "text",
          identifiers: ["public.utf8-plain-text"],
          hash: "cloud-text-103",
          size: 64,
          text: "Synced from iPhone 16 Pro via CrossPaste Cloud E2EE",
        },
        pasteCollection: { pasteItems: [] },
        pasteType: 0,
        source: "Notes",
        size: 64,
        hash: "cloud-text-103",
        pasteState: 1,
        receivedAt: now - 240_000,
      },
      {
        _id: 104,
        id: now - 360_000,
        appInstanceId: "ext-current",
        originDeviceId: "dev-ext-current",
        originAppInstanceId: "ext-current",
        pasteUuid: "01950000-0000-7000-8000-000000000104",
        cloudAccountId: "acc-demo-001",
        cloudSeq: 38,
        remote: false,
        favorite: false,
        pasteAppearItem: {
          type: "url",
          identifiers: ["public.url"],
          hash: "local-url-104",
          size: 28,
          url: "https://crosspaste.com/cloud",
        },
        pasteCollection: { pasteItems: [] },
        pasteType: 1,
        source: "Chrome",
        size: 28,
        hash: "local-url-104",
        pasteState: 1,
        receivedAt: now - 360_000,
      },
    ];
    broadcast({ type: "PASTE_UPDATED" });
  },
};

if (typeof window !== "undefined") {
  (window as unknown as Record<string, unknown>).__crosspasteMarketing =
    marketingCloudDebug;
}

async function handleSendMessage(
  message: Record<string, unknown>,
): Promise<unknown> {
  const type = message.type as string;
  switch (type) {
    case "GET_PASTES": {
      const all = (stubCloudDemoPastes as Awaited<ReturnType<typeof getMarketingPastes>>) ?? (await getMarketingPastes());
      const offset = (message.offset as number) ?? 0;
      const limit = (message.limit as number) ?? all.length;
      const query = ((message.query as string) ?? "").trim().toLowerCase();
      const pasteType = message.pasteType as number | null | undefined;
      let filtered = all;
      if (typeof pasteType === "number") {
        filtered = filtered.filter((p) => p.pasteType === pasteType);
      }
      if (query) {
        filtered = filtered.filter((p) => {
          const item = p.pasteAppearItem;
          if (!item) return false;
          if (item.type === "text")
            return item.text.toLowerCase().includes(query);
          if (item.type === "url")
            return item.url.toLowerCase().includes(query);
          if (item.type === "html")
            return item.html.toLowerCase().includes(query);
          return false;
        });
      }
      return { items: filtered.slice(offset, offset + limit) };
    }
    case "GET_PASTE_BY_ID": {
      const all =
        (stubCloudDemoPastes as Awaited<ReturnType<typeof getMarketingPastes>>) ??
        (await getMarketingPastes());
      const targetId = message.pasteId as number;
      return { item: all.find((p) => p._id === targetId) ?? null };
    }
    case "DELETE_PASTE": {
      const pasteId = message.pasteId as number;
      if (Array.isArray(stubCloudDemoPastes)) {
        stubCloudDemoPastes = stubCloudDemoPastes.filter(
          (p) => (p as { _id?: number })._id !== pasteId,
        );
        broadcast({ type: "PASTE_DELETED", pasteId });
      }
      return { success: true };
    }
    case "DOWNLOAD_FILE":
      return { success: true };
    case "GET_DESKTOP_STATUS":
      return {
        desktopConnected: stubConflictState.desktopConnected,
        conflictState: stubConflictState,
      };
    case "GET_DESKTOP_CONFLICT_STATE":
    case "RECHECK_DESKTOP_CONFLICT":
      return { conflictState: stubConflictState };
    case "SET_DESKTOP_CONFLICT_OVERRIDE": {
      const allow = Boolean(message.allow);
      stubConflictState = {
        ...stubConflictState,
        allowSyncDespiteConflict: allow,
        capturePaused: stubConflictState.kind !== "none" && !allow,
        uploadPaused: stubConflictState.kind !== "none" && !allow,
      };
      broadcast({
        type: "DESKTOP_CONFLICT_CHANGED",
        conflictState: stubConflictState,
      });
      return { conflictState: stubConflictState };
    }
    case "IGNORE_HEURISTIC_DEVICE":
    case "UNIGNORE_HEURISTIC_DEVICE":
    case "DISMISS_HEURISTIC_CONFLICT":
      stubConflictState = { ...INITIAL_DESKTOP_CONFLICT_STATE };
      broadcast({
        type: "DESKTOP_CONFLICT_CHANGED",
        conflictState: stubConflictState,
      });
      return { conflictState: stubConflictState };
    case "CLOUD_GET_SESSION":
      return { session: stubSession };
    case "CLOUD_START_EMAIL_CODE": {
      const email = normalizeEmail(String(message.email ?? ""));
      if (!isValidEmail(email)) {
        return cloudFailed({
          status: 400,
          code: "invalid_request",
          message: "invalid email address",
        });
      }
      stubPendingEmail = email;
      return cloudOk({
        challengeId: "chg-demo-001",
        retryAfterSeconds: 60,
        expiresInSeconds: 600,
      });
    }
    case "CLOUD_VERIFY_EMAIL_CODE": {
      const code = String(message.code ?? "");
      if (code === "000000") {
        return cloudFailed({
          status: 401,
          code: "unauthorized",
          message: "invalid code",
        });
      }
      const email = normalizeEmail(
        String(message.email ?? stubPendingEmail ?? "alex@crosspaste.com"),
      );
      stubSession = buildSignedInStubSession(
        email,
        email.includes("free") ? "none" : "cloud_yearly",
      );
      stubLinkState = "connected";
      broadcast({ type: "CLOUD_SESSION_CHANGED", session: stubSession });
      broadcast({ type: "CLOUD_LINK_STATE_CHANGED", linkState: stubLinkState });
      return cloudOk(stubSession);
    }
    case "CLOUD_CANCEL_SIGN_IN":
      return { cancelled: true };
    case "CLOUD_SIGN_OUT":
    case "CLOUD_DISMISS_REVOKED":
      stubSession = toSessionSnapshot(createInitialSessionState());
      stubLinkState = "disconnected";
      stubNotice = null;
      broadcast({ type: "CLOUD_SESSION_CHANGED", session: stubSession });
      return { session: stubSession };
    case "CLOUD_REFRESH_ACCOUNT":
      return cloudOk({
        accountId: stubSession.accountId ?? "acc-demo-001",
        identities: stubSession.email
          ? [{ provider: "email", subject: stubSession.email }]
          : [],
        plan: stubSession.entitlement.plan,
        entitlementEndsAt: stubSession.entitlement.entitlementEndsAt,
        entitlements: [],
        quota: stubSession.entitlement.quota,
        usedBytes: stubSession.entitlement.usedBytes,
        createdAt: nowSecs() - 86400 * 60,
        canDeleteAccount: true,
      });
    case "CLOUD_GET_DEVICES":
      return cloudOk({
        devices: stubDevices,
        maxDevices: 5,
        canManageDevices: true,
      });
    case "CLOUD_REMOVE_DEVICE": {
      const targetId = String(message.deviceId ?? "");
      stubDevices = stubDevices.filter((d) => d.deviceId !== targetId);
      broadcast({
        type: "CLOUD_DEVICES_UPDATED",
        devices: stubDevices,
        maxDevices: 5,
        canManageDevices: true,
      });
      return cloudOk(undefined);
    }
    case "CLOUD_GET_SYNC_STATUS":
      return {
        linkState: stubLinkState,
        settings: stubSettings,
        settingsRevision: stubSettingsRevision,
        lastSeq: 42,
        outboxPendingCount: 0,
        outboxFailedCount: 0,
        devices: stubSession.status === "LoggedOut" ? [] : stubDevices,
        maxDevices: 5,
        canManageDevices: true,
        lastNotice: stubNotice,
      };
    case "CLOUD_UPDATE_SYNC_SETTINGS": {
      stubSettings = {
        ...stubSettings,
        ...((message.settings as Partial<CloudSyncSettings>) ?? {}),
      };
      stubSettingsRevision += 1;
      broadcast({
        type: "CLOUD_SYNC_SETTINGS_CHANGED",
        settings: stubSettings,
        revision: stubSettingsRevision,
      });
      return { settings: stubSettings, revision: stubSettingsRevision };
    }
    case "CLOUD_SYNC_NOW":
      return { catchUp: null, outboxProcessed: 0 };
    case "CLOUD_RETRY_OUTBOX":
      return { retried: 0 };
    case "CLOUD_DISMISS_NOTICE":
      stubNotice = null;
      broadcast({ type: "CLOUD_SYNC_NOTICE_CLEARED" });
      return { dismissed: true };
    case "CLOUD_DOWNLOAD_BLOB": {
      const pasteUuid = String(message.pasteUuid ?? "");
      const blobIdx = typeof message.blobIdx === "number" ? message.blobIdx : 0;
      if (Array.isArray(stubCloudDemoPastes)) {
        const entry = stubCloudDemoPastes.find(
          (p) => (p as { pasteUuid?: string }).pasteUuid === pasteUuid,
        ) as
          | {
              cloudBlobs?: Array<{
                idx: number;
                fileName: string;
                size: number;
                status: string;
              }>;
              pasteAppearItem?: { dataUrl?: string };
              thumbnailDataUrl?: string;
            }
          | undefined;
        const blob = entry?.cloudBlobs?.find((b) => b.idx === blobIdx) ?? entry?.cloudBlobs?.[0];
        if (blob) {
          blob.status = "downloading";
          broadcast({ type: "PASTE_UPDATED" });
          broadcast({
            type: "CLOUD_BLOB_DOWNLOAD_PROGRESS",
            progress: {
              pasteUuid,
              blobIdx: blob.idx,
              loadedBytes: Math.round(blob.size * 0.45),
              totalBytes: blob.size,
            },
          });
          await new Promise((r) => setTimeout(r, 250));
          if (stubFailNextDownload) {
            stubFailNextDownload = false;
            blob.status = "failed";
            broadcast({ type: "PASTE_UPDATED" });
            return { ok: false, code: "network_error", message: "Simulated download error" };
          }
          blob.status = "downloaded";
          if (entry?.pasteAppearItem && entry.thumbnailDataUrl) {
            entry.pasteAppearItem.dataUrl = entry.thumbnailDataUrl;
          }
          broadcast({ type: "PASTE_UPDATED" });
          return { ok: true, downloadedFiles: [blob.fileName] };
        }
      }
      return {
        ok: true,
        downloadedFiles: [String(message.fileName ?? "download")],
      };
    }
    case "LOCAL_COPY":
    case "LOCAL_COPY_WRITTEN":
    case "LOCAL_COPY_CANCELLED":
    case "COPY_ITEM":
      return { success: true };
    default:
      return undefined;
  }
}

function makeStorageArea(backing: Storage): chrome.storage.StorageArea {
  const get = (
    keys?: string | string[] | Record<string, unknown> | null,
  ): Promise<Record<string, unknown>> => {
    const result: Record<string, unknown> = {};
    const collect = (k: string, fallback?: unknown) => {
      const raw = backing.getItem(k);
      if (raw !== null) {
        try {
          result[k] = JSON.parse(raw);
        } catch {
          result[k] = raw;
        }
      } else if (fallback !== undefined) {
        result[k] = fallback;
      }
    };
    if (keys == null) {
      for (let i = 0; i < backing.length; i++) {
        const k = backing.key(i);
        if (k) collect(k);
      }
    } else if (typeof keys === "string") {
      collect(keys);
    } else if (Array.isArray(keys)) {
      keys.forEach((k) => collect(k));
    } else {
      Object.entries(keys).forEach(([k, fallback]) => collect(k, fallback));
    }
    return Promise.resolve(result);
  };

  const set = (items: Record<string, unknown>): Promise<void> => {
    let languageChanged = false;
    Object.entries(items).forEach(([k, v]) => {
      if (k === LANGUAGE_STORAGE_KEY && backing === window.localStorage) {
        const prev = backing.getItem(k);
        if (prev !== JSON.stringify(v)) languageChanged = true;
      }
      backing.setItem(k, JSON.stringify(v));
    });
    if (languageChanged) {
      invalidateMarketingCache();
      broadcast({ type: "PASTE_UPDATED" });
    }
    return Promise.resolve();
  };

  const remove = (keys: string | string[]): Promise<void> => {
    const list = Array.isArray(keys) ? keys : [keys];
    list.forEach((k) => backing.removeItem(k));
    return Promise.resolve();
  };

  return { get, set, remove } as unknown as chrome.storage.StorageArea;
}

export function buildMarketingChrome(): typeof chrome {
  const stub = {
    runtime: {
      sendMessage: (message: Record<string, unknown>) =>
        handleSendMessage(message),
      onMessage: {
        addListener: (fn: Listener) => messageListeners.add(fn),
        removeListener: (fn: Listener) => messageListeners.delete(fn),
        hasListener: (fn: Listener) => messageListeners.has(fn),
      },
      getURL: (path: string) => path,
      id: "marketing-mode",
    },
    storage: {
      local: makeStorageArea(window.localStorage),
      session: makeStorageArea(window.sessionStorage),
    },
    tabs: {
      create: (props: { url?: string }) => {
        if (props.url) window.open(props.url, "_blank", "noopener");
        return Promise.resolve({} as chrome.tabs.Tab);
      },
    },
    permissions: {
      contains: () => Promise.resolve(true),
      request: () => Promise.resolve(true),
    },
  };
  return stub as unknown as typeof chrome;
}
