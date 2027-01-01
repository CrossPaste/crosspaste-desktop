const LOCAL_INSTANCE_ID_KEY = "local_app_instance_id";
const LEGACY_CONNECTION_KEY = "connection_config";
const LEGACY_DEVICES_KEY = "devices";
const LEGACY_SERVER_KEYS_KEY = "server_keys";
const LEGACY_KEY_PAIR_KEY = "keypairs_der";
const LEGACY_OVERSIZE_NOTICES_KEY = "pending_oversize_notices";
const LEGACY_SYNC_PREFIX = "sync_";

const LEGACY_SYNC_KEYS: readonly string[] = [
  LEGACY_CONNECTION_KEY,
  LEGACY_DEVICES_KEY,
  LEGACY_SERVER_KEYS_KEY,
  LEGACY_KEY_PAIR_KEY,
  LEGACY_OVERSIZE_NOTICES_KEY,
];

interface LegacyConnectionConfig {
  appInstanceId?: string;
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
 * Idempotently cleans up obsolete legacy storage keys from earlier extension
 * releases (pre-cloud sync credentials, paired device records, and any legacy
 * `sync_*` keys) while preserving `local_app_instance_id`, user preferences,
 * and IndexedDB clipboard history (`PasteStore` / `BlobStore`).
 */
export async function retireLegacySyncState(): Promise<void> {
  await ensureLocalAppInstanceId();

  const allStored = await chrome.storage.local.get(null);
  const keysToRemove = new Set<string>();

  for (const key of LEGACY_SYNC_KEYS) {
    if (key in allStored) {
      keysToRemove.add(key);
    }
  }
  for (const key of Object.keys(allStored)) {
    if (key.startsWith(LEGACY_SYNC_PREFIX)) {
      keysToRemove.add(key);
    }
  }

  if (keysToRemove.size > 0) {
    await chrome.storage.local.remove([...keysToRemove]);
  }
}
