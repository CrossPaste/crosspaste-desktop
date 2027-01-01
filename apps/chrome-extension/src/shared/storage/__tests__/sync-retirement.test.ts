import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  ensureLocalAppInstanceId,
  retireLegacySyncState,
} from "../sync-retirement";

function installMockChromeStorage(initial: Record<string, unknown> = {}) {
  const store: Record<string, unknown> = { ...initial };
  const local = {
    get: vi.fn(async (keys?: string | string[] | Record<string, unknown> | null) => {
      if (keys == null) return { ...store };
      const keyList =
        typeof keys === "string"
          ? [keys]
          : Array.isArray(keys)
            ? keys
            : Object.keys(keys);
      const out: Record<string, unknown> = {};
      for (const k of keyList) {
        if (k in store) out[k] = store[k];
      }
      return out;
    }),
    set: vi.fn(async (items: Record<string, unknown>) => {
      Object.assign(store, items);
    }),
    remove: vi.fn(async (keys: string | string[]) => {
      for (const k of Array.isArray(keys) ? keys : [keys]) {
        delete store[k];
      }
    }),
  };
  vi.stubGlobal("chrome", { storage: { local } });
  return { store, local };
}

describe("sync-retirement", () => {
  beforeEach(() => {
    vi.unstubAllGlobals();
  });

  it("creates a stable local appInstanceId on fresh install", async () => {
    const { store, local } = installMockChromeStorage();

    await retireLegacySyncState();

    const id = await ensureLocalAppInstanceId();
    expect(id).toBeTruthy();
    expect(store.local_app_instance_id).toBe(id);
    expect(local.remove).not.toHaveBeenCalled();
  });

  it("migrates appInstanceId and clears legacy keys and sync_* keys idempotently", async () => {
    const { store, local } = installMockChromeStorage({
      connection_config: {
        appInstanceId: "legacy-id-123",
        host: "192.168.1.10",
        port: 13129,
        targetAppInstanceId: "peer-1",
        trusted: true,
      },
      devices: [{ targetAppInstanceId: "peer-1", trusted: true }],
      server_keys: { signPublicKey: "s", cryptPublicKey: "c" },
      keypairs_der: { signPublicKey: [1] },
      pending_oversize_notices: [{ type: "OVERSIZE_NOTICE" }],
      sync_retired_notice_pending: true,
      sync_retired_notice_dismissed: false,
      sync_legacy_cursor: 42,
      ui_language: "zh",
      ui_theme: "dark",
      cloud_account_id: "acct-1",
    });

    await retireLegacySyncState();

    expect(await ensureLocalAppInstanceId()).toBe("legacy-id-123");
    expect(store.devices).toBeUndefined();
    expect(store.connection_config).toBeUndefined();
    expect(store.server_keys).toBeUndefined();
    expect(store.keypairs_der).toBeUndefined();
    expect(store.pending_oversize_notices).toBeUndefined();
    expect(store.sync_retired_notice_pending).toBeUndefined();
    expect(store.sync_retired_notice_dismissed).toBeUndefined();
    expect(store.sync_legacy_cursor).toBeUndefined();
    // Unrelated user preferences and cloud state stay untouched
    expect(store.ui_language).toBe("zh");
    expect(store.ui_theme).toBe("dark");
    expect(store.cloud_account_id).toBe("acct-1");

    // Re-running migration is an idempotent no-op
    local.remove.mockClear();
    await retireLegacySyncState();
    expect(local.remove).not.toHaveBeenCalled();
    expect(await ensureLocalAppInstanceId()).toBe("legacy-id-123");
  });

  it("preserves an existing local_app_instance_id even if connection_config still exists", async () => {
    const { store } = installMockChromeStorage({
      local_app_instance_id: "existing-id",
      connection_config: {
        appInstanceId: "older-id",
      },
    });

    await retireLegacySyncState();

    expect(await ensureLocalAppInstanceId()).toBe("existing-id");
    expect(store.connection_config).toBeUndefined();
  });
});
