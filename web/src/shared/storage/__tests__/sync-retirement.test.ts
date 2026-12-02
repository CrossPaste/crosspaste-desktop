import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  dismissSyncRetiredNotice,
  ensureLocalAppInstanceId,
  isSyncRetiredNoticePending,
  retireLegacySyncState,
} from "../sync-retirement";
import { extensionMessages } from "@/shared/i18n/extension-messages";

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

  it("creates a local appInstanceId on fresh install without arming the retirement banner", async () => {
    const { store } = installMockChromeStorage();

    await retireLegacySyncState();

    const id = await ensureLocalAppInstanceId();
    expect(id).toBeTruthy();
    expect(store.local_app_instance_id).toBe(id);
    expect(await isSyncRetiredNoticePending()).toBe(false);
  });

  it("migrates appInstanceId, clears legacy sync keys, and arms banner for users with paired devices", async () => {
    const { store } = installMockChromeStorage({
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
    });

    await retireLegacySyncState();

    expect(await ensureLocalAppInstanceId()).toBe("legacy-id-123");
    expect(store.devices).toBeUndefined();
    expect(store.connection_config).toBeUndefined();
    expect(store.server_keys).toBeUndefined();
    expect(store.keypairs_der).toBeUndefined();
    expect(store.pending_oversize_notices).toBeUndefined();
    expect(await isSyncRetiredNoticePending()).toBe(true);

    await dismissSyncRetiredNotice();
    expect(await isSyncRetiredNoticePending()).toBe(false);

    // Re-running startup migration does not re-arm a dismissed banner.
    await retireLegacySyncState();
    expect(await isSyncRetiredNoticePending()).toBe(false);
  });

  it("arms banner for legacy single-device trusted connection_config without devices list", async () => {
    installMockChromeStorage({
      connection_config: {
        appInstanceId: "single-device-id",
        targetAppInstanceId: "desktop-1",
        trusted: true,
      },
    });

    await retireLegacySyncState();

    expect(await ensureLocalAppInstanceId()).toBe("single-device-id");
    expect(await isSyncRetiredNoticePending()).toBe(true);
  });

  it("does not arm banner when legacy connection_config was never paired", async () => {
    installMockChromeStorage({
      connection_config: {
        appInstanceId: "unpaired-id",
        host: "",
        port: 0,
        targetAppInstanceId: "",
        trusted: false,
      },
    });

    await retireLegacySyncState();

    expect(await ensureLocalAppInstanceId()).toBe("unpaired-id");
    expect(await isSyncRetiredNoticePending()).toBe(false);
  });

  it("provides sync retirement notice translations for every supported locale", () => {
    const requiredKeys = [
      "sync_retired_banner",
      "sync_retired_learn_more",
      "sync_retired_title",
      "sync_retired_cloud_badge",
      "sync_retired_apology",
      "sync_retired_local_only",
      "sync_retired_cloud_coming",
      "sync_retired_desktop_hint",
    ];
    for (const [locale, messages] of Object.entries(extensionMessages)) {
      for (const key of requiredKeys) {
        expect(messages[key], `Missing ${key} in locale ${locale}`).toBeTruthy();
      }
    }
  });
});
