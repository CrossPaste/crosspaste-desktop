import { beforeEach, describe, expect, it, vi } from "vitest";
import { PasteTypeInt } from "@/shared/models/paste-item";
import { MAX_ITEM_SIZE } from "@/shared/paste/limits";

const getItemsMock = vi.fn();
const createPasteDataMock = vi.fn();
const markDeleteSameHashMock = vi.fn();
const evictOverLimitMock = vi.fn();
const filterUnreferencedBlobHashesMock = vi.fn();
const moveToTopMock = vi.fn();
const deleteByIdMock = vi.fn();
const purgeDeletedMock = vi.fn();
const blobReplaceAllMock = vi.fn();

vi.mock("@/shared/storage/paste-store", () => ({
  PasteStore: {
    getItems: (...args: unknown[]) => getItemsMock(...args),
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
    replaceAll: (...args: unknown[]) => blobReplaceAllMock(...args),
    get: vi.fn(async () => null),
    deleteForPaste: vi.fn(async () => {}),
  },
}));

type MessageListener = (
  message: Record<string, unknown>,
  sender: unknown,
  sendResponse: (response: unknown) => void,
) => boolean | void;

function setupChromeStub(
  localStore: Record<string, unknown>,
  sessionStore: Record<string, unknown>,
  sendMessageImpl?: (message: Record<string, unknown>) => Promise<unknown>,
) {
  let onMessageListener: MessageListener | null = null;
  const stalledNativePort = {
    onMessage: { addListener: vi.fn() },
    onDisconnect: { addListener: vi.fn() },
    disconnect: vi.fn(),
  };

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
      ContextType: { OFFSCREEN_DOCUMENT: "OFFSCREEN_DOCUMENT" },
      getContexts: vi.fn(async () => [{ contextType: "OFFSCREEN_DOCUMENT" }]),
      connectNative: vi.fn(() => stalledNativePort),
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
    },
    sidePanel: {
      open: vi.fn(async () => {}),
    },
    downloads: {
      download: vi.fn(async () => 1),
    },
  });

  return {
    getListener: () => onMessageListener,
  };
}

describe("service-worker message handling and clipboard polling", () => {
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

    await import("../service-worker");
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

    const mod = await import("../service-worker");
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

    const mod = await import("../service-worker");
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

    const mod = await import("../service-worker");
    await mod.pollClipboard();

    expect(blobReplaceAllMock).not.toHaveBeenCalled();
    expect(createPasteDataMock).not.toHaveBeenCalled();
  });
});
