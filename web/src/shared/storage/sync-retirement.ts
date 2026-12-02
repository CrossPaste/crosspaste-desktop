const LOCAL_INSTANCE_ID_KEY = "local_app_instance_id";
const LEGACY_CONNECTION_KEY = "connection_config";
const LEGACY_DEVICES_KEY = "devices";
const LEGACY_SERVER_KEYS_KEY = "server_keys";
const LEGACY_KEY_PAIR_KEY = "keypairs_der";
const LEGACY_OVERSIZE_NOTICES_KEY = "pending_oversize_notices";
const NOTICE_PENDING_KEY = "sync_retired_notice_pending";
const NOTICE_DISMISSED_KEY = "sync_retired_notice_dismissed";

const LEGACY_SYNC_KEYS = [
  LEGACY_CONNECTION_KEY,
  LEGACY_DEVICES_KEY,
  LEGACY_SERVER_KEYS_KEY,
  LEGACY_KEY_PAIR_KEY,
  LEGACY_OVERSIZE_NOTICES_KEY,
] as const;

interface LegacyConnectionConfig {
  appInstanceId?: string;
  targetAppInstanceId?: string;
  trusted?: boolean;
}

/**
 * Returns a stable local appInstanceId for clipboard records created by this
 * extension. Migrates the existing id from legacy `connection_config` when
 * present so existing records stay linked to the same identity.
 */
export async function ensureLocalAppInstanceId(): Promise<string> {
  const stored = await chrome.storage.local.get([
    LOCAL_INSTANCE_ID_KEY,
    LEGACY_CONNECTION_KEY,
  ]);
  const existing = stored[LOCAL_INSTANCE_ID_KEY];
  if (typeof existing === "string" && existing.length > 0) {
    return existing;
  }

  const legacy = stored[LEGACY_CONNECTION_KEY] as LegacyConnectionConfig | undefined;
  const id =
    typeof legacy?.appInstanceId === "string" && legacy.appInstanceId.length > 0
      ? legacy.appInstanceId
      : crypto.randomUUID();
  await chrome.storage.local.set({ [LOCAL_INSTANCE_ID_KEY]: id });
  return id;
}

/**
 * Retires legacy LAN sync state on upgrade. If the user previously had paired
 * devices and has not yet dismissed the retirement notice, arms a one-time
 * banner before removing the obsolete sync credentials and device list.
 * Local clipboard history (IndexedDB PasteStore/BlobStore) is untouched.
 */
export async function retireLegacySyncState(): Promise<void> {
  await ensureLocalAppInstanceId();

  const stored = await chrome.storage.local.get([
    LEGACY_DEVICES_KEY,
    LEGACY_CONNECTION_KEY,
    NOTICE_DISMISSED_KEY,
  ]);
  const legacyDevices = stored[LEGACY_DEVICES_KEY];
  const legacyConnection = stored[LEGACY_CONNECTION_KEY] as
    | LegacyConnectionConfig
    | undefined;
  const dismissed = stored[NOTICE_DISMISSED_KEY] === true;

  const hadPairedDevices =
    (Array.isArray(legacyDevices) && legacyDevices.length > 0) ||
    Boolean(legacyConnection?.trusted && legacyConnection?.targetAppInstanceId);

  if (hadPairedDevices && !dismissed) {
    await chrome.storage.local.set({ [NOTICE_PENDING_KEY]: true });
  }

  await chrome.storage.local.remove([...LEGACY_SYNC_KEYS]);
}

export async function isSyncRetiredNoticePending(): Promise<boolean> {
  const stored = await chrome.storage.local.get([
    NOTICE_PENDING_KEY,
    NOTICE_DISMISSED_KEY,
  ]);
  return stored[NOTICE_PENDING_KEY] === true && stored[NOTICE_DISMISSED_KEY] !== true;
}

export async function dismissSyncRetiredNotice(): Promise<void> {
  await chrome.storage.local.set({ [NOTICE_DISMISSED_KEY]: true });
  await chrome.storage.local.remove(NOTICE_PENDING_KEY);
}
