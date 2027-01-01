import { beforeEach, describe, expect, it, vi } from "vitest";

const getItemsMock = vi.fn();

vi.mock("@/shared/storage/paste-store", () => ({
  PasteStore: {
    getItems: (...args: unknown[]) => getItemsMock(...args),
    searchItems: vi.fn(async () => []),
    moveToTop: vi.fn(async () => null),
    deleteById: vi.fn(async () => null),
    purgeDeleted: vi.fn(async () => {}),
  },
}));

vi.mock("@/shared/storage/blob-store", () => ({
  BlobStore: {
    putAll: vi.fn(async () => {}),
    get: vi.fn(async () => null),
    deleteForPaste: vi.fn(async () => {}),
  },
}));

vi.mock("@/shared/core", () => ({
  CrossPasteHash: {
    hashText: vi.fn(() => "hash"),
    hashBytes: vi.fn(() => "hash"),
  },
}));

type MessageListener = (
  message: Record<string, unknown>,
  sender: unknown,
  sendResponse: (response: unknown) => void,
) => boolean | void;

describe("service-worker message handling", () => {
  beforeEach(() => {
    vi.resetModules();
    vi.unstubAllGlobals();
    getItemsMock.mockReset();
  });

  it("serves GET_PASTES promptly when native host handshake stalls and retires legacy keys", async () => {
    const localStore: Record<string, unknown> = {
      connection_config: { appInstanceId: "legacy-id-42" },
      devices: [{ targetAppInstanceId: "desktop-1", trusted: true }],
      sync_retired_notice_pending: true,
    };
    let onMessageListener: MessageListener | null = null;

    // Native port stays open indefinitely without ever sending a message or disconnecting.
    const stalledNativePort = {
      onMessage: { addListener: vi.fn() },
      onDisconnect: { addListener: vi.fn() },
      disconnect: vi.fn(),
    };

    vi.stubGlobal("chrome", {
      storage: {
        local: {
          get: vi.fn(async (keys?: string | string[] | Record<string, unknown> | null) => {
            if (keys == null) return { ...localStore };
            const list =
              typeof keys === "string"
                ? [keys]
                : Array.isArray(keys)
                  ? keys
                  : Object.keys(keys);
            const out: Record<string, unknown> = {};
            for (const k of list) {
              if (k in localStore) out[k] = localStore[k];
            }
            return out;
          }),
          set: vi.fn(async (items: Record<string, unknown>) => {
            Object.assign(localStore, items);
          }),
          remove: vi.fn(async (keys: string | string[]) => {
            for (const k of Array.isArray(keys) ? keys : [keys]) {
              delete localStore[k];
            }
          }),
        },
        session: {
          get: vi.fn(async () => ({})),
          set: vi.fn(async () => {}),
        },
      },
      runtime: {
        ContextType: { OFFSCREEN_DOCUMENT: "OFFSCREEN_DOCUMENT" },
        getContexts: vi.fn(async () => [{ contextType: "OFFSCREEN_DOCUMENT" }]),
        connectNative: vi.fn(() => stalledNativePort),
        sendMessage: vi.fn(async () => ({})),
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

    const sampleItems = [{ _id: 1, hash: "h1" }];
    getItemsMock.mockResolvedValue(sampleItems);

    await import("../service-worker");
    expect(onMessageListener).not.toBeNull();

    const dispatch = (message: Record<string, unknown>) =>
      new Promise<unknown>((resolve) => {
        const keepOpen = onMessageListener!(message, {}, resolve);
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
  });
});
