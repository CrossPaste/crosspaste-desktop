import { PasteStore } from "@/shared/storage/paste-store";
import { BlobStore } from "@/shared/storage/blob-store";
import { CrossPasteHash } from "@/shared/core";
import {
  MAX_ITEM_SIZE,
  getMaxStoredPasteSize,
} from "@/shared/paste/limits";
import {
  computeClipboardSignature,
  extractComparablePlainText,
} from "@/shared/paste/clipboard-signature";
import {
  collectPasteItems,
  detectOversizedClipboardMedia,
  type ClipboardResult,
  type CollectedFileBlob,
  type OversizedClipboardMediaInfo,
} from "@/shared/paste/paste-collector";
import { ingestPaste } from "@/shared/paste/paste-ingestion";
import type { PasteData } from "@/shared/models/paste-data";
import { PasteTypeInt } from "@/shared/models/paste-item";
import {
  ensureLocalAppInstanceId,
  retireLegacySyncState,
} from "@/shared/storage/sync-retirement";
import {
  CLOUD_SYNC_WATCHDOG_ALARM,
  CloudSession,
  CloudSyncEngine,
  buildRemoteSuppressionRecord,
  clearRemoteClipboardSuppression,
  extractOffscreenWritePayload,
  generateUuidV7,
  getRemoteClipboardSuppression,
  loadCloudSyncSettings,
  matchesRemoteSuppression,
  setRemoteClipboardSuppression,
  type CloudSyncSettings,
} from "@/shared/cloud";
import { CloudSyncStore } from "@/shared/storage/cloud-sync-store";
import { DESKTOP_CONFLICT_NOTIFICATION_ID } from "@/shared/conflict/desktop-conflict-types";
import { LANGUAGE_STORAGE_KEY } from "@/shared/i18n/i18n-core";
import { DesktopConflictManager } from "./desktop-conflict-manager";
import {
  NATIVE_HOST_RECONNECT_ALARM,
  initNativeHost,
  probeNativeHostNow,
  pushLatestExtensionStatusToNativeHost,
  sendExtensionStatusToNativeHost,
  stopNativeHost,
} from "./native-host";

// ─── Clipboard monitoring ───────────────────────────────────────────────

let offscreenReady = false;

const CLIPBOARD_POLL_INTERVAL_MS = 1000;
const STORAGE_KEY_LAST_SIGNATURE = "clipboard_lastSignature";
// Transient safety-net suppression window between LOCAL_COPY (before write)
// and LOCAL_COPY_WRITTEN (immediately after navigator.clipboard.write resolves,
// which reads back Chrome's sanitized clipboard representation and clears the
// suppression right away). For HTML, visible plain text is also compared so a
// distinct HTML copy during the brief gap is never swallowed.
const STORAGE_KEY_LOCAL_COPY_UNTIL = "clipboard_localCopyUntil";
const STORAGE_KEY_LOCAL_COPY_TYPE = "clipboard_localCopyType";
const STORAGE_KEY_LOCAL_COPY_PLAIN_TEXT = "clipboard_localCopyPlainText";
const LOCAL_COPY_SUPPRESS_MS = 2000;

/** Serializes clipboard reads (`pollClipboard`) and remote writes (`writeRemotePasteToClipboard`). */
let clipboardOpQueue: Promise<void> = Promise.resolve();

function withClipboardLock<T>(fn: () => Promise<T>): Promise<T> {
  const next = clipboardOpQueue.then(fn, fn);
  clipboardOpQueue = next.then(
    () => undefined,
    () => undefined,
  );
  return next;
}

async function ensureOffscreen(): Promise<void> {
  if (offscreenReady) return;

  const contexts = await chrome.runtime.getContexts({
    contextTypes: [chrome.runtime.ContextType.OFFSCREEN_DOCUMENT],
  });

  if (contexts.length > 0) {
    offscreenReady = true;
    return;
  }

  await chrome.offscreen.createDocument({
    url: "src/offscreen/offscreen.html",
    reasons: [chrome.offscreen.Reason.CLIPBOARD],
    justification: "Read and write system clipboard for clipboard history and cloud sync",
  });
  offscreenReady = true;
}

async function getLastSignature(): Promise<string> {
  const result = await chrome.storage.session.get(STORAGE_KEY_LAST_SIGNATURE);
  return (result[STORAGE_KEY_LAST_SIGNATURE] as string) ?? "";
}

async function setLastSignature(signature: string): Promise<void> {
  await chrome.storage.session.set({ [STORAGE_KEY_LAST_SIGNATURE]: signature });
}

interface LocalCopySuppression {
  until: number;
  pasteType: number | null;
  plainText: string | null;
}

async function getLocalCopySuppression(): Promise<LocalCopySuppression> {
  const result = await chrome.storage.session.get([
    STORAGE_KEY_LOCAL_COPY_UNTIL,
    STORAGE_KEY_LOCAL_COPY_TYPE,
    STORAGE_KEY_LOCAL_COPY_PLAIN_TEXT,
  ]);
  return {
    until: (result[STORAGE_KEY_LOCAL_COPY_UNTIL] as number) ?? 0,
    pasteType: (result[STORAGE_KEY_LOCAL_COPY_TYPE] as number | null) ?? null,
    plainText: (result[STORAGE_KEY_LOCAL_COPY_PLAIN_TEXT] as string | null) ?? null,
  };
}

async function setLocalCopySuppression(
  until: number,
  pasteType: number | null,
  plainText: string | null,
): Promise<void> {
  await chrome.storage.session.set({
    [STORAGE_KEY_LOCAL_COPY_UNTIL]: until,
    [STORAGE_KEY_LOCAL_COPY_TYPE]: pasteType,
    [STORAGE_KEY_LOCAL_COPY_PLAIN_TEXT]: plainText,
  });
}

async function clearLocalCopySuppression(): Promise<void> {
  await setLocalCopySuppression(0, null, null);
}

/** Convert a data URL to ArrayBuffer */
function dataUrlToArrayBuffer(dataUrl: string): ArrayBuffer {
  const base64 = dataUrl.split(",")[1] ?? "";
  const binary = atob(base64);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) {
    bytes[i] = binary.charCodeAt(i);
  }
  return bytes.buffer;
}

// Chromium caps URL length at 2 MiB (`kMaxURLChars`), so files > 1 MiB must be
// served via a zero-copy `blob:` URL created by `offscreen.ts` directly from `BlobStore`
// rather than an oversized base64 `data:` URL.
const DATA_URL_DOWNLOAD_MAX_BYTES = 1 * 1024 * 1024;
const activeDownloadBlobUrls = new Map<number, string>();

function arrayBufferToDataUrl(
  buffer: ArrayBuffer,
  mime = "application/octet-stream",
): string {
  const bytes = new Uint8Array(buffer);
  let binary = "";
  const CHUNK = 0x8000;
  for (let i = 0; i < bytes.length; i += CHUNK) {
    binary += String.fromCharCode.apply(
      null,
      Array.from(bytes.subarray(i, i + CHUNK)),
    );
  }
  return `data:${mime};base64,${btoa(binary)}`;
}

async function revokeOffscreenBlobUrl(url: string): Promise<void> {
  await chrome.runtime
    .sendMessage({ type: "REVOKE_BLOB_URL", url })
    .catch(() => {});
}

async function triggerBlobDownload(params: {
  hash: string;
  storeFileName: string;
  fileName: string;
  data: ArrayBuffer;
  mimeType?: string;
}): Promise<boolean> {
  const mime = params.mimeType || "application/octet-stream";
  let url: string | null = null;
  let isBlobUrl = false;

  if (params.data.byteLength > DATA_URL_DOWNLOAD_MAX_BYTES) {
    try {
      await ensureOffscreen();
      const resp = (await chrome.runtime.sendMessage({
        type: "CREATE_BLOB_URL_FROM_STORE",
        hash: params.hash,
        fileName: params.storeFileName,
        mimeType: mime,
      })) as { url?: string | null } | undefined;
      if (resp?.url && resp.url.startsWith("blob:")) {
        url = resp.url;
        isBlobUrl = true;
      }
    } catch {
      // Fall back to data URL if offscreen document is unavailable.
    }
  }

  if (!url) {
    url = arrayBufferToDataUrl(params.data, mime);
  }

  try {
    const downloadId = await chrome.downloads.download({
      url,
      filename: params.fileName,
      saveAs: true,
    });
    if (isBlobUrl) {
      if (typeof downloadId === "number") {
        activeDownloadBlobUrls.set(downloadId, url);
      }
      // Safety net cleanup in case downloads.onChanged isn't delivered.
      const blobUrlToRevoke = url;
      setTimeout(() => {
        if (typeof downloadId === "number") {
          activeDownloadBlobUrls.delete(downloadId);
        }
        void revokeOffscreenBlobUrl(blobUrlToRevoke);
      }, 10 * 60 * 1000);
    }
    return true;
  } catch (err) {
    if (isBlobUrl) {
      await revokeOffscreenBlobUrl(url);
    }
    throw err;
  }
}

function collectStagedIdsFromResponse(response: ClipboardResult | null | undefined): string[] {
  const ids: string[] = [];
  if (!response) return ids;
  if (response.stagedImage?.stagedBlobId) {
    ids.push(response.stagedImage.stagedBlobId);
  }
  if (Array.isArray(response.files)) {
    for (const f of response.files) {
      if (f.stagedBlobId) ids.push(f.stagedBlobId);
    }
  }
  return ids;
}

function responseNeedsMaterialization(response: ClipboardResult | null | undefined): boolean {
  if (!response) return false;
  if (response.stagedImage?.reusedCachedHash && !response.stagedImage.stagedBlobId) {
    return true;
  }
  if (Array.isArray(response.files)) {
    return response.files.some((f) => f.reusedCachedHash && !f.stagedBlobId);
  }
  return false;
}

/** Store file/image blobs grouped by their hash, committing any IndexedDB-staged blobs atomically. */
async function storeFileBlobs(
  collected: {
    hash: string;
    fileBlobs: CollectedFileBlob[];
  },
  stagedIdsToClean?: Set<string>,
): Promise<void> {
  if (collected.fileBlobs.length === 0) return;
  const byHash = new Map<string, CollectedFileBlob[]>();
  for (const f of collected.fileBlobs) {
    const h = f.hash ?? collected.hash;
    let group = byHash.get(h);
    if (!group) {
      group = [];
      byHash.set(h, group);
    }
    group.push(f);
  }
  for (const [h, entries] of byHash) {
    const hasStaged = entries.some((e) => Boolean(e.stagedBlobId));
    if (hasStaged) {
      await BlobStore.commitStaged(
        h,
        entries.map((e) => ({
          name: e.name,
          ...(e.stagedBlobId
            ? { stageId: e.stagedBlobId }
            : e.dataUrl
              ? { data: dataUrlToArrayBuffer(e.dataUrl) }
              : {}),
        })),
      );
      if (stagedIdsToClean) {
        for (const e of entries) {
          if (e.stagedBlobId) stagedIdsToClean.delete(e.stagedBlobId);
        }
      }
    } else {
      await BlobStore.replaceAll(
        h,
        entries
          .filter((e): e is CollectedFileBlob & { dataUrl: string } => Boolean(e.dataUrl))
          .map((e) => ({ name: e.name, data: dataUrlToArrayBuffer(e.dataUrl) })),
      );
    }
  }
}

async function readClipboardSnapshot(options?: { forceStage?: boolean }): Promise<{
  response: ClipboardResult | null;
  collected: ReturnType<typeof collectPasteItems>;
}> {
  await ensureOffscreen();
  const response = (await chrome.runtime.sendMessage({
    type: "READ_CLIPBOARD",
    ...(options?.forceStage ? { forceStage: true } : {}),
  })) as ClipboardResult | null;
  const collected = response
    ? collectPasteItems(
        response,
        CrossPasteHash.hashText,
        CrossPasteHash.hashBytes,
        CrossPasteHash.hashFileBytes,
      )
    : null;
  return { response, collected };
}

async function readCollectedClipboard() {
  const { response, collected } = await readClipboardSnapshot();
  const stagedIds = collectStagedIdsFromResponse(response);
  if (stagedIds.length > 0 && typeof BlobStore.deleteStaged === "function") {
    await BlobStore.deleteStaged(stagedIds).catch(() => {});
  }
  return collected;
}

function matchesSanitizedLocalCopy(
  collected: NonNullable<ReturnType<typeof collectPasteItems>>,
  suppression: LocalCopySuppression,
): boolean {
  if (suppression.pasteType === null || collected.pasteType !== suppression.pasteType) {
    return false;
  }
  if (suppression.pasteType === PasteTypeInt.HTML) {
    const expectedText = suppression.plainText ?? "";
    const actualText = extractComparablePlainText(collected);
    return actualText === expectedText;
  }
  return true;
}

/**
 * Writes a remote cloud item into the system clipboard via `offscreen.ts` while
 * enforcing strict zero-loop echo suppression (pre-write suppression record + immediate
 * post-write sanitized readback under `withClipboardLock`).
 */
export async function writeRemotePasteToClipboard(
  paste: PasteData,
): Promise<boolean> {
  const payload = extractOffscreenWritePayload(paste);
  if (!payload) return false;

  return withClipboardLock(async () => {
    // Re-check desktop conflict pause AFTER acquiring the clipboard lock so a remote
    // write queued while a poll was running cannot overwrite the clipboard once desktop
    // protection has activated.
    if (await getDesktopConflictManager().isCapturePaused()) {
      return false;
    }
    const now = Date.now();
    const suppression = buildRemoteSuppressionRecord(paste, now);
    await setLastSignature(suppression.signature);
    await setRemoteClipboardSuppression(suppression);

    try {
      await ensureOffscreen();
      const writeResult = (await chrome.runtime.sendMessage({
        type: "WRITE_CLIPBOARD",
        payload,
      })) as { success?: boolean } | undefined;

      if (!writeResult?.success) {
        await clearRemoteClipboardSuppression();
        return false;
      }

      // Immediately read back Chrome's post-sanitization representation before releasing
      // the clipboard lock so subsequent pollClipboard() ticks see an exact signature match.
      try {
        const readBack = await readCollectedClipboard();
        if (readBack) {
          const sanitizedSignature = computeClipboardSignature(readBack);
          await setLastSignature(sanitizedSignature);
          await setRemoteClipboardSuppression({
            ...suppression,
            sanitizedSignature,
            sanitizedHash: readBack.hash,
          });
        }
      } catch {
        // Keep the pre-recorded bounded suppression window active if readback momentarily fails.
      }
      return true;
    } catch (e) {
      console.error("[writeRemotePasteToClipboard] error:", e);
      offscreenReady = false;
      await clearRemoteClipboardSuppression();
      return false;
    }
  });
}

async function recordItemTooLargeNoticeIfReady(params: {
  actualBytes: number;
  maxBytes: number;
  pasteType: number;
}): Promise<void> {
  const [sessionSnap, syncSettings] = await Promise.all([
    getCloudSession()
      .getSnapshot()
      .catch(() => null),
    loadCloudSyncSettings(),
  ]);
  if (
    sessionSnap?.status === "Ready" &&
    sessionSnap.accountId &&
    syncSettings.enableCloudSync
  ) {
    getCloudSyncEngine().recordNotice({
      kind: "item_too_large",
      pasteUuid: "",
      actualBytes: params.actualBytes,
      maxBytes: params.maxBytes,
      pasteType: params.pasteType,
      message: null,
    });
  }
}

export async function pollClipboard(): Promise<void> {
  let capturedForCloud: {
    paste: PasteData;
    pasteUuid: string;
    capturedAt: number;
    expectedAccountId: string | null;
  } | null = null;

  await withClipboardLock(async () => {
    if (await getDesktopConflictManager().isCapturePaused()) {
      return;
    }
    const stagedIdsToClean = new Set<string>();
    try {
      let { response, collected } = await readClipboardSnapshot();
      for (const id of collectStagedIdsFromResponse(response)) {
        stagedIdsToClean.add(id);
      }
      const oversizedMedia: OversizedClipboardMediaInfo | null =
        detectOversizedClipboardMedia(response, CrossPasteHash.hashText);
      if (!collected) {
        if (oversizedMedia) {
          const lastSignature = await getLastSignature();
          if (oversizedMedia.fingerprint !== lastSignature) {
            await setLastSignature(oversizedMedia.fingerprint);
            await recordItemTooLargeNoticeIfReady({
              actualBytes: oversizedMedia.actualBytes,
              maxBytes: oversizedMedia.maxBytes,
              pasteType: oversizedMedia.pasteType,
            });
          }
        }
        return;
      }

      let signature = computeClipboardSignature(collected);
      const [lastSignature, suppression, remoteSuppression] = await Promise.all([
        getLastSignature(),
        getLocalCopySuppression(),
        getRemoteClipboardSuppression(),
      ]);

      if (signature === lastSignature) {
        // Verbatim match consumes any pending local-copy suppression immediately
        // so a quick subsequent copy by the user is never swallowed.
        if (suppression.until > 0) {
          await clearLocalCopySuppression();
        }
        return;
      }

      const now = Date.now();
      if (remoteSuppression) {
        if (matchesRemoteSuppression(collected, signature, remoteSuppression, now)) {
          await setLastSignature(signature);
          await clearRemoteClipboardSuppression();
          return;
        }
        if (now >= remoteSuppression.until) {
          await clearRemoteClipboardSuppression();
        } else {
          // User genuinely copied distinct content while the remote suppression window
          // was open — clear the window immediately and ingest the new local copy.
          await clearRemoteClipboardSuppression();
        }
      }

      if (suppression.until > 0) {
        await clearLocalCopySuppression();
        if (
          now < suppression.until &&
          matchesSanitizedLocalCopy(collected, suppression)
        ) {
          await setLastSignature(signature);
          return;
        }
      }

      // If offscreen skipped staging because the fingerprint matched its in-memory cache
      // (e.g. session storage was reset while offscreen stayed alive), force-stage once now.
      if (responseNeedsMaterialization(response)) {
        const materialized = await readClipboardSnapshot({ forceStage: true });
        for (const id of collectStagedIdsFromResponse(materialized.response)) {
          stagedIdsToClean.add(id);
        }
        if (!materialized.collected) return;
        response = materialized.response;
        collected = materialized.collected;
        signature = computeClipboardSignature(collected);
      }

      await setLastSignature(signature);

      if (oversizedMedia) {
        await recordItemTooLargeNoticeIfReady({
          actualBytes: oversizedMedia.actualBytes,
          maxBytes: oversizedMedia.maxBytes,
          pasteType: oversizedMedia.pasteType,
        });
      }

      // Keep inline IPC base64 images bounded to MAX_ITEM_SIZE (5 MiB), while IndexedDB-staged
      // images (<= 25 MiB) and files (<= 100 MiB) use the cloud media ceiling.
      const inlineImageOversized =
        typeof response?.imageDataUrl === "string" &&
        collected.pasteType === PasteTypeInt.IMAGE &&
        collected.size > MAX_ITEM_SIZE;
      const maxAllowedSize = getMaxStoredPasteSize({
        remote: false,
        pasteType: collected.pasteType,
      });
      if (inlineImageOversized || collected.size > maxAllowedSize) {
        await recordItemTooLargeNoticeIfReady({
          actualBytes: collected.size,
          maxBytes: maxAllowedSize,
          pasteType: collected.pasteType,
        });
        return;
      }

      const appInstanceId = await ensureLocalAppInstanceId();
      const pasteUuid = generateUuidV7(now);
      const pasteData: PasteData = {
        id: now,
        appInstanceId,
        originAppInstanceId: appInstanceId,
        pasteUuid,
        remote: false,
        favorite: false,
        pasteAppearItem: collected.pasteAppearItem,
        pasteCollection: collected.pasteCollection,
        pasteType: collected.pasteType,
        source: "Chrome",
        size: collected.size,
        hash: collected.hash,
        pasteState: 1, // LOADED
        receivedAt: now,
      };

      const storedId = await ingestPaste(pasteData, broadcastToSidePanel, () =>
        storeFileBlobs(collected, stagedIdsToClean),
      );
      if (storedId !== null) {
        const sessionSnap = await getCloudSession()
          .getSnapshot()
          .catch(() => null);
        const expectedAccountId =
          sessionSnap?.status === "Ready" && sessionSnap.accountId
            ? sessionSnap.accountId
            : null;
        capturedForCloud = {
          paste: { ...pasteData, _id: storedId },
          pasteUuid,
          capturedAt: now,
          expectedAccountId,
        };
      }
    } catch (e) {
      console.error("[pollClipboard] error:", e);
      offscreenReady = false;
    } finally {
      if (
        stagedIdsToClean.size > 0 &&
        typeof BlobStore.deleteStaged === "function"
      ) {
        await BlobStore.deleteStaged([...stagedIdsToClean]).catch(() => {});
      }
    }
  });

  // Run heuristic conflict detection and cloud outbox enqueue AFTER releasing
  // `withClipboardLock` to avoid AB-BA lock inversion with resume signature priming,
  // while preserving strict detection-before-upload order and capture-time account pinning.
  if (capturedForCloud) {
    const captured = capturedForCloud as {
      paste: PasteData;
      pasteUuid: string;
      capturedAt: number;
      expectedAccountId: string | null;
    };
    const conflictManager = getDesktopConflictManager();
    if (captured.expectedAccountId) {
      const captureInfo = {
        accountId: captured.expectedAccountId,
        hash: captured.paste.hash,
        pasteType: captured.paste.pasteType,
        pasteUuid: captured.pasteUuid,
        capturedAt: captured.capturedAt,
      };
      await conflictManager.onLocalPasteCaptured(captureInfo).catch(() => {});

      // If an unknown-device remote lookup matching this exact capture is currently
      // in flight, defer ONLY this matching upload until classification finishes so
      // we neither duplicate-upload nor block clipboard polling for unrelated items.
      if (conflictManager.hasMatchingPendingRemoteLookup(captureInfo)) {
        void (async () => {
          await conflictManager
            .waitForMatchingPendingRemoteLookups(captureInfo)
            .catch(() => {});
          await getCloudSyncEngine()
            .onLocalPasteCaptured(captured.paste, {
              expectedAccountId: captured.expectedAccountId,
            })
            .catch((err) => {
              console.error("[CloudOutbox] enqueueLocalPaste error:", err);
            });
        })();
        return;
      }
    }
    await getCloudSyncEngine()
      .onLocalPasteCaptured(captured.paste, {
        expectedAccountId: captured.expectedAccountId,
      })
      .catch((err) => {
        console.error("[CloudOutbox] enqueueLocalPaste error:", err);
      });
  }
}

let clipboardPollTimer: ReturnType<typeof setTimeout> | null = null;
let pollingEnabled = false;
let pollingGeneration = 0;
let runtimeStoppedForTest = false;

function startClipboardPolling(): void {
  if (pollingEnabled || runtimeStoppedForTest) return;
  pollingEnabled = true;
  pollingGeneration += 1;
  const expectedGeneration = pollingGeneration;
  async function loop() {
    if (
      !pollingEnabled ||
      runtimeStoppedForTest ||
      expectedGeneration !== pollingGeneration
    ) {
      return;
    }
    await pollClipboard();
    if (
      !pollingEnabled ||
      runtimeStoppedForTest ||
      expectedGeneration !== pollingGeneration
    ) {
      return;
    }
    if (clipboardPollTimer !== null) {
      clearTimeout(clipboardPollTimer);
    }
    clipboardPollTimer = setTimeout(loop, CLIPBOARD_POLL_INTERVAL_MS);
  }
  void loop();
}

function stopClipboardPolling(): void {
  pollingEnabled = false;
  pollingGeneration += 1;
  if (clipboardPollTimer !== null) {
    clearTimeout(clipboardPollTimer);
    clipboardPollTimer = null;
  }
}

/** Stops background timers/native-host port cleanly (used by unit tests between cases). */
export function resetBackgroundRuntimeForTest(): void {
  runtimeStoppedForTest = true;
  stopClipboardPolling();
  stopNativeHost();
}

/**
 * Syncs `lastSignature` with the current OS clipboard before resuming polling so an item
 * already captured & uploaded by the native Desktop app is never re-captured as a duplicate
 * right after the Desktop app exits.
 */
async function primeClipboardSignatureOnResume(): Promise<void> {
  await withClipboardLock(async () => {
    try {
      const collected = await readCollectedClipboard();
      if (collected) {
        await setLastSignature(computeClipboardSignature(collected));
      }
    } catch {
      // Ignore transient offscreen read error; polling will still resume normally.
    }
  });
}

// ─── Cloud Session, Conflict Protection & Pure-Cloud Sync Engine ────────

let cloudSessionInstance: CloudSession | null = null;
let cloudSyncEngineInstance: CloudSyncEngine | null = null;
let desktopConflictManagerInstance: DesktopConflictManager | null = null;

export function getDesktopConflictManager(): DesktopConflictManager {
  if (!desktopConflictManagerInstance) {
    desktopConflictManagerInstance = new DesktopConflictManager({
      getCloudState: async () => {
        const [session, settings] = await Promise.all([
          getCloudSession().getSnapshot(),
          loadCloudSyncSettings(),
        ]);
        return { session, settings };
      },
      listAccountDevices: async (accountId) =>
        CloudSyncStore.listAccountDevices(accountId),
      refreshAccountDevices: async (accountId) => {
        const res = await getCloudSession().refreshDevices();
        if (!res.ok) return [];
        return CloudSyncStore.replaceAccountDevices(accountId, res.value.devices);
      },
      onBroadcast: broadcastToSidePanel,
      onExtensionStatusChanged: (frame) => {
        sendExtensionStatusToNativeHost(frame);
      },
      onProtectionChanged: async ({ prev, next }) => {
        if (!prev.capturePaused && next.capturePaused) {
          console.log(
            `[DesktopConflict] Protection active (${next.kind}), pausing clipboard polling`,
          );
          stopClipboardPolling();
        } else if (prev.capturePaused && !next.capturePaused) {
          console.log(
            `[DesktopConflict] Protection released (${next.kind}), priming signature and resuming clipboard polling`,
          );
          await primeClipboardSignatureOnResume();
          if (!(await getDesktopConflictManager().isCapturePaused())) {
            startClipboardPolling();
          }
        }
        if (prev.uploadPaused && !next.uploadPaused && cloudSyncEngineInstance) {
          void cloudSyncEngineInstance.outbox.triggerDrain().catch(() => {});
        }
      },
    });
  }
  return desktopConflictManagerInstance;
}

export function getCloudSession(): CloudSession {
  if (!cloudSessionInstance) {
    cloudSessionInstance = new CloudSession({
      onSnapshotChanged: (session) => {
        broadcastToSidePanel({ type: "CLOUD_SESSION_CHANGED", session });
        void (async () => {
          const settings = await loadCloudSyncSettings();
          await getDesktopConflictManager()
            .onCloudStateChanged({ session, settings })
            .catch(() => {});
          if (cloudSyncEngineInstance) {
            await cloudSyncEngineInstance
              .syncLifecycleFromSession(session)
              .catch(() => {});
          }
        })();
      },
    });
  }
  return cloudSessionInstance;
}

export function getCloudSyncEngine(): CloudSyncEngine {
  if (!cloudSyncEngineInstance) {
    cloudSyncEngineInstance = new CloudSyncEngine({
      session: getCloudSession(),
      isUploadPaused: () => getDesktopConflictManager().isUploadPaused(),
      isAutoWriteClipboardPaused: () =>
        getDesktopConflictManager().isCapturePaused(),
      writeRemoteToClipboard: async (paste) => {
        await writeRemotePasteToClipboard(paste);
      },
      onRemoteItemExamined: async (item, payload) => {
        const snapshot = await getCloudSession().getSnapshot().catch(() => null);
        if (!snapshot?.accountId) return;
        await getDesktopConflictManager()
          .onRemoteItemExamined({
            accountId: snapshot.accountId,
            selfDeviceId: snapshot.deviceId ?? "",
            item,
            payload,
          })
          .catch(() => {});
      },
      triggerBrowserDownload: async ({
        bytes,
        hash,
        storeFileName,
        fileName,
        mimeType,
      }) => {
        return triggerBlobDownload({
          hash,
          storeFileName,
          fileName,
          data: bytes.buffer,
          mimeType,
        });
      },
      onBroadcast: broadcastToSidePanel,
    });
  }
  return cloudSyncEngineInstance;
}

// ─── Startup & MV3 Alarms Watchdog ──────────────────────────────────────

let migrationPromise: Promise<void> | null = null;
let runtimeReady = false;
let runtimeReadyPromise: Promise<void> | null = null;
let initialized = false;
let initPromise: Promise<void> | null = null;

function ensureMigrated(): Promise<void> {
  if (!migrationPromise) {
    migrationPromise = (async () => {
      await retireLegacySyncState();
      await PasteStore.purgeDeleted().catch(() => {});
      if (typeof BlobStore.pruneExpiredStaged === "function") {
        await BlobStore.pruneExpiredStaged().catch(() => {});
      }
    })().catch((e) => {
      migrationPromise = null;
      throw e;
    });
  }
  return migrationPromise;
}

/**
 * Restores local runtime essentials on cold Service Worker startup or alarm wakeup:
 * storage migration, offscreen document, native host desktop-conflict detection, and
 * clipboard polling (when Desktop is not connected).
 */
async function ensureRuntimeReady(): Promise<void> {
  if (runtimeReady) return;
  if (!runtimeReadyPromise) {
    runtimeReadyPromise = (async () => {
      await ensureMigrated();
      const conflictManager = getDesktopConflictManager();
      // Hydrate persisted session/local conflict state BEFORE probing or draining outbox
      // so cold SW wakeups never race ahead with duplicate uploads.
      const hydratedState = await conflictManager.hydrate();

      await ensureOffscreen().catch((err) => {
        console.warn("[initialize] ensureOffscreen failed:", err);
      });

      const probe = await initNativeHost({
        onHeartbeat: async (heartbeat) => {
          await conflictManager.onNativeHostHeartbeat(heartbeat);
        },
        onDisconnected: async () => {
          await conflictManager.onNativeHostDisconnected();
        },
        getExtensionStatus: () => conflictManager.buildExtensionStatusFrame(),
      });

      let effectiveState = hydratedState;
      if (probe.connected && probe.heartbeat) {
        effectiveState = await conflictManager.onNativeHostHeartbeat(
          probe.heartbeat,
        );
        void pushLatestExtensionStatusToNativeHost();
      } else if (hydratedState.desktopConnected) {
        // Native desktop app exited while the Service Worker was terminated.
        effectiveState = await conflictManager.onNativeHostDisconnected();
      }

      if (!effectiveState.capturePaused) {
        startClipboardPolling();
      }
      runtimeReady = true;
    })().catch((e) => {
      runtimeReadyPromise = null;
      throw e;
    });
  }
  await runtimeReadyPromise;
}

async function initialize(): Promise<void> {
  if (initialized) return;
  if (!initPromise) {
    initPromise = (async () => {
      await ensureRuntimeReady();
      const snapshot = await getCloudSession()
        .restoreOnWakeup()
        .catch(() => null);
      if (snapshot) {
        await getCloudSyncEngine()
          .syncLifecycleFromSession(snapshot)
          .catch(() => {});
      }
      initialized = true;
    })().catch((e) => {
      initPromise = null;
      throw e;
    });
  }
  await initPromise;
}

// Register MV3 event listeners synchronously at top level so Chrome replays events on SW wakeup.
chrome.runtime.onInstalled.addListener(() => {
  void initialize();
});
chrome.runtime.onStartup?.addListener(() => {
  void initialize();
});
chrome.alarms?.onAlarm.addListener((alarm) => {
  if (alarm.name === NATIVE_HOST_RECONNECT_ALARM) {
    void (async () => {
      const wasReady = runtimeReady;
      await ensureRuntimeReady().catch(() => {});
      if (wasReady) {
        probeNativeHostNow();
      }
    })();
    return;
  }
  if (alarm.name === CLOUD_SYNC_WATCHDOG_ALARM) {
    void (async () => {
      const wasReady = runtimeReady;
      // Restore native host desktop-conflict state and clipboard polling BEFORE draining outbox.
      await ensureRuntimeReady().catch(() => {});
      if (wasReady) {
        probeNativeHostNow();
      }
      if (typeof BlobStore.pruneExpiredStaged === "function") {
        await BlobStore.pruneExpiredStaged().catch(() => {});
      }
      await getCloudSyncEngine().onWatchdogAlarm();
    })();
  }
});
chrome.notifications?.onClicked?.addListener((notificationId) => {
  if (notificationId === DESKTOP_CONFLICT_NOTIFICATION_ID) {
    void Promise.resolve(chrome.notifications.clear(notificationId)).catch(
      () => {},
    );
  }
});
chrome.storage?.onChanged?.addListener((changes, areaName) => {
  if (areaName === "local" && LANGUAGE_STORAGE_KEY in changes) {
    void getDesktopConflictManager().refreshUiIndicators().catch(() => {});
  }
});
chrome.downloads?.onChanged?.addListener((delta) => {
  if (
    delta.state?.current === "complete" ||
    delta.state?.current === "interrupted"
  ) {
    const url = activeDownloadBlobUrls.get(delta.id);
    if (url) {
      activeDownloadBlobUrls.delete(delta.id);
      void revokeOffscreenBlobUrl(url);
    }
  }
});

// ─── Broadcast ──────────────────────────────────────────────────────────

function broadcastToSidePanel(message: unknown): void {
  chrome.runtime.sendMessage(message).catch(() => {
    // Side panel not open — ignore
  });
}

// ─── Message handling ───────────────────────────────────────────────────

chrome.runtime.onMessage.addListener((message, _sender, sendResponse) => {
  if (
    message.type === "READ_CLIPBOARD" ||
    message.type === "WRITE_CLIPBOARD" ||
    message.type === "CREATE_BLOB_URL_FROM_STORE" ||
    message.type === "REVOKE_BLOB_URL"
  ) {
    return false;
  }
  (async () => {
    try {
      const response = await handleMessage(message);
      sendResponse(response);
    } catch (e) {
      sendResponse({ error: e instanceof Error ? e.message : String(e) });
    }
  })();
  return true;
});

async function handleGetPastes(
  offset: number,
  limit: number,
  query: string,
  pasteType: number | null,
): Promise<unknown> {
  const items =
    query || pasteType !== null
      ? await PasteStore.searchItems(query, pasteType, offset, limit)
      : await PasteStore.getItems(offset, limit);
  return { items };
}

async function handleLocalCopy(pasteId: number): Promise<unknown> {
  const result = await PasteStore.moveToTop(pasteId);
  if (result) {
    await setLastSignature(result.signature);
    if (result.needsSanitizeSuppression) {
      await setLocalCopySuppression(
        Date.now() + LOCAL_COPY_SUPPRESS_MS,
        result.pasteType,
        result.plainText,
      );
    } else {
      await clearLocalCopySuppression();
    }
    broadcastToSidePanel({ type: "PASTE_UPDATED" });
  }
  return { success: result !== null };
}

async function handleLocalCopyWritten(): Promise<unknown> {
  try {
    const [collected, lastSignature, suppression] = await Promise.all([
      readCollectedClipboard(),
      getLastSignature(),
      getLocalCopySuppression(),
    ]);
    if (collected) {
      const signature = computeClipboardSignature(collected);
      if (
        signature === lastSignature ||
        matchesSanitizedLocalCopy(collected, suppression)
      ) {
        await setLastSignature(signature);
      }
    }
  } catch {
    // Ignore transient offscreen read error; fallback suppression remains bounded.
  } finally {
    await clearLocalCopySuppression();
  }
  return { success: true };
}

async function handleLocalCopyCancelled(): Promise<unknown> {
  await clearLocalCopySuppression();
  return { success: true };
}

async function handleDeletePaste(pasteId: number): Promise<unknown> {
  try {
    const deleted = await getCloudSyncEngine().deleteLocalPaste(pasteId);
    return { success: deleted };
  } catch (e) {
    return {
      success: false,
      error: e instanceof Error ? e.message : String(e),
    };
  }
}

async function handleDownloadFile(
  hash: string,
  fileName: string,
  pasteUuid?: string,
): Promise<unknown> {
  const data = await BlobStore.get(hash, fileName);
  if (data) {
    try {
      await triggerBlobDownload({
        hash,
        storeFileName: fileName,
        fileName,
        data,
      });
      return { success: true };
    } catch (e) {
      return { success: false, error: String(e) };
    }
  }

  // On-demand R2 download fallback for remote cloud files/images not yet materialized locally.
  if (pasteUuid) {
    const result = await getCloudSyncEngine().downloadBlob(pasteUuid, {
      fileName,
      triggerBrowserDownload: true,
    });
    if (result.ok) {
      return { success: true };
    }
    return { success: false, error: result.message, code: result.code };
  }

  return { success: false, error: "File not found" };
}

async function handleMessage(
  message: Record<string, unknown>,
): Promise<unknown> {
  // Kick off background initialization (offscreen + native host + polling)
  // without blocking side panel requests on the native host handshake.
  void initialize().catch(() => {});

  switch (message.type) {
    case "GET_PASTES":
      return handleGetPastes(
        (message.offset as number) ?? 0,
        (message.limit as number) ?? 50,
        (message.query as string) ?? "",
        (message.pasteType as number | null) ?? null,
      );
    case "GET_PASTE_BY_ID": {
      const pasteId = message.pasteId as number;
      if (typeof pasteId !== "number" || !Number.isFinite(pasteId)) {
        return { item: null };
      }
      return { item: (await PasteStore.getById(pasteId)) ?? null };
    }
    case "COPY_ITEM":
      return { success: true };
    case "LOCAL_COPY":
      return handleLocalCopy(message.pasteId as number);
    case "LOCAL_COPY_WRITTEN":
      return handleLocalCopyWritten();
    case "LOCAL_COPY_CANCELLED":
      return handleLocalCopyCancelled();
    case "DELETE_PASTE":
      return handleDeletePaste(message.pasteId as number);
    case "DOWNLOAD_FILE":
      return handleDownloadFile(
        message.hash as string,
        message.fileName as string,
        typeof message.pasteUuid === "string" ? message.pasteUuid : undefined,
      );
    case "GET_DESKTOP_STATUS": {
      const conflictState = await getDesktopConflictManager().getState();
      return {
        desktopConnected: conflictState.desktopConnected,
        conflictState,
      };
    }
    case "GET_DESKTOP_CONFLICT_STATE": {
      if (runtimeReady) {
        probeNativeHostNow();
      }
      const conflictState = await getDesktopConflictManager().getState();
      return { conflictState };
    }
    case "SET_DESKTOP_CONFLICT_OVERRIDE": {
      const conflictState = await getDesktopConflictManager().setAllowSyncDespiteConflict(
        Boolean(message.allow),
      );
      return { conflictState };
    }
    case "IGNORE_HEURISTIC_DEVICE": {
      const conflictState = await getDesktopConflictManager().ignoreHeuristicDevice(
        typeof message.deviceId === "string" ? message.deviceId : "",
      );
      return { conflictState };
    }
    case "UNIGNORE_HEURISTIC_DEVICE": {
      const conflictState = await getDesktopConflictManager().unignoreHeuristicDevice(
        typeof message.deviceId === "string" ? message.deviceId : "",
      );
      return { conflictState };
    }
    case "DISMISS_HEURISTIC_CONFLICT": {
      const conflictState =
        await getDesktopConflictManager().dismissHeuristicConflict();
      probeNativeHostNow();
      return { conflictState };
    }
    case "RECHECK_DESKTOP_CONFLICT": {
      probeNativeHostNow();
      const conflictState = await getDesktopConflictManager().getState();
      return { conflictState };
    }
    case "CLOUD_GET_SESSION":
      return { session: await getCloudSession().getSnapshot() };
    case "CLOUD_START_EMAIL_CODE":
      return getCloudSession().startEmailCode(
        typeof message.email === "string" ? message.email : "",
      );
    case "CLOUD_VERIFY_EMAIL_CODE":
      return getCloudSession().verifyEmailCode(
        typeof message.email === "string" ? message.email : "",
        typeof message.challengeId === "string" ? message.challengeId : "",
        typeof message.code === "string" ? message.code : "",
      );
    case "CLOUD_CANCEL_SIGN_IN":
      getCloudSession().cancelPendingSignIn();
      return { cancelled: true };
    case "CLOUD_SIGN_OUT":
      return { session: await getCloudSession().signOut() };
    case "CLOUD_DISMISS_REVOKED":
      return { session: await getCloudSession().dismissRevoked() };
    case "CLOUD_REFRESH_ACCOUNT":
      return getCloudSession().refreshAccount();
    case "CLOUD_GET_DEVICES": {
      const res = await getCloudSession().refreshDevices();
      if (res.ok) {
        const snap = await getCloudSession().getSnapshot();
        if (snap.accountId) {
          await getCloudSyncEngine().syncFetchedDeviceList(
            snap.accountId,
            res.value,
          );
        }
      }
      return res;
    }
    case "CLOUD_REMOVE_DEVICE": {
      const deviceId =
        typeof message.deviceId === "string" ? message.deviceId : "";
      const res = await getCloudSession().removeDevice(deviceId);
      if (res.ok) {
        const snap = await getCloudSession().getSnapshot();
        if (snap.accountId && (snap.status === "Ready" || snap.status === "SignedInNoPlan")) {
          const refreshed = await getCloudSession().refreshDevices();
          if (refreshed.ok) {
            await getCloudSyncEngine().syncFetchedDeviceList(
              snap.accountId,
              refreshed.value,
            );
          }
        }
      }
      return res;
    }
    case "CLOUD_DISMISS_NOTICE":
      getCloudSyncEngine().dismissNotice();
      return { dismissed: true };
    case "CLOUD_GET_SYNC_STATUS":
      return getCloudSyncEngine().getSyncStatus();
    case "CLOUD_UPDATE_SYNC_SETTINGS": {
      const { settings, revision } =
        await getCloudSyncEngine().updateSettingsWithRevision(
          (message.settings as Partial<CloudSyncSettings>) ?? {},
        );
      const session = await getCloudSession().getSnapshot();
      await getDesktopConflictManager()
        .onCloudStateChanged({ session, settings })
        .catch(() => {});
      return { settings, revision };
    }
    case "CLOUD_SYNC_NOW":
      return getCloudSyncEngine().syncNow();
    case "CLOUD_RETRY_OUTBOX":
      return { retried: await getCloudSyncEngine().retryFailedOutbox() };
    case "CLOUD_DOWNLOAD_BLOB":
      return getCloudSyncEngine().downloadBlob(
        typeof message.pasteUuid === "string" ? message.pasteUuid : "",
        {
          fileName:
            typeof message.fileName === "string" ? message.fileName : undefined,
          blobIdx:
            typeof message.blobIdx === "number" ? message.blobIdx : undefined,
          triggerBrowserDownload: Boolean(message.triggerBrowserDownload),
        },
      );
    default:
      return { error: "Unknown message type" };
  }
}

chrome.action.onClicked.addListener((tab) => {
  if (tab.windowId !== undefined) {
    void chrome.sidePanel.open({ windowId: tab.windowId });
  } else if (tab.id !== undefined) {
    void chrome.sidePanel.open({ tabId: tab.id });
  }
});
