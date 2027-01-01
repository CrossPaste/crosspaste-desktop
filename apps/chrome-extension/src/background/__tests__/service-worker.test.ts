import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { PasteState } from "@/shared/models/paste-data";
import { PasteType, PasteTypeInt } from "@/shared/models/paste-item";
import { MAX_ITEM_SIZE } from "@/shared/paste/limits";

const getItemsMock = vi.fn();
const getByIdMock = vi.fn();
const createPasteDataMock = vi.fn();
const markDeleteSameHashMock = vi.fn();
const evictOverLimitMock = vi.fn();
const filterUnreferencedBlobHashesMock = vi.fn();
const moveToTopMock = vi.fn();
const deleteByIdMock = vi.fn();
const purgeDeletedMock = vi.fn();
const blobReplaceAllMock = vi.fn();
const blobCommitStagedMock = vi.fn();
const blobDeleteStagedMock = vi.fn();
const deleteLocalPasteAtomicallyMock = vi.fn();

vi.mock("@/shared/storage/paste-store", () => ({
  PasteStore: {
    getItems: (...args: unknown[]) => getItemsMock(...args),
    getById: (...args: unknown[]) => getByIdMock(...args),
    searchItems: vi.fn(async () => []),
    createPasteData: (...args: unknown[]) => createPasteDataMock(...args),
    markDeleteSameHash: (...args: unknown[]) => markDeleteSameHashMock(...args),
    evictOverLimit: (...args: unknown[]) => evictOverLimitMock(...args),
    filterUnreferencedBlobHashes: (...args: unknown[]) =>
      filterUnreferencedBlobHashesMock(...args),
    moveToTop: (...args: unknown[]) => moveToTopMock(...args),
    deleteById: (...args: unknown[]) => deleteByIdMock(...args),
    purgeDeleted: (...args: unknown[]) => purgeDeletedMock(...args),
  },
}));

vi.mock("@/shared/storage/blob-store", () => ({
  BlobStore: {
    putAll: vi.fn(async () => {}),
    putStaged: vi.fn(async () => {}),
    replaceAll: (...args: unknown[]) => blobReplaceAllMock(...args),
    commitStaged: (...args: unknown[]) => blobCommitStagedMock(...args),
    deleteStaged: (...args: unknown[]) => blobDeleteStagedMock(...args),
    get: vi.fn(async () => null),
    deleteForPaste: vi.fn(async () => {}),
  },
}));

vi.mock("@/shared/storage/cloud-sync-store", async (importOriginal) => {
  const orig =
    await importOriginal<typeof import("@/shared/storage/cloud-sync-store")>();
  return {
    ...orig,
    CloudSyncStore: {
      ...orig.CloudSyncStore,
      deleteLocalPasteAtomically: (...args: unknown[]) =>
        deleteLocalPasteAtomicallyMock(...args),
    },
  };
});

type MessageListener = (
  message: Record<string, unknown>,
  sender: unknown,
  sendResponse: (response: unknown) => void,
) => boolean | void;

type AlarmListener = (alarm: { name: string }) => void;

function setupChromeStub(
  localStore: Record<string, unknown>,
  sessionStore: Record<string, unknown>,
  sendMessageImpl?: (message: Record<string, unknown>) => Promise<unknown>,
  options?: {
    nativeHostMode?: "stall" | "disconnect" | "connected";
  },
) {
  let onMessageListener: MessageListener | null = null;
  let onAlarmListener: AlarmListener | null = null;
  const portControls: Array<{
    emitMessage: (msg: unknown) => void;
    emitDisconnect: () => void;
    postMessage: ReturnType<typeof vi.fn>;
  }> = [];

  let currentNativeHostMode: "stall" | "disconnect" | "connected" =
    options?.nativeHostMode ?? "stall";

  const connectNativeMock = vi.fn(() => {
    const mode = currentNativeHostMode;
    let msgListener: ((msg: unknown) => void) | null = null;
    let disconnectListener: (() => void) | null = null;
    const postMessage = vi.fn();
    portControls.push({
      emitMessage: (msg: unknown) => msgListener?.(msg),
      emitDisconnect: () => disconnectListener?.(),
      postMessage,
    });
    const port = {
      onMessage: {
        addListener: vi.fn((cb: (msg: unknown) => void) => {
          msgListener = cb;
          if (mode === "connected") {
            queueMicrotask(() =>
              cb({
                status: "running",
                cloudSignedIn: true,
                cloudSyncEnabled: true,
                accountFingerprint: "0123456789abcdef",
              }),
            );
          }
        }),
      },
      onDisconnect: {
        addListener: vi.fn((cb: () => void) => {
          disconnectListener = cb;
          if (mode === "disconnect") {
            queueMicrotask(() => cb());
          }
        }),
      },
      postMessage,
      disconnect: vi.fn(),
    };
    return port;
  });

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

  vi.stubGlobal("chrome", {
    storage: {
      local: makeArea(localStore),
      session: makeArea(sessionStore),
    },
    runtime: {
      id: "aajpcfbdbnaidaaljamjpmmjcfebhmlh",
      ContextType: { OFFSCREEN_DOCUMENT: "OFFSCREEN_DOCUMENT" },
      getContexts: vi.fn(async () => [{ contextType: "OFFSCREEN_DOCUMENT" }]),
      getURL: vi.fn((p: string) => `chrome-extension://aajpcfbdbnaidaaljamjpmmjcfebhmlh/${p}`),
      getPlatformInfo: vi.fn(async () => ({ os: "mac", arch: "arm64" })),
      connectNative: connectNativeMock,
      sendMessage: vi.fn(sendMessageImpl ?? (async () => ({}))),
      onInstalled: { addListener: vi.fn() },
      onStartup: { addListener: vi.fn() },
      onMessage: {
        addListener: vi.fn((fn: MessageListener) => {
          onMessageListener = fn;
        }),
      },
    },
    offscreen: {
      Reason: { CLIPBOARD: "CLIPBOARD" },
      createDocument: vi.fn(async () => {}),
    },
    action: {
      onClicked: { addListener: vi.fn() },
      setBadgeText: vi.fn(async () => {}),
      setBadgeBackgroundColor: vi.fn(async () => {}),
      setBadgeTextColor: vi.fn(async () => {}),
      setTitle: vi.fn(async () => {}),
    },
    notifications: {
      create: vi.fn(async () => "crosspaste_desktop_conflict"),
      clear: vi.fn(async () => true),
      onClicked: { addListener: vi.fn() },
    },
    sidePanel: {
      open: vi.fn(async () => {}),
    },
    downloads: {
      download: vi.fn(async () => 1),
    },
    alarms: {
      create: vi.fn(async () => {}),
      get: vi.fn(async () => undefined),
      clear: vi.fn(async () => true),
      onAlarm: {
        addListener: vi.fn((fn: AlarmListener) => {
          onAlarmListener = fn;
        }),
      },
    },
  });

  return {
    getListener: () => onMessageListener,
    getAlarmListener: () => onAlarmListener,
    connectNativeMock,
    portControls,
    setNativeHostMode: (mode: "stall" | "disconnect" | "connected") => {
      currentNativeHostMode = mode;
    },
  };
}

describe("service-worker message handling and clipboard polling", () => {
  let loadedSw: typeof import("../service-worker") | null = null;

  async function loadServiceWorker() {
    const mod = await import("../service-worker");
    loadedSw = mod;
    return mod;
  }

  afterEach(() => {
    loadedSw?.resetBackgroundRuntimeForTest();
    loadedSw = null;
  });

  beforeEach(() => {
    vi.resetModules();
    vi.unstubAllGlobals();
    getItemsMock.mockReset();
    createPasteDataMock.mockReset().mockResolvedValue(1);
    markDeleteSameHashMock.mockReset().mockResolvedValue([]);
    evictOverLimitMock.mockReset().mockResolvedValue([]);
    filterUnreferencedBlobHashesMock.mockReset().mockResolvedValue([]);
    moveToTopMock.mockReset().mockResolvedValue(null);
    deleteByIdMock.mockReset().mockResolvedValue(null);
    purgeDeletedMock.mockReset().mockResolvedValue(undefined);
    blobReplaceAllMock.mockReset().mockResolvedValue(undefined);
    blobCommitStagedMock.mockReset().mockResolvedValue(undefined);
    blobDeleteStagedMock.mockReset().mockResolvedValue(undefined);
    deleteLocalPasteAtomicallyMock.mockReset().mockResolvedValue(null);
  });

  it("serves GET_PASTES promptly when native host handshake stalls and retires legacy keys", async () => {
    const localStore: Record<string, unknown> = {
      connection_config: { appInstanceId: "legacy-id-42" },
      devices: [{ targetAppInstanceId: "desktop-1", trusted: true }],
      sync_retired_notice_pending: true,
    };
    const { getListener } = setupChromeStub(localStore, {});

    const sampleItems = [{ _id: 1, hash: "h1" }];
    getItemsMock.mockResolvedValue(sampleItems);

    await loadServiceWorker();
    const listener = getListener();
    expect(listener).not.toBeNull();

    const dispatch = (message: Record<string, unknown>) =>
      new Promise<unknown>((resolve) => {
        const keepOpen = listener!(message, {}, resolve);
        expect(keepOpen).toBe(true);
      });

    // Must resolve promptly while stalledNativePort never responds.
    const pastesResponse = await dispatch({ type: "GET_PASTES", offset: 0, limit: 30 });
    expect(pastesResponse).toEqual({ items: sampleItems });
    expect(getItemsMock).toHaveBeenCalledWith(0, 30);

    // Background migration preserves appInstanceId and strips legacy sync keys.
    await vi.waitFor(() => {
      expect(localStore.local_app_instance_id).toBe("legacy-id-42");
      expect(localStore.devices).toBeUndefined();
      expect(localStore.connection_config).toBeUndefined();
      expect(localStore.sync_retired_notice_pending).toBeUndefined();
    });

    // Cloud session endpoint returns sanitized LoggedOut snapshot without error.
    const cloudSessionResp = (await dispatch({ type: "CLOUD_GET_SESSION" })) as {
      session: { status: string; accountId: string | null };
    };
    expect(cloudSessionResp.session.status).toBe("LoggedOut");
    expect(cloudSessionResp.session.accountId).toBeNull();
  });

  it("detects renamed files with identical bytes and replaces stale blob keys", async () => {
    const sessionStore: Record<string, unknown> = {};
    let clipboardSnapshot: Record<string, unknown> = {
      text: null,
      html: null,
      htmlBackgroundColor: null,
      rtf: null,
      imageDataUrl: null,
      files: [
        {
          name: "a.bin",
          size: 1,
          mimeType: "application/octet-stream",
          dataUrl: "data:application/octet-stream;base64,QQ==",
        },
      ],
    };

    setupChromeStub(
      { local_app_instance_id: "inst-1" },
      sessionStore,
      async (msg) => (msg.type === "READ_CLIPBOARD" ? clipboardSnapshot : {}),
    );

    const mod = await loadServiceWorker();
    await mod.pollClipboard();
    expect(createPasteDataMock).toHaveBeenCalledTimes(1);
    expect(createPasteDataMock.mock.calls[0][0].pasteAppearItem.relativePathList).toEqual(["a.bin"]);

    // Rename file with identical bytes -> must still be detected and replace blobs under same hash
    clipboardSnapshot = {
      ...clipboardSnapshot,
      files: [
        {
          name: "b.bin",
          size: 1,
          mimeType: "application/octet-stream",
          dataUrl: "data:application/octet-stream;base64,QQ==",
        },
      ],
    };
    await mod.pollClipboard();
    expect(createPasteDataMock).toHaveBeenCalledTimes(2);
    expect(createPasteDataMock.mock.calls[1][0].pasteAppearItem.relativePathList).toEqual(["b.bin"]);
    expect(blobReplaceAllMock).toHaveBeenCalledTimes(2);
    expect(blobReplaceAllMock.mock.calls[1][1].map((f: { name: string }) => f.name)).toEqual(["b.bin"]);
  });

  it("absorbs Chrome-sanitized HTML re-reads without swallowing distinct HTML copies", async () => {
    const { CrossPasteHash } = await import("@/shared/core");
    const sessionStore: Record<string, unknown> = {};
    let clipboardSnapshot: Record<string, unknown> = {
      text: "first",
      html: null,
      htmlBackgroundColor: null,
      rtf: null,
      imageDataUrl: null,
      files: null,
    };

    const { getListener } = setupChromeStub(
      { local_app_instance_id: "inst-1" },
      sessionStore,
      async (msg) => (msg.type === "READ_CLIPBOARD" ? clipboardSnapshot : {}),
    );

    const mod = await loadServiceWorker();
    loadedSw = mod;
    const listener = getListener()!;
    const dispatch = (message: Record<string, unknown>) =>
      new Promise<unknown>((resolve) => {
        listener(message, {}, resolve);
      });

    // 1. Plain-text LOCAL_COPY followed by a new copy within 2s -> ingests new copy
    const firstHash = CrossPasteHash.hashText("first");
    moveToTopMock.mockResolvedValueOnce({
      hash: firstHash,
      signature: `${PasteTypeInt.TEXT}:${firstHash}`,
      pasteType: PasteTypeInt.TEXT,
      needsSanitizeSuppression: false,
      plainText: "first",
    });
    await dispatch({ type: "LOCAL_COPY", pasteId: 1 });
    await mod.pollClipboard();
    expect(createPasteDataMock).not.toHaveBeenCalled();

    clipboardSnapshot = { ...clipboardSnapshot, text: "second" };
    await mod.pollClipboard();
    expect(createPasteDataMock).toHaveBeenCalledTimes(1);
    expect(createPasteDataMock.mock.calls[0][0].hash).toBe(CrossPasteHash.hashText("second"));

    // 2. HTML LOCAL_COPY + LOCAL_COPY_WRITTEN reads Chrome-sanitized HTML immediately,
    //    then a brand-new HTML copy right after is ingested.
    createPasteDataMock.mockClear();
    const htmlA = "<b>alpha</b>";
    const htmlAHash = CrossPasteHash.hashText(htmlA);
    moveToTopMock.mockResolvedValueOnce({
      hash: htmlAHash,
      signature: `${PasteTypeInt.HTML}:${htmlAHash}`,
      pasteType: PasteTypeInt.HTML,
      needsSanitizeSuppression: true,
      plainText: "alpha",
    });
    await dispatch({ type: "LOCAL_COPY", pasteId: 2 });
    clipboardSnapshot = {
      ...clipboardSnapshot,
      text: "alpha",
      html: '<meta charset="utf-8"><b>alpha</b>',
    };
    await dispatch({ type: "LOCAL_COPY_WRITTEN" });
    await mod.pollClipboard(); // already synced sanitized signature -> no duplicate
    expect(createPasteDataMock).not.toHaveBeenCalled();

    // 3. Even WITHOUT LOCAL_COPY_WRITTEN, copying a distinct HTML snippet BEFORE the
    //    first poll is NOT swallowed because its visible plain text differs ("beta" != "alpha").
    moveToTopMock.mockResolvedValueOnce({
      hash: htmlAHash,
      signature: `${PasteTypeInt.HTML}:${htmlAHash}`,
      pasteType: PasteTypeInt.HTML,
      needsSanitizeSuppression: true,
      plainText: "alpha",
    });
    await dispatch({ type: "LOCAL_COPY", pasteId: 2 });
    clipboardSnapshot = {
      ...clipboardSnapshot,
      text: "beta",
      html: "<b>beta</b>",
    };
    await mod.pollClipboard();
    expect(createPasteDataMock).toHaveBeenCalledTimes(1);
    expect(createPasteDataMock.mock.calls[0][0].hash).toBe(
      CrossPasteHash.hashText("<b>beta</b>"),
    );
  });

  it("rejects oversized images before writing any blobs to BlobStore", async () => {
    const oversizedBytes = new Uint8Array(MAX_ITEM_SIZE + 1);
    let binary = "";
    const CHUNK = 0x8000;
    for (let i = 0; i < oversizedBytes.length; i += CHUNK) {
      binary += String.fromCharCode(...oversizedBytes.subarray(i, i + CHUNK));
    }
    const hugeDataUrl = `data:image/png;base64,${btoa(binary)}`;

    setupChromeStub(
      { local_app_instance_id: "inst-1" },
      {},
      async (msg) => {
        if (msg.type === "READ_CLIPBOARD") {
          return {
            text: null,
            html: null,
            htmlBackgroundColor: null,
            rtf: null,
            imageDataUrl: hugeDataUrl,
            files: null,
          };
        }
        return {};
      },
    );

    const mod = await loadServiceWorker();
    await mod.pollClipboard();

    expect(blobReplaceAllMock).not.toHaveBeenCalled();
    expect(createPasteDataMock).not.toHaveBeenCalled();
  });

  it("writes remote cloud text and Chrome-sanitized HTML to system clipboard with zero echo-loop recapture or re-upload", async () => {
    const { CrossPasteHash } = await import("@/shared/core");
    const sessionStore: Record<string, unknown> = {};
    let clipboardSnapshot: Record<string, unknown> = {
      text: null,
      html: null,
      htmlBackgroundColor: null,
      rtf: null,
      imageDataUrl: null,
      files: null,
    };

    setupChromeStub(
      { local_app_instance_id: "inst-1" },
      sessionStore,
      async (msg) => {
        if (msg.type === "WRITE_CLIPBOARD") {
          const p = msg.payload as {
            text: string | null;
            html: string | null;
            rtf: string | null;
          };
          // Simulate Chrome's HTML clipboard sanitizer injecting <meta> + fragment comments.
          clipboardSnapshot = {
            text: p.text,
            html: p.html
              ? `<meta charset="utf-8"><!--StartFragment-->${p.html}<!--EndFragment-->`
              : null,
            htmlBackgroundColor: null,
            rtf: p.rtf,
            imageDataUrl: null,
            files: null,
          };
          return { success: true };
        }
        if (msg.type === "READ_CLIPBOARD") {
          return clipboardSnapshot;
        }
        return {};
      },
    );

    const mod = await loadServiceWorker();
    const onLocalSpy = vi.spyOn(
      mod.getCloudSyncEngine(),
      "onLocalPasteCaptured",
    );

    // 1. Remote HTML arrives from peer device -> written to clipboard via offscreen.ts.
    const remoteHtml = "<b>from macOS</b>";
    const remoteHtmlHash = CrossPasteHash.hashText(remoteHtml);
    const wrote = await mod.writeRemotePasteToClipboard({
      id: 1000,
      appInstanceId: "inst-mac-1",
      originDeviceId: "dev-mac-1",
      pasteUuid: "01950000-0000-7000-8000-000000000101",
      remote: true,
      favorite: false,
      pasteAppearItem: {
        type: PasteType.HTML,
        identifiers: ["text/html"],
        hash: remoteHtmlHash,
        size: remoteHtml.length,
        html: remoteHtml,
      },
      pasteCollection: { pasteItems: [] },
      pasteType: PasteTypeInt.HTML,
      source: "Safari",
      size: remoteHtml.length,
      hash: remoteHtmlHash,
      pasteState: PasteState.LOADED,
      receivedAt: 1000,
    });
    expect(wrote).toBe(true);

    // Polling multiple times right after remote write MUST produce ZERO re-captures and ZERO re-uploads.
    await mod.pollClipboard();
    await mod.pollClipboard();
    expect(createPasteDataMock).not.toHaveBeenCalled();
    expect(onLocalSpy).not.toHaveBeenCalled();

    // Even if Chrome further re-wraps HTML on a subsequent read while the suppression window is open,
    // comparable visible plain text still suppresses the echo!
    const remoteHtml2 = "<i>second remote</i>";
    await mod.writeRemotePasteToClipboard({
      id: 2000,
      appInstanceId: "inst-mac-1",
      originDeviceId: "dev-mac-1",
      pasteUuid: "01950000-0000-7000-8000-000000000102",
      remote: true,
      favorite: false,
      pasteAppearItem: {
        type: PasteType.HTML,
        identifiers: ["text/html"],
        hash: CrossPasteHash.hashText(remoteHtml2),
        size: remoteHtml2.length,
        html: remoteHtml2,
      },
      pasteCollection: { pasteItems: [] },
      pasteType: PasteTypeInt.HTML,
      source: "Safari",
      size: remoteHtml2.length,
      hash: CrossPasteHash.hashText(remoteHtml2),
      pasteState: PasteState.LOADED,
      receivedAt: 2000,
    });
    // Mutate HTML markup again to a differently wrapped sanitized form with identical visible text.
    clipboardSnapshot = {
      ...clipboardSnapshot,
      html: `<html><body><span>${remoteHtml2}</span></body></html>`,
    };
    await mod.pollClipboard();
    expect(createPasteDataMock).not.toHaveBeenCalled();
    expect(onLocalSpy).not.toHaveBeenCalled();

    // 2. Immediately afterward, a genuine NEW local user copy IS captured and enqueued for upload.
    clipboardSnapshot = {
      text: "brand new user copy",
      html: null,
      htmlBackgroundColor: null,
      rtf: null,
      imageDataUrl: null,
      files: null,
    };
    await mod.pollClipboard();
    expect(createPasteDataMock).toHaveBeenCalledTimes(1);
    expect(createPasteDataMock.mock.calls[0][0].remote).toBe(false);
    expect(onLocalSpy).toHaveBeenCalledTimes(1);
  });

  it("restores native host detection and clipboard polling on cold watchdog alarm wakeup", async () => {
    let readCount = 0;
    const { getAlarmListener, connectNativeMock } = setupChromeStub(
      { local_app_instance_id: "inst-wake" },
      {},
      async (msg) => {
        if (msg.type === "READ_CLIPBOARD") {
          readCount += 1;
          return {
            text: null,
            html: null,
            htmlBackgroundColor: null,
            rtf: null,
            imageDataUrl: null,
            files: null,
          };
        }
        return {};
      },
      { nativeHostMode: "disconnect" },
    );

    const { CLOUD_SYNC_WATCHDOG_ALARM } = await import("@/shared/cloud");
    await loadServiceWorker();
    const onAlarm = getAlarmListener();
    expect(onAlarm).not.toBeNull();

    onAlarm!({ name: CLOUD_SYNC_WATCHDOG_ALARM });
    await vi.waitFor(() => {
      expect(connectNativeMock).toHaveBeenCalledTimes(1);
      expect(readCount).toBeGreaterThanOrEqual(1);
    });
  });

  it("surfaces atomic delete transaction failure on DELETE_PASTE instead of returning success", async () => {
    const { getListener } = setupChromeStub({ local_app_instance_id: "inst-del" }, {});
    deleteLocalPasteAtomicallyMock.mockRejectedValueOnce(new Error("idb_tx_aborted"));

    await loadServiceWorker();
    const listener = getListener()!;
    const response = (await new Promise<unknown>((resolve) => {
      listener({ type: "DELETE_PASTE", pasteId: 42 }, {}, resolve);
    })) as { success: boolean; error?: string };

    expect(response.success).toBe(false);
    expect(response.error).toContain("idb_tx_aborted");
  });

  it("commits IndexedDB-staged large files (<= 100 MiB) and images (<= 25 MiB) without base64 IPC bloat", async () => {
    const { CrossPasteHash } = await import("@/shared/core");
    const sessionStore: Record<string, unknown> = {};
    const bigFileSize = 9 * 1024 * 1024;
    const bigImgSize = 10 * 1024 * 1024;
    const fileContentHash = CrossPasteHash.hashText("staged-9mb-file");
    const imgContentHash = CrossPasteHash.hashText("staged-10mb-img");

    let clipboardSnapshot: Record<string, unknown> = {
      text: null,
      html: null,
      htmlBackgroundColor: null,
      rtf: null,
      imageDataUrl: null,
      stagedImage: null,
      files: [
        {
          name: "video-9mb.bin",
          size: bigFileSize,
          mimeType: "application/octet-stream",
          dataUrl: null,
          stagedBlobId: "stage-file-1",
          contentHash: fileContentHash,
        },
      ],
    };

    setupChromeStub(
      { local_app_instance_id: "inst-big" },
      sessionStore,
      async (msg) => (msg.type === "READ_CLIPBOARD" ? clipboardSnapshot : {}),
    );

    const mod = await loadServiceWorker();
    await mod.pollClipboard();

    expect(createPasteDataMock).toHaveBeenCalledTimes(1);
    expect(createPasteDataMock.mock.calls[0][0].pasteType).toBe(PasteTypeInt.FILE);
    expect(createPasteDataMock.mock.calls[0][0].size).toBe(bigFileSize);
    expect(blobCommitStagedMock).toHaveBeenCalledTimes(1);
    expect(blobCommitStagedMock.mock.calls[0][1]).toEqual([
      { name: "video-9mb.bin", stageId: "stage-file-1" },
    ]);
    // Staged blob was consumed by commitStaged so deleteStaged was NOT called for it.
    expect(blobDeleteStagedMock).not.toHaveBeenCalled();

    // Next capture: 10 MiB staged image -> accepted without inline dataUrl and committed to BlobStore.
    clipboardSnapshot = {
      text: null,
      html: null,
      htmlBackgroundColor: null,
      rtf: null,
      imageDataUrl: null,
      stagedImage: {
        name: "clipboard-image.png",
        size: bigImgSize,
        mimeType: "image/png",
        stagedBlobId: "stage-img-1",
        contentHash: imgContentHash,
      },
      files: null,
    };
    await mod.pollClipboard();

    expect(createPasteDataMock).toHaveBeenCalledTimes(2);
    expect(createPasteDataMock.mock.calls[1][0].pasteType).toBe(PasteTypeInt.IMAGE);
    expect(createPasteDataMock.mock.calls[1][0].size).toBe(bigImgSize);
    expect(createPasteDataMock.mock.calls[1][0].pasteAppearItem.dataUrl).toBeUndefined();
    expect(blobCommitStagedMock).toHaveBeenCalledTimes(2);
    expect(blobCommitStagedMock.mock.calls[1][1]).toEqual([
      { name: "clipboard-image.png", stageId: "stage-img-1" },
    ]);
  });

  it("pauses capture while desktop is connected and primes clipboard signature on exit to avoid duplicate recapture", async () => {
    const sessionStore: Record<string, unknown> = {};
    let clipboardText = "copied-while-desktop-running";
    const { getListener, portControls, setNativeHostMode } = setupChromeStub(
      { local_app_instance_id: "inst-desktop-guard" },
      sessionStore,
      async (msg) => {
        if (msg.type === "READ_CLIPBOARD") {
          return {
            text: clipboardText,
            html: null,
            htmlBackgroundColor: null,
            rtf: null,
            imageDataUrl: null,
            files: null,
          };
        }
        return {};
      },
      { nativeHostMode: "connected" },
    );

    const mod = await loadServiceWorker();
    loadedSw = mod;
    const listener = getListener()!;
    const dispatch = (message: Record<string, unknown>) =>
      new Promise<unknown>((resolve) => {
        listener(message, {}, resolve);
      });

    // Kick off runtime initialization and wait for connected native-host heartbeat.
    await dispatch({ type: "GET_DESKTOP_CONFLICT_STATE" });
    await vi.waitFor(async () => {
      const res = (await dispatch({ type: "GET_DESKTOP_CONFLICT_STATE" })) as {
        conflictState: { desktopConnected: boolean; capturePaused: boolean };
      };
      expect(res.conflictState.desktopConnected).toBe(true);
      expect(res.conflictState.capturePaused).toBe(true);
    });

    // Polling while desktop is connected MUST NOT capture or ingest anything.
    await mod.pollClipboard();
    expect(createPasteDataMock).not.toHaveBeenCalled();

    // Desktop exits -> onDisconnect primes lastSignature with "copied-while-desktop-running",
    // so polling immediately after exit MUST NOT duplicate-capture what desktop already uploaded!
    setNativeHostMode("disconnect");
    portControls[0].emitDisconnect();
    await vi.waitFor(async () => {
      const res = (await dispatch({ type: "GET_DESKTOP_CONFLICT_STATE" })) as {
        conflictState: { desktopConnected: boolean; capturePaused: boolean; kind: string };
      };
      expect(res.conflictState.desktopConnected).toBe(false);
      expect(res.conflictState.capturePaused).toBe(false);
      expect(res.conflictState.kind).toBe("none");
    });

    await mod.pollClipboard();
    expect(createPasteDataMock).not.toHaveBeenCalled();

    // A genuinely NEW user copy AFTER desktop exits IS captured once.
    clipboardText = "fresh-copy-after-desktop-exit";
    await mod.pollClipboard();
    expect(createPasteDataMock).toHaveBeenCalledTimes(1);
    expect(createPasteDataMock.mock.calls[0][0].pasteAppearItem.text).toBe(
      "fresh-copy-after-desktop-exit",
    );
  });

  it("prevents AB-BA deadlock when desktop connects and disconnects during an in-flight clipboard read", async () => {
    const sessionStore: Record<string, unknown> = {};
    let resolvePendingRead: ((v: unknown) => void) | null = null;
    let firstReadBlocked = true;

    setupChromeStub(
      { local_app_instance_id: "inst-deadlock-guard" },
      sessionStore,
      async (msg) => {
        if (msg.type === "READ_CLIPBOARD") {
          if (firstReadBlocked) {
            firstReadBlocked = false;
            return new Promise((resolve) => {
              resolvePendingRead = resolve;
            });
          }
          return {
            text: "primed-clipboard-text",
            html: null,
            htmlBackgroundColor: null,
            rtf: null,
            imageDataUrl: null,
            files: null,
          };
        }
        return {};
      },
      { nativeHostMode: "disconnect" },
    );

    const mod = await loadServiceWorker();
    const conflictManager = mod.getDesktopConflictManager();
    await conflictManager.hydrate();

    // Start pollClipboard() holding withClipboardLock on a slow READ_CLIPBOARD.
    const pollPromise = mod.pollClipboard();
    await vi.waitFor(() => {
      expect(resolvePendingRead).not.toBeNull();
    });

    // While READ_CLIPBOARD holds withClipboardLock, desktop connects then disconnects
    // (which triggers primeClipboardSignatureOnResume needing withClipboardLock).
    await conflictManager.onNativeHostHeartbeat({
      status: "running",
      cloudSignedIn: true,
      cloudSyncEnabled: true,
      accountFingerprint: "0123456789abcdef",
      receivedAt: Date.now(),
    });
    const disconnectPromise = conflictManager.onNativeHostDisconnected();

    // Conflict manager state reads MUST stay responsive (not deadlocked behind clipboard lock).
    const stateDuringPendingRead = await conflictManager.getState();
    expect(stateDuringPendingRead.desktopConnected).toBe(false);

    // Finish the in-flight clipboard read -> both pollClipboard and disconnectPromise resolve cleanly!
    resolvePendingRead!({
      text: "in-flight-local-copy",
      html: null,
      htmlBackgroundColor: null,
      rtf: null,
      imageDataUrl: null,
      files: null,
    });
    await Promise.all([pollPromise, disconnectPromise]);
    expect((await conflictManager.getState()).capturePaused).toBe(false);
  });

  it("aborts a queued writeRemotePasteToClipboard if desktop protection activates while waiting on clipboard lock", async () => {
    const { CrossPasteHash } = await import("@/shared/core");
    const sessionStore: Record<string, unknown> = {};
    let resolvePendingRead: ((v: unknown) => void) | null = null;
    const writeClipboardSpy = vi.fn(async () => ({ success: true }));

    setupChromeStub(
      { local_app_instance_id: "inst-write-guard" },
      sessionStore,
      async (msg) => {
        if (msg.type === "READ_CLIPBOARD") {
          return new Promise((resolve) => {
            resolvePendingRead = resolve;
          });
        }
        if (msg.type === "WRITE_CLIPBOARD") {
          return writeClipboardSpy();
        }
        return {};
      },
      { nativeHostMode: "disconnect" },
    );

    const mod = await loadServiceWorker();
    const conflictManager = mod.getDesktopConflictManager();
    await conflictManager.hydrate();

    // Hold withClipboardLock via pollClipboard().
    const pollPromise = mod.pollClipboard();
    await vi.waitFor(() => {
      expect(resolvePendingRead).not.toBeNull();
    });

    // Queue writeRemotePasteToClipboard behind pollClipboard() BEFORE protection activates.
    const remoteText = "from-phone";
    const remoteHash = CrossPasteHash.hashText(remoteText);
    const writePromise = mod.writeRemotePasteToClipboard({
      id: 3000,
      appInstanceId: "inst-ios-1",
      originDeviceId: "dev-ios-1",
      pasteUuid: "01950000-0000-7000-8000-000000000303",
      remote: true,
      favorite: false,
      pasteAppearItem: {
        type: PasteType.TEXT,
        identifiers: ["text/plain"],
        hash: remoteHash,
        size: remoteText.length,
        text: remoteText,
      },
      pasteCollection: { pasteItems: [] },
      pasteType: PasteTypeInt.TEXT,
      source: "iPhone",
      size: remoteText.length,
      hash: remoteHash,
      pasteState: PasteState.LOADED,
      receivedAt: 3000,
    });

    // Desktop connects and activates protection BEFORE pollClipboard finishes.
    await conflictManager.onNativeHostHeartbeat({
      status: "running",
      cloudSignedIn: true,
      cloudSyncEnabled: true,
      accountFingerprint: "0123456789abcdef",
      receivedAt: Date.now(),
    });
    expect(await conflictManager.isCapturePaused()).toBe(true);

    resolvePendingRead!({
      text: null,
      html: null,
      htmlBackgroundColor: null,
      rtf: null,
      imageDataUrl: null,
      files: null,
    });
    await pollPromise;
    const wrote = await writePromise;
    expect(wrote).toBe(false);
    expect(writeClipboardSpy).not.toHaveBeenCalled();
  });

  it("skips cloud outbox enqueue if the signed-in account changes between clipboard capture and upload enqueue", async () => {
    const sessionStore: Record<string, unknown> = {};
    setupChromeStub(
      { local_app_instance_id: "inst-account-pin" },
      sessionStore,
      async (msg) => {
        if (msg.type === "READ_CLIPBOARD") {
          return {
            text: "account-a-secret",
            html: null,
            htmlBackgroundColor: null,
            rtf: null,
            imageDataUrl: null,
            files: null,
          };
        }
        return {};
      },
      { nativeHostMode: "disconnect" },
    );

    const mod = await loadServiceWorker();
    const session = mod.getCloudSession();
    const engine = mod.getCloudSyncEngine();
    const conflictManager = mod.getDesktopConflictManager();
    const enqueueSpy = vi.spyOn(
      (await import("@/shared/storage/cloud-sync-store")).CloudSyncStore,
      "enqueueUpload",
    );

    let activeAccountId = "acc-A";
    vi.spyOn(session, "getSnapshot").mockImplementation(async () => ({
      status: "Ready",
      accountId: activeAccountId,
      deviceId: `dev-${activeAccountId}`,
      email: `${activeAccountId}@example.com`,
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
    }));

    // Simulate user switching from Account A -> Account B while heuristic detection runs.
    vi.spyOn(conflictManager, "onLocalPasteCaptured").mockImplementationOnce(
      async () => {
        activeAccountId = "acc-B";
        return conflictManager.getState();
      },
    );

    const outboxSpy = vi.spyOn(engine.outbox, "enqueueLocalPaste");
    await mod.pollClipboard();

    expect(outboxSpy).toHaveBeenCalledWith(
      expect.objectContaining({ remote: false }),
      { expectedAccountId: "acc-A" },
    );
    // Account B MUST NEVER receive an outbox upload entry for Account A's paste!
    expect(enqueueSpy).not.toHaveBeenCalled();
  });

  it("defers matching local upload while an unknown-device remote lookup is pending and suppresses duplicate enqueue once classified as same-OS desktop", async () => {
    const { CrossPasteHash } = await import("@/shared/core");
    const sessionStore: Record<string, unknown> = {};
    const dupText = "copied-during-unknown-device-refresh";
    const dupHash = CrossPasteHash.hashText(dupText);
    const otherText = "unrelated-text-not-delayed";
    let currentClipboardText = dupText;

    setupChromeStub(
      { local_app_instance_id: "inst-pending-lookup" },
      sessionStore,
      async (msg) => {
        if (msg.type === "READ_CLIPBOARD") {
          return {
            text: currentClipboardText,
            html: null,
            htmlBackgroundColor: null,
            rtf: null,
            imageDataUrl: null,
            files: null,
          };
        }
        return {};
      },
      { nativeHostMode: "disconnect" },
    );

    const mod = await loadServiceWorker();
    const session = mod.getCloudSession();
    const conflictManager = mod.getDesktopConflictManager();
    const { CloudSyncStore } = await import("@/shared/storage/cloud-sync-store");

    vi.spyOn(CloudSyncStore, "listAccountDevices").mockResolvedValue([]);
    vi.spyOn(CloudSyncStore, "replaceAccountDevices").mockImplementation(
      async (_acc, devs) =>
        devs.map((d) => ({
          ...d,
          key: `acc-pending:${d.deviceId}`,
          accountId: "acc-pending",
          updatedAt: Date.now(),
        })),
    );
    const enqueueSpy = vi
      .spyOn(CloudSyncStore, "enqueueUpload")
      .mockResolvedValue(null);

    vi.spyOn(session, "getSnapshot").mockResolvedValue({
      status: "Ready",
      accountId: "acc-pending",
      deviceId: "dev-ext-self",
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
      lastCheckedAt: Date.now(),
      revokedReason: null,
      revokedAt: null,
      resendCooldownUntil: null,
      resendCooldownEmail: null,
    });

    let resolveDevicesRefresh!: (res: {
      ok: true;
      value: {
        devices: Array<{
          deviceId: string;
          appInstanceId: string;
          name: string;
          platform: string;
          createdAt: number;
          lastSeenAt: number;
          online: boolean;
          isCurrent: boolean;
          isOwner: boolean;
          canRemove: boolean;
        }>;
        maxDevices: number;
        canManageDevices: boolean;
      };
    }) => void;
    vi.spyOn(session, "refreshDevices").mockImplementation(
      () =>
        new Promise((resolve) => {
          resolveDevicesRefresh = resolve as typeof resolveDevicesRefresh;
        }),
    );

    await conflictManager.hydrate();

    // 1. Unknown remote desktop item arrives -> starts delayed /v1/devices refresh.
    const now = Date.now();
    const remotePromise = conflictManager.onRemoteItemExamined({
      accountId: "acc-pending",
      selfDeviceId: "dev-ext-self",
      item: {
        itemId: "01950000-0000-7000-8000-000000000901",
        seq: 5,
        kind: "text",
        originDeviceId: "dev-unknown-mac",
        originAppInstanceId: "inst-unknown-mac",
        keyId: "key-1",
        cipherSize: 64,
        inlineCipher: "AAAA",
        blobCount: 0,
        createdAt: Math.floor(now / 1000),
        deleted: false,
      },
      payload: {
        schemaVersion: 1,
        pasteUuid: "01950000-0000-7000-8000-000000000901",
        pasteType: PasteTypeInt.TEXT,
        size: dupText.length,
        hash: dupHash,
        originCreateTime: now,
        collection: { pasteItems: [] },
        blobs: [],
      },
      examinedAt: now,
    });
    await vi.waitFor(() => {
      expect(resolveDevicesRefresh).toBeDefined();
    });

    // 2. Local clipboard captures the SAME content while /v1/devices is still in flight:
    //    pollClipboard() returns immediately without blocking, and does NOT enqueue duplicate yet!
    await mod.pollClipboard();
    expect(enqueueSpy).not.toHaveBeenCalled();

    // 3. An UNRELATED copy is NOT delayed by the pending lookup and enqueues immediately.
    currentClipboardText = otherText;
    await mod.pollClipboard();
    expect(enqueueSpy).toHaveBeenCalledTimes(1);

    // 4. /v1/devices resolves identifying "dev-unknown-mac" as same-OS macOS desktop ->
    //    heuristic conflict activates and the deferred duplicate upload is suppressed!
    resolveDevicesRefresh({
      ok: true,
      value: {
        devices: [
          {
            deviceId: "dev-unknown-mac",
            appInstanceId: "inst-unknown-mac",
            name: "MacBook Pro",
            platform: "macos",
            createdAt: 1,
            lastSeenAt: now,
            online: true,
            isCurrent: false,
            isOwner: true,
            canRemove: true,
          },
        ],
        maxDevices: 5,
        canManageDevices: true,
      },
    });
    await remotePromise;
    await new Promise((r) => setTimeout(r, 20));

    expect((await conflictManager.getState()).kind).toBe(
      "heuristic_duplicate_detected",
    );
    // Still ONLY 1 enqueue (for unrelated text); ZERO duplicate enqueue for dupText!
    expect(enqueueSpy).toHaveBeenCalledTimes(1);
  });

  it("never spawns duplicate concurrent polling loops when paused and resumed during an in-flight poll", async () => {
    vi.useFakeTimers();
    try {
      const sessionStore: Record<string, unknown> = {};
      let readCount = 0;
      let blockNextRead = false;
      let resolveBlockedRead: ((v: unknown) => void) | null = null;

      const { getAlarmListener } = setupChromeStub(
        { local_app_instance_id: "inst-loop-gen" },
        sessionStore,
        async (msg) => {
          if (msg.type === "READ_CLIPBOARD") {
            readCount += 1;
            if (blockNextRead) {
              blockNextRead = false;
              return new Promise((resolve) => {
                resolveBlockedRead = resolve;
              });
            }
            return {
              text: null,
              html: null,
              htmlBackgroundColor: null,
              rtf: null,
              imageDataUrl: null,
              files: null,
            };
          }
          return {};
        },
        { nativeHostMode: "disconnect" },
      );

      const { CLOUD_SYNC_WATCHDOG_ALARM } = await import("@/shared/cloud");
      const mod = await loadServiceWorker();
      const conflictManager = mod.getDesktopConflictManager();

      // Wake runtime via watchdog alarm to start the single clipboard polling loop.
      getAlarmListener()!({ name: CLOUD_SYNC_WATCHDOG_ALARM });
      await vi.advanceTimersByTimeAsync(50);
      expect(readCount).toBe(1);

      // Block the next scheduled poll read, advance 1s so loop #1 is suspended in pollClipboard().
      blockNextRead = true;
      await vi.advanceTimersByTimeAsync(1_000);
      expect(readCount).toBe(2);
      expect(resolveBlockedRead).not.toBeNull();

      // While loop #1 is suspended inside pollClipboard(), pause then resume (starting loop #2).
      await conflictManager.onNativeHostHeartbeat({
        status: "running",
        cloudSignedIn: true,
        cloudSyncEnabled: true,
        accountFingerprint: "0123456789abcdef",
        receivedAt: Date.now(),
      });
      const disconnectPromise = conflictManager.onNativeHostDisconnected();

      // Release loop #1's blocked read so both loop #1 unwinds and loop #2 resumes.
      resolveBlockedRead!({
        text: null,
        html: null,
        htmlBackgroundColor: null,
        rtf: null,
        imageDataUrl: null,
        files: null,
      });
      await disconnectPromise;
      await vi.advanceTimersByTimeAsync(50);

      // Over two consecutive 1-second intervals, readCount MUST grow by strictly +1 per tick (not +2!).
      const baseline = readCount;
      await vi.advanceTimersByTimeAsync(1_000);
      expect(readCount).toBe(baseline + 1);
      await vi.advanceTimersByTimeAsync(1_000);
      expect(readCount).toBe(baseline + 2);
    } finally {
      vi.useRealTimers();
    }
  });

  it("emits deduplicated item_too_large notices for oversized >100 MiB files and >25 MiB images and serves GET_PASTE_BY_ID", async () => {
    const localStore: Record<string, unknown> = {
      local_app_instance_id: "inst-oversize",
    };
    const sessionStore: Record<string, unknown> = {};
    const broadcasts: Array<Record<string, unknown>> = [];
    let currentReadResult: Record<string, unknown> = {
      text: null,
      html: null,
      htmlBackgroundColor: null,
      rtf: null,
      imageDataUrl: null,
      files: [
        {
          name: "movie.mkv",
          size: 101 * 1024 * 1024,
          mimeType: "video/x-matroska",
          dataUrl: null,
        },
      ],
    };

    const { getListener } = setupChromeStub(
      localStore,
      sessionStore,
      async (msg) => {
        if (msg.type === "READ_CLIPBOARD") {
          return currentReadResult;
        }
        broadcasts.push(msg);
        return {};
      },
      { nativeHostMode: "disconnect" },
    );

    const mod = await loadServiceWorker();
    vi.spyOn(mod.getCloudSession(), "getSnapshot").mockResolvedValue({
      status: "Ready",
      accountId: "acc-oversize",
      deviceId: "dev-ext",
      email: "alex@crosspaste.com",
      entitlement: {
        plan: "cloud_yearly",
        entitlementEndsAt: Math.floor(Date.now() / 1000) + 86_400,
        entitlementResolved: true,
        quota: {
          storageBytes: 5 * 1024 * 1024 * 1024,
          maxItemBytes: 100 * 1024 * 1024,
          retentionDays: 30,
        },
        usedBytes: 0,
      },
      canDeleteAccount: true,
      lastCheckedAt: Date.now(),
      revokedReason: null,
      revokedAt: null,
      resendCooldownUntil: null,
      resendCooldownEmail: null,
    });

    // Polling the same 101 MiB file twice emits item_too_large exactly once.
    await mod.pollClipboard();
    await mod.pollClipboard();

    const notices = () =>
      broadcasts.filter((m) => m.type === "CLOUD_SYNC_NOTICE");
    expect(notices()).toHaveLength(1);
    expect(
      (notices()[0].notice as { kind: string; pasteType: number }).kind,
    ).toBe("item_too_large");
    expect(
      (notices()[0].notice as { kind: string; pasteType: number }).pasteType,
    ).toBe(PasteTypeInt.FILE);

    // Switching clipboard to an oversized 26 MiB image emits a second notice once.
    currentReadResult = {
      text: null,
      html: null,
      htmlBackgroundColor: null,
      rtf: null,
      imageDataUrl: null,
      files: null,
      oversizedMedia: {
        pasteType: PasteTypeInt.IMAGE,
        actualBytes: 26 * 1024 * 1024,
        maxBytes: 25 * 1024 * 1024,
        fingerprint: "oversize:img:clipboard-image.png:image/png:27262976",
      },
    };
    await mod.pollClipboard();
    await mod.pollClipboard();

    expect(notices()).toHaveLength(2);
    expect(
      (notices()[1].notice as { kind: string; pasteType: number }).pasteType,
    ).toBe(PasteTypeInt.IMAGE);

    // Verify GET_PASTE_BY_ID returns the matching PasteData record.
    const fakePaste = { _id: 35, hash: "h35", pasteType: PasteTypeInt.IMAGE };
    getByIdMock.mockResolvedValueOnce(fakePaste);
    const resp = await new Promise<Record<string, unknown>>((resolve) => {
      getListener()!(
        { type: "GET_PASTE_BY_ID", pasteId: 35 },
        {},
        (r: unknown) => resolve(r as Record<string, unknown>),
      );
    });
    expect(resp).toEqual({ item: fakePaste });
  });
});
