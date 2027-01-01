import { PasteStore } from "@/shared/storage/paste-store";
import { BlobStore } from "@/shared/storage/blob-store";
import { CrossPasteHash } from "@/shared/core";
import { MAX_ITEM_SIZE } from "@/shared/paste/limits";
import {
  computeClipboardSignature,
  extractComparablePlainText,
} from "@/shared/paste/clipboard-signature";
import { collectPasteItems } from "@/shared/paste/paste-collector";
import { ingestPaste } from "@/shared/paste/paste-ingestion";
import { PasteTypeInt } from "@/shared/models/paste-item";
import {
  ensureLocalAppInstanceId,
  retireLegacySyncState,
} from "@/shared/storage/sync-retirement";
import { CloudSession } from "@/shared/cloud";
import { initNativeHost, isDesktopConnected } from "./native-host";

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
    justification: "Read system clipboard to record local clipboard history",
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

// MV3 service workers don't expose URL.createObjectURL or the Blob URL scheme,
// so chrome.downloads.download has to be fed a data URL instead.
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

/** Store file blobs grouped by their hash, replacing stale filenames under the same hash. */
async function storeFileBlobs(collected: {
  hash: string;
  fileBlobs: Array<{ name: string; dataUrl: string; hash?: string }>;
}): Promise<void> {
  if (collected.fileBlobs.length === 0) return;
  const byHash = new Map<string, Array<{ name: string; data: ArrayBuffer }>>();
  for (const f of collected.fileBlobs) {
    const h = f.hash ?? collected.hash;
    let group = byHash.get(h);
    if (!group) {
      group = [];
      byHash.set(h, group);
    }
    group.push({ name: f.name, data: dataUrlToArrayBuffer(f.dataUrl) });
  }
  for (const [h, files] of byHash) {
    await BlobStore.replaceAll(h, files);
  }
}

async function readCollectedClipboard() {
  await ensureOffscreen();
  const response = await chrome.runtime.sendMessage({ type: "READ_CLIPBOARD" });
  return collectPasteItems(
    response,
    CrossPasteHash.hashText,
    CrossPasteHash.hashBytes,
    CrossPasteHash.hashFileBytes,
  );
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

export async function pollClipboard(): Promise<void> {
  try {
    const collected = await readCollectedClipboard();
    if (!collected) return;

    const signature = computeClipboardSignature(collected);
    const lastSignature = await getLastSignature();
    const suppression = await getLocalCopySuppression();

    if (signature === lastSignature) {
      // Verbatim match consumes any pending local-copy suppression immediately
      // so a quick subsequent copy by the user is never swallowed.
      if (suppression.until > 0) {
        await clearLocalCopySuppression();
      }
      return;
    }

    if (suppression.until > 0) {
      await clearLocalCopySuppression();
      if (
        Date.now() < suppression.until &&
        matchesSanitizedLocalCopy(collected, suppression)
      ) {
        await setLastSignature(signature);
        return;
      }
    }

    await setLastSignature(signature);

    // Reject oversized items before writing any blobs to IndexedDB.
    if (collected.size > MAX_ITEM_SIZE) {
      return;
    }

    const appInstanceId = await ensureLocalAppInstanceId();
    const pasteData = {
      id: Date.now(),
      appInstanceId,
      favorite: false,
      pasteAppearItem: collected.pasteAppearItem,
      pasteCollection: collected.pasteCollection,
      pasteType: collected.pasteType,
      source: "Chrome",
      size: collected.size,
      hash: collected.hash,
      pasteState: 1, // LOADED
      receivedAt: Date.now(),
    };

    await ingestPaste(pasteData, broadcastToSidePanel, () =>
      storeFileBlobs(collected),
    );
  } catch (e) {
    console.error("[pollClipboard] error:", e);
    offscreenReady = false;
  }
}

let clipboardPollTimer: ReturnType<typeof setTimeout> | null = null;
let pollingEnabled = false;

function startClipboardPolling(): void {
  if (pollingEnabled) return;
  pollingEnabled = true;
  async function loop() {
    if (!pollingEnabled) return;
    await pollClipboard();
    if (!pollingEnabled) return;
    clipboardPollTimer = setTimeout(loop, CLIPBOARD_POLL_INTERVAL_MS);
  }
  void loop();
}

function stopClipboardPolling(): void {
  pollingEnabled = false;
  if (clipboardPollTimer !== null) {
    clearTimeout(clipboardPollTimer);
    clipboardPollTimer = null;
  }
}

function pauseForDesktop(): void {
  console.log("[NativeMessaging] Desktop app detected, pausing extension");
  stopClipboardPolling();
  broadcastToSidePanel({ type: "DESKTOP_STATUS_CHANGED", connected: true });
}

function resumeFromDesktop(): void {
  console.log("[NativeMessaging] Desktop app disconnected, resuming extension");
  startClipboardPolling();
  broadcastToSidePanel({ type: "DESKTOP_STATUS_CHANGED", connected: false });
}

// ─── Cloud Session ──────────────────────────────────────────────────────

let cloudSessionInstance: CloudSession | null = null;

export function getCloudSession(): CloudSession {
  if (!cloudSessionInstance) {
    cloudSessionInstance = new CloudSession({
      onSnapshotChanged: (session) => {
        broadcastToSidePanel({ type: "CLOUD_SESSION_CHANGED", session });
      },
    });
  }
  return cloudSessionInstance;
}

// ─── Startup ────────────────────────────────────────────────────────────

let migrationPromise: Promise<void> | null = null;
let initialized = false;
let initPromise: Promise<void> | null = null;

function ensureMigrated(): Promise<void> {
  if (!migrationPromise) {
    migrationPromise = (async () => {
      await retireLegacySyncState();
      await PasteStore.purgeDeleted().catch(() => {});
    })().catch((e) => {
      migrationPromise = null;
      throw e;
    });
  }
  return migrationPromise;
}

async function initialize(): Promise<void> {
  if (initialized) return;
  if (!initPromise) {
    initPromise = (async () => {
      await ensureMigrated();
      await getCloudSession().restoreOnWakeup().catch(() => {});
      await ensureOffscreen();

      const desktopRunning = await initNativeHost({
        onDesktopConnected: () => pauseForDesktop(),
        onDesktopDisconnected: () => resumeFromDesktop(),
      });

      if (!desktopRunning) {
        startClipboardPolling();
      }
      initialized = true;
    })().catch((e) => {
      initPromise = null;
      throw e;
    });
  }
  await initPromise;
}

chrome.runtime.onInstalled.addListener(() => {
  void initialize();
});
chrome.runtime.onStartup?.addListener(() => {
  void initialize();
});

// ─── Broadcast ──────────────────────────────────────────────────────────

function broadcastToSidePanel(message: unknown): void {
  chrome.runtime.sendMessage(message).catch(() => {
    // Side panel not open — ignore
  });
}

// ─── Message handling ───────────────────────────────────────────────────

chrome.runtime.onMessage.addListener((message, _sender, sendResponse) => {
  if (message.type === "READ_CLIPBOARD") return false;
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
  const candidateHashes = await PasteStore.deleteById(pasteId);
  if (candidateHashes !== null) {
    const unreferenced = await PasteStore.filterUnreferencedBlobHashes(candidateHashes);
    for (const h of unreferenced) {
      await BlobStore.deleteForPaste(h);
    }
    broadcastToSidePanel({ type: "PASTE_DELETED", pasteId });
  }
  return { success: candidateHashes !== null };
}

async function handleDownloadFile(
  hash: string,
  fileName: string,
): Promise<unknown> {
  const data = await BlobStore.get(hash, fileName);
  if (!data) return { success: false, error: "File not found" };

  const url = arrayBufferToDataUrl(data);
  try {
    await chrome.downloads.download({ url, filename: fileName, saveAs: true });
    return { success: true };
  } catch (e) {
    return { success: false, error: String(e) };
  }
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
      );
    case "GET_DESKTOP_STATUS":
      return { desktopConnected: isDesktopConnected() };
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
    case "CLOUD_GET_DEVICES":
      return getCloudSession().refreshDevices();
    case "CLOUD_REMOVE_DEVICE":
      return getCloudSession().removeDevice(
        typeof message.deviceId === "string" ? message.deviceId : "",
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
