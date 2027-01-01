/**
 * Top-level pure-cloud bidirectional synchronization coordinator (`CloudSyncEngine`)
 * for the CrossPaste Chrome extension (MV3 Service Worker).
 *
 * Orchestrates:
 * - `CloudLink` (MV3 ~25s keepalive WebSocket + reconnect + event fan-out)
 * - `CloudOutbox` (local-only UUID v7 upload queue + R2 4 MiB streaming + DELETE tombstones)
 * - `CloudListener` (L0/L1/L1.5/L2/L3/L4 inbound pipeline + live zero-loop clipboard write)
 * - `CloudBlobDownloader` (on-demand R2 image/file download with SHA-256 verification)
 * - `chrome.alarms` 1-minute watchdog (`CLOUD_SYNC_WATCHDOG_ALARM`) to recover after SW eviction.
 */

import type { PasteData } from "@/shared/models/paste-data";
import { BlobStore } from "@/shared/storage/blob-store";
import {
  CloudSyncStore,
  type CloudDeviceRecord,
} from "@/shared/storage/cloud-sync-store";
import { PasteStore } from "@/shared/storage/paste-store";
import { CLOUD_API_BASE_URL } from "./auth-client";
import {
  CloudBlobDownloader,
  type BlobDownloadOptions,
  type BlobDownloadResult,
  type CloudBrowserDownloadParams,
} from "./blob-downloader";
import {
  CloudLink,
  type CloudLinkConfig,
  type CloudLinkEvent,
  type CloudLinkState,
  type CloudWebSocketLike,
} from "./cloud-link";
import { CloudListener, type CatchUpResult } from "./cloud-listener";
import { CloudOutbox, type CloudOutboxConfig } from "./cloud-outbox";
import type { CloudSession } from "./cloud-session";
import { ensureCloudAppInstanceId } from "./device-identity";
import type { CloudItemPayloadV1 } from "./payload";
import {
  HttpCloudR2TransferClient,
  type CloudR2TransferClient,
} from "./r2-transfer";
import {
  HttpCloudSyncClient,
  type CloudSyncClient,
} from "./sync-client";
import type { CloudThumbnailEncoder } from "./thumbnail";
import {
  DEFAULT_CLOUD_SYNC_SETTINGS,
  clampAutoUploadMaxSizeMib,
  hasCloudEntitlement,
  type CloudDeviceList,
  type CloudItem,
  type CloudSessionSnapshot,
  type CloudSyncNotice,
  type CloudSyncSettings,
} from "./types";

export const CLOUD_SYNC_WATCHDOG_ALARM = "cloud_sync_watchdog";
export const CLOUD_SYNC_WATCHDOG_PERIOD_MINUTES = 1;
export const STORAGE_KEY_CLOUD_SYNC_SETTINGS = "cloud_sync_settings";
export const STORAGE_KEY_CLOUD_SYNC_SETTINGS_REV = "cloud_sync_settings_rev";

export interface CloudSyncStatusSnapshot {
  readonly linkState: CloudLinkState;
  readonly settings: CloudSyncSettings;
  readonly settingsRevision?: number;
  readonly lastSeq: number;
  readonly outboxPendingCount: number;
  readonly outboxFailedCount: number;
  readonly devices: readonly CloudDeviceRecord[];
  readonly maxDevices: number;
  readonly canManageDevices: boolean;
  readonly lastNotice: CloudSyncNotice | null;
}

export interface CloudSyncEngineOptions {
  readonly session: CloudSession;
  readonly baseUrl?: string;
  readonly syncClient?: CloudSyncClient;
  readonly r2Client?: CloudR2TransferClient;
  readonly thumbnailEncoder?: CloudThumbnailEncoder;
  readonly webSocketFactory?: (url: string) => CloudWebSocketLike;
  readonly linkConfig?: Partial<CloudLinkConfig>;
  readonly outboxConfig?: Partial<CloudOutboxConfig>;
  readonly getAppInstanceId?: () => Promise<string>;
  readonly isUploadPaused?: () => boolean | Promise<boolean>;
  readonly isAutoWriteClipboardPaused?: () => boolean | Promise<boolean>;
  readonly writeRemoteToClipboard?: (paste: PasteData) => Promise<void>;
  readonly triggerBrowserDownload?: (
    params: CloudBrowserDownloadParams,
  ) => Promise<boolean>;
  readonly onRemoteItemExamined?: (
    item: CloudItem,
    payload: CloudItemPayloadV1,
  ) => void | Promise<void>;
  readonly onBroadcast?: (message: unknown) => void;
  readonly clockMs?: () => number;
}

export async function loadCloudSyncSettings(): Promise<CloudSyncSettings> {
  try {
    const stored = await chrome.storage.local.get(STORAGE_KEY_CLOUD_SYNC_SETTINGS);
    const raw = stored[STORAGE_KEY_CLOUD_SYNC_SETTINGS];
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
      return { ...DEFAULT_CLOUD_SYNC_SETTINGS };
    }
    const obj = raw as Partial<CloudSyncSettings>;
    return {
      enableCloudSync:
        typeof obj.enableCloudSync === "boolean"
          ? obj.enableCloudSync
          : DEFAULT_CLOUD_SYNC_SETTINGS.enableCloudSync,
      autoWriteRemoteToClipboard:
        typeof obj.autoWriteRemoteToClipboard === "boolean"
          ? obj.autoWriteRemoteToClipboard
          : DEFAULT_CLOUD_SYNC_SETTINGS.autoWriteRemoteToClipboard,
      autoDownloadOriginalImage:
        typeof obj.autoDownloadOriginalImage === "boolean"
          ? obj.autoDownloadOriginalImage
          : DEFAULT_CLOUD_SYNC_SETTINGS.autoDownloadOriginalImage,
      autoUploadMaxSizeMib: clampAutoUploadMaxSizeMib(obj.autoUploadMaxSizeMib),
    };
  } catch {
    return { ...DEFAULT_CLOUD_SYNC_SETTINGS };
  }
}

let settingsWriteQueue: Promise<void> = Promise.resolve();
let settingsRevision = 0;

async function readSettingsAndRevision(
  throwOnError = false,
): Promise<{
  settings: CloudSyncSettings;
  revision: number;
}> {
  try {
    const stored = await chrome.storage.local.get([
      STORAGE_KEY_CLOUD_SYNC_SETTINGS,
      STORAGE_KEY_CLOUD_SYNC_SETTINGS_REV,
    ]);
    const raw = stored[STORAGE_KEY_CLOUD_SYNC_SETTINGS];
    const persistedRev =
      typeof stored[STORAGE_KEY_CLOUD_SYNC_SETTINGS_REV] === "number" &&
      Number.isFinite(stored[STORAGE_KEY_CLOUD_SYNC_SETTINGS_REV])
        ? stored[STORAGE_KEY_CLOUD_SYNC_SETTINGS_REV]
        : 0;
    const rev = Math.max(settingsRevision, persistedRev);
    settingsRevision = rev;
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
      return { settings: { ...DEFAULT_CLOUD_SYNC_SETTINGS }, revision: rev };
    }
    const obj = raw as Partial<CloudSyncSettings>;
    return {
      settings: {
        enableCloudSync:
          typeof obj.enableCloudSync === "boolean"
            ? obj.enableCloudSync
            : DEFAULT_CLOUD_SYNC_SETTINGS.enableCloudSync,
        autoWriteRemoteToClipboard:
          typeof obj.autoWriteRemoteToClipboard === "boolean"
            ? obj.autoWriteRemoteToClipboard
            : DEFAULT_CLOUD_SYNC_SETTINGS.autoWriteRemoteToClipboard,
        autoDownloadOriginalImage:
          typeof obj.autoDownloadOriginalImage === "boolean"
            ? obj.autoDownloadOriginalImage
            : DEFAULT_CLOUD_SYNC_SETTINGS.autoDownloadOriginalImage,
        autoUploadMaxSizeMib: clampAutoUploadMaxSizeMib(
          obj.autoUploadMaxSizeMib,
        ),
      },
      revision: rev,
    };
  } catch (err) {
    if (throwOnError) throw err;
    return {
      settings: { ...DEFAULT_CLOUD_SYNC_SETTINGS },
      revision: settingsRevision,
    };
  }
}

async function saveCloudSyncSettingsTransition(
  patch: Partial<CloudSyncSettings>,
  onCommitted?: (committed: {
    previous: CloudSyncSettings;
    next: CloudSyncSettings;
    revision: number;
  }) => void,
): Promise<{
  previous: CloudSyncSettings;
  next: CloudSyncSettings;
  revision: number;
}> {
  const op = settingsWriteQueue.then(async () => {
    const { settings: previous, revision: prevRev } =
      await readSettingsAndRevision(true);
    const next: CloudSyncSettings = {
      enableCloudSync:
        typeof patch.enableCloudSync === "boolean"
          ? patch.enableCloudSync
          : previous.enableCloudSync,
      autoWriteRemoteToClipboard:
        typeof patch.autoWriteRemoteToClipboard === "boolean"
          ? patch.autoWriteRemoteToClipboard
          : previous.autoWriteRemoteToClipboard,
      autoDownloadOriginalImage:
        typeof patch.autoDownloadOriginalImage === "boolean"
          ? patch.autoDownloadOriginalImage
          : previous.autoDownloadOriginalImage,
      autoUploadMaxSizeMib:
        patch.autoUploadMaxSizeMib !== undefined
          ? clampAutoUploadMaxSizeMib(patch.autoUploadMaxSizeMib)
          : previous.autoUploadMaxSizeMib,
    };
    const revision = Math.max(settingsRevision, prevRev) + 1;
    await chrome.storage.local.set({
      [STORAGE_KEY_CLOUD_SYNC_SETTINGS]: next,
      [STORAGE_KEY_CLOUD_SYNC_SETTINGS_REV]: revision,
    });
    settingsRevision = revision;
    const committed = { previous, next, revision };
    onCommitted?.(committed);
    return committed;
  });
  settingsWriteQueue = op.then(
    () => undefined,
    () => undefined,
  );
  return op;
}

export async function saveCloudSyncSettings(
  patch: Partial<CloudSyncSettings>,
): Promise<CloudSyncSettings> {
  const { next } = await saveCloudSyncSettingsTransition(patch);
  return next;
}

export class CloudSyncEngine {
  readonly session: CloudSession;
  readonly syncClient: CloudSyncClient;
  readonly r2Client: CloudR2TransferClient;
  readonly link: CloudLink;
  readonly outbox: CloudOutbox;
  readonly listener: CloudListener;
  readonly blobDownloader: CloudBlobDownloader;

  private readonly onBroadcast?: (message: unknown) => void;
  private readonly clockMs: () => number;
  private activeAccountId: string | null = null;
  private lastNotice: CloudSyncNotice | null = null;
  private cachedMaxDevices = 5;
  private cachedCanManageDevices = true;

  constructor(options: CloudSyncEngineOptions) {
    this.session = options.session;
    this.onBroadcast = options.onBroadcast;
    this.clockMs = options.clockMs ?? Date.now;

    const baseUrl = options.baseUrl ?? CLOUD_API_BASE_URL;
    this.syncClient =
      options.syncClient ??
      new HttpCloudSyncClient({ session: this.session, baseUrl });
    this.r2Client = options.r2Client ?? new HttpCloudR2TransferClient();

    const broadcast = (msg: unknown) => {
      this.onBroadcast?.(msg);
    };

    this.blobDownloader = new CloudBlobDownloader({
      session: this.session,
      syncClient: this.syncClient,
      r2Client: this.r2Client,
      clockMs: this.clockMs,
      triggerBrowserDownload: options.triggerBrowserDownload,
      onBlobsReady: (hash) => broadcast({ type: "BLOBS_READY", hash }),
      onPasteUpdated: () => broadcast({ type: "PASTE_UPDATED" }),
      onPasteDeleted: (pasteId) =>
        broadcast({ type: "PASTE_DELETED", pasteId }),
      onProgress: (progress) =>
        broadcast({ type: "CLOUD_BLOB_DOWNLOAD_PROGRESS", progress }),
    });

    this.outbox = new CloudOutbox({
      session: this.session,
      syncClient: this.syncClient,
      r2Client: this.r2Client,
      thumbnailEncoder: options.thumbnailEncoder,
      config: options.outboxConfig,
      clockMs: this.clockMs,
      isUploadPaused: options.isUploadPaused,
      isCloudSyncEnabled: async () => (await loadCloudSyncSettings()).enableCloudSync,
      getAutoUploadMaxBytes: async () =>
        (await loadCloudSyncSettings()).autoUploadMaxSizeMib * 1024 * 1024,
      onNotice: (notice: CloudSyncNotice) => {
        this.recordNotice(notice);
      },
      onPasteMutated: () => broadcast({ type: "PASTE_UPDATED" }),
      onPasteDeleted: (pasteId) =>
        broadcast({ type: "PASTE_DELETED", pasteId }),
    });

    this.listener = new CloudListener({
      session: this.session,
      syncClient: this.syncClient,
      r2Client: this.r2Client,
      getAppInstanceId: options.getAppInstanceId ?? ensureCloudAppInstanceId,
      clockMs: this.clockMs,
      shouldAutoWriteClipboard: async () => {
        if (options.isAutoWriteClipboardPaused && (await options.isAutoWriteClipboardPaused())) {
          return false;
        }
        return (await loadCloudSyncSettings()).autoWriteRemoteToClipboard;
      },
      writeRemoteToClipboard: options.writeRemoteToClipboard,
      shouldAutoDownloadOriginalImage: async () =>
        (await loadCloudSyncSettings()).autoDownloadOriginalImage,
      onAutoDownloadOriginalImage: (pasteUuid) => {
        void this.blobDownloader.downloadForPaste(pasteUuid).catch(() => {});
      },
      onRemoteItemExamined: options.onRemoteItemExamined,
      onPasteUpdated: () => broadcast({ type: "PASTE_UPDATED" }),
      onPasteDeleted: (pasteId) =>
        broadcast({ type: "PASTE_DELETED", pasteId }),
    });

    this.link = new CloudLink({
      session: this.session,
      baseUrl,
      config: options.linkConfig,
      webSocketFactory: options.webSocketFactory,
      clockMs: this.clockMs,
      onStateChange: (linkState, accountId) => {
        broadcast({ type: "CLOUD_LINK_STATE_CHANGED", linkState, accountId });
        if (linkState === "connected" && accountId) {
          void this.onLinkConnected(accountId);
        }
      },
      onEvent: (event) => this.handleLinkEvent(event),
    });
  }

  /**
   * Aligns `CloudLink`, `CloudOutbox`, `CloudListener`, and the MV3 1-minute watchdog alarm
   * with the current persisted `CloudSessionSnapshot` and `CloudSyncSettings`.
   */
  async syncLifecycleFromSession(
    providedSnapshot?: CloudSessionSnapshot,
  ): Promise<void> {
    const [snapshot, settings] = await Promise.all([
      providedSnapshot ? Promise.resolve(providedSnapshot) : this.session.getSnapshot(),
      loadCloudSyncSettings(),
    ]);

    const isSignedIn =
      (snapshot.status === "Ready" || snapshot.status === "SignedInNoPlan") &&
      snapshot.accountId !== null;

    if (!isSignedIn || !snapshot.accountId) {
      this.activeAccountId = null;
      this.lastNotice = null;
      this.cachedMaxDevices = 5;
      this.cachedCanManageDevices = true;
      this.link.stop();
      this.outbox.stop();
      this.listener.stop();
      await this.clearWatchdogAlarm();
      return;
    }

    // Cancel any previous account's in-flight listener/outbox work before binding the new account.
    if (this.activeAccountId && this.activeAccountId !== snapshot.accountId) {
      this.lastNotice = null;
      this.cachedMaxDevices = 5;
      this.cachedCanManageDevices = true;
      this.link.stop();
      this.outbox.stop();
      this.listener.stop();
    }
    this.activeAccountId = snapshot.accountId;

    const isEntitled =
      snapshot.status === "Ready" &&
      hasCloudEntitlement(snapshot.entitlement.plan);
    if (isEntitled && this.lastNotice?.kind === "subscription_required") {
      this.lastNotice = null;
      this.onBroadcast?.({ type: "CLOUD_SYNC_NOTICE_CLEARED" });
    }

    if (settings.enableCloudSync) {
      await this.ensureWatchdogAlarm();
      // Keep CloudLink active while signed in (even SignedInNoPlan) so instant `plan` upgrades
      // and device revocation / presence events arrive in real time.
      this.link.start(snapshot.accountId);
      if (isEntitled) {
        void this.listener.catchUpOnce(false, snapshot.accountId);
        void this.outbox.triggerDrain(snapshot.accountId);
      } else {
        // Still drain any pending explicit DELETEs.
        void this.outbox.triggerDrain(snapshot.accountId);
      }
      void this.refreshAndStoreDevices(snapshot.accountId);
    } else {
      this.link.stop();
      this.outbox.stop();
      this.listener.stop();
      await this.clearWatchdogAlarm();
    }
  }

  /**
   * Handler for `chrome.alarms.onAlarm` (`CLOUD_SYNC_WATCHDOG_ALARM`, every 1 minute).
   * Restores session, verifies/reconnects WebSocket, catches up missed `seq` pages, and
   * drains any due outbox entries after MV3 Service Worker eviction or network hiccups.
   */
  async onWatchdogAlarm(): Promise<void> {
    const snapshot = await this.session.restoreOnWakeup();
    const settings = await loadCloudSyncSettings();

    if (
      !settings.enableCloudSync ||
      !snapshot.accountId ||
      (snapshot.status !== "Ready" && snapshot.status !== "SignedInNoPlan")
    ) {
      this.activeAccountId = null;
      this.link.stop();
      this.outbox.stop();
      this.listener.stop();
      await this.clearWatchdogAlarm();
      return;
    }

    if (this.activeAccountId && this.activeAccountId !== snapshot.accountId) {
      this.link.stop();
      this.outbox.stop();
      this.listener.stop();
    }
    this.activeAccountId = snapshot.accountId;

    this.link.ensureConnected(snapshot.accountId);

    if (
      snapshot.status === "Ready" &&
      hasCloudEntitlement(snapshot.entitlement.plan)
    ) {
      await this.listener.catchUpOnce(false, snapshot.accountId);
    }
    await this.outbox.triggerDrain(snapshot.accountId);
  }

  /** Enqueues a newly captured local paste (`remote !== true`) for cloud upload. */
  async onLocalPasteCaptured(
    paste: PasteData,
    options?: { readonly expectedAccountId?: string | null },
  ): Promise<void> {
    await this.outbox.enqueueLocalPaste(paste, options);
  }

  /**
   * Atomically deletes a local paste row along with its cloud tombstone + DELETE outbox
   * entry in a single IndexedDB transaction, cleans up unreferenced blobs only after commit,
   * and triggers background DELETE draining. Throws if the atomic IDB transaction fails.
   */
  async deleteLocalPaste(pasteId: number): Promise<boolean> {
    const snapshot = await this.session.getSnapshot();
    const activeAccountId =
      snapshot.accountId &&
      (snapshot.status === "Ready" || snapshot.status === "SignedInNoPlan")
        ? snapshot.accountId
        : null;

    const removed = await CloudSyncStore.deleteLocalPasteAtomically({
      pasteId,
      activeAccountId,
      nowMs: this.clockMs(),
    });
    if (!removed) {
      return false;
    }

    if (removed.candidateBlobHashes.length > 0) {
      const unreferenced = await PasteStore.filterUnreferencedBlobHashes(
        removed.candidateBlobHashes,
      );
      for (const h of unreferenced) {
        await BlobStore.deleteForPaste(h);
      }
    }

    if (removed.cloudDeleteAccountId && removed.cloudOutboxEntry) {
      void this.outbox.triggerDrain(removed.cloudDeleteAccountId);
    }
    this.onBroadcast?.({ type: "PASTE_DELETED", pasteId });
    return true;
  }

  /** Propagates an explicit user delete via local tombstone + `DELETE /v1/items/{pasteUuid}`. */
  async onUserDeletePaste(paste: PasteData): Promise<void> {
    if (!paste.pasteUuid) return;
    await this.outbox.enqueueUserDelete(paste.pasteUuid, paste.cloudAccountId);
  }

  /** Downloads R2 blob(s) for a cloud paste on demand. */
  async downloadBlob(
    pasteUuid: string,
    options?: BlobDownloadOptions,
  ): Promise<BlobDownloadResult> {
    return this.blobDownloader.downloadForPaste(pasteUuid, options);
  }

  /** Triggers an immediate manual catch-up, outbox drain, and device refresh. */
  async syncNow(): Promise<{ catchUp: CatchUpResult | null; outboxProcessed: number }> {
    const snapshot = await this.session.getSnapshot();
    const settings = await loadCloudSyncSettings();
    if (
      !snapshot.accountId ||
      !settings.enableCloudSync ||
      (snapshot.status !== "Ready" && snapshot.status !== "SignedInNoPlan")
    ) {
      return { catchUp: null, outboxProcessed: 0 };
    }

    this.link.ensureConnected(snapshot.accountId);
    let catchUp: CatchUpResult | null = null;
    if (
      snapshot.status === "Ready" &&
      hasCloudEntitlement(snapshot.entitlement.plan)
    ) {
      catchUp = await this.listener.catchUpOnce(false, snapshot.accountId);
    }
    const outboxProcessed = await this.outbox.triggerDrain(snapshot.accountId);
    void this.refreshAndStoreDevices(snapshot.accountId);
    return { catchUp, outboxProcessed };
  }

  /** Resets failed outbox rows to pending and drains immediately. */
  async retryFailedOutbox(): Promise<number> {
    const snapshot = await this.session.getSnapshot();
    if (!snapshot.accountId) return 0;
    const retried = await CloudSyncStore.retryFailedOutbox(
      snapshot.accountId,
      this.clockMs(),
    );
    if (retried > 0) {
      void this.outbox.triggerDrain(snapshot.accountId);
    }
    return retried;
  }

  async getSettings(): Promise<CloudSyncSettings> {
    return loadCloudSyncSettings();
  }

  async updateSettingsWithRevision(
    patch: Partial<CloudSyncSettings>,
  ): Promise<{ settings: CloudSyncSettings; revision: number }> {
    const { previous, next, revision } = await saveCloudSyncSettingsTransition(
      patch,
      ({ next: committed, revision: committedRev }) => {
        // Broadcast strictly in serialized storage commit order BEFORE awaiting
        // syncLifecycleFromSession so a slower toggle can never emit a stale snapshot
        // after a faster concurrent threshold update.
        this.onBroadcast?.({
          type: "CLOUD_SYNC_SETTINGS_CHANGED",
          settings: committed,
          revision: committedRev,
        });
      },
    );
    if (previous.enableCloudSync !== next.enableCloudSync) {
      await this.syncLifecycleFromSession();
    }
    return { settings: next, revision };
  }

  async updateSettings(
    patch: Partial<CloudSyncSettings>,
  ): Promise<CloudSyncSettings> {
    const { settings } = await this.updateSettingsWithRevision(patch);
    return settings;
  }

  /** Persists & broadcasts a non-intrusive sync notice (quota, subscription, item size). */
  recordNotice(notice: CloudSyncNotice): void {
    this.lastNotice = notice;
    this.onBroadcast?.({ type: "CLOUD_SYNC_NOTICE", notice });
  }

  /** Clears the latest inline sync notice after user dismissal. */
  dismissNotice(): void {
    this.lastNotice = null;
    this.onBroadcast?.({ type: "CLOUD_SYNC_NOTICE_CLEARED" });
  }

  /** Persists a freshly fetched device list into `CloudSyncStore` and notifies Side Panel. */
  async syncFetchedDeviceList(
    accountId: string,
    deviceList: CloudDeviceList,
  ): Promise<CloudDeviceRecord[]> {
    this.cachedMaxDevices = deviceList.maxDevices;
    this.cachedCanManageDevices = deviceList.canManageDevices;
    const devices = await CloudSyncStore.replaceAccountDevices(
      accountId,
      deviceList.devices,
      this.clockMs(),
    );
    this.onBroadcast?.({
      type: "CLOUD_DEVICES_UPDATED",
      devices,
      maxDevices: deviceList.maxDevices,
      canManageDevices: deviceList.canManageDevices,
    });
    return devices;
  }

  async getSyncStatus(): Promise<CloudSyncStatusSnapshot> {
    const [snapshot, { settings, revision: currentRev }] = await Promise.all([
      this.session.getSnapshot(),
      readSettingsAndRevision(),
    ]);
    const accountId = snapshot.accountId;
    if (!accountId) {
      return {
        linkState: this.link.getState(),
        settings,
        settingsRevision: currentRev,
        lastSeq: 0,
        outboxPendingCount: 0,
        outboxFailedCount: 0,
        devices: [],
        maxDevices: this.cachedMaxDevices,
        canManageDevices: this.cachedCanManageDevices,
        lastNotice: this.lastNotice,
      };
    }
    const [syncState, outboxRows, devices] = await Promise.all([
      CloudSyncStore.getSyncState(accountId),
      CloudSyncStore.listOutboxByAccount(accountId),
      CloudSyncStore.listAccountDevices(accountId),
    ]);
    let outboxPendingCount = 0;
    let outboxFailedCount = 0;
    for (const row of outboxRows) {
      if (row.status === "failed") outboxFailedCount += 1;
      else outboxPendingCount += 1;
    }
    return {
      linkState: this.link.getState(),
      settings,
      settingsRevision: currentRev,
      lastSeq: syncState?.lastSeq ?? 0,
      outboxPendingCount,
      outboxFailedCount,
      devices,
      maxDevices: this.cachedMaxDevices,
      canManageDevices: this.cachedCanManageDevices,
      lastNotice: this.lastNotice,
    };
  }

  stop(): void {
    this.activeAccountId = null;
    this.link.stop();
    this.outbox.stop();
    this.listener.stop();
  }

  private async onLinkConnected(accountId: string): Promise<void> {
    const [snapshot, settings] = await Promise.all([
      this.session.getSnapshot(),
      loadCloudSyncSettings(),
    ]);
    if (snapshot.accountId !== accountId || !settings.enableCloudSync) return;

    void this.refreshAndStoreDevices(accountId);
    if (
      snapshot.status === "Ready" &&
      hasCloudEntitlement(snapshot.entitlement.plan)
    ) {
      await this.listener.catchUpOnce(false, accountId);
    }
    await this.outbox.triggerDrain(accountId);
  }

  private async handleLinkEvent(event: CloudLinkEvent): Promise<void> {
    switch (event.type) {
      case "seq": {
        const [snapshot, settings] = await Promise.all([
          this.session.getSnapshot(),
          loadCloudSyncSettings(),
        ]);
        if (
          snapshot.accountId === event.accountId &&
          snapshot.status === "Ready" &&
          hasCloudEntitlement(snapshot.entitlement.plan) &&
          settings.enableCloudSync
        ) {
          await this.listener.catchUpOnce(true, event.accountId);
        }
        break;
      }
      case "device": {
        await this.refreshAndStoreDevices(event.accountId);
        break;
      }
      case "presence_snapshot": {
        const devices = await CloudSyncStore.applyPresenceSnapshot(
          event.accountId,
          event.onlineDeviceIds,
          event.onlineAppInstanceIds,
          this.clockMs(),
        );
        this.onBroadcast?.({ type: "CLOUD_DEVICES_UPDATED", devices });
        break;
      }
      case "presence_delta": {
        const updated = await CloudSyncStore.applyPresenceDelta(
          event.accountId,
          {
            deviceId: event.deviceId,
            appInstanceId: event.appInstanceId,
            online: event.online,
            lastSeenAt: event.lastSeenAt,
          },
          this.clockMs(),
        );
        if (updated) {
          const devices = await CloudSyncStore.listAccountDevices(event.accountId);
          this.onBroadcast?.({ type: "CLOUD_DEVICES_UPDATED", devices });
        } else {
          await this.refreshAndStoreDevices(event.accountId);
        }
        break;
      }
      case "plan": {
        await this.syncLifecycleFromSession();
        break;
      }
    }
  }

  private async refreshAndStoreDevices(accountId: string): Promise<void> {
    const res = await this.session.refreshDevices();
    if (!res.ok) return;
    await this.syncFetchedDeviceList(accountId, res.value);
  }

  private async ensureWatchdogAlarm(): Promise<void> {
    if (typeof chrome === "undefined" || !chrome.alarms?.create) return;
    try {
      const existing = await chrome.alarms.get(CLOUD_SYNC_WATCHDOG_ALARM);
      if (!existing) {
        await chrome.alarms.create(CLOUD_SYNC_WATCHDOG_ALARM, {
          periodInMinutes: CLOUD_SYNC_WATCHDOG_PERIOD_MINUTES,
        });
      }
    } catch {
      // Ignore in test environments without alarms stub.
    }
  }

  private async clearWatchdogAlarm(): Promise<void> {
    if (typeof chrome === "undefined" || !chrome.alarms?.clear) return;
    try {
      await chrome.alarms.clear(CLOUD_SYNC_WATCHDOG_ALARM);
    } catch {
      // Ignore in test environments without alarms stub.
    }
  }
}
