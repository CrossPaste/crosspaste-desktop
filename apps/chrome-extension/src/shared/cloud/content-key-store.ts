/**
 * Per-account local persistence for the 32-byte AES-256-GCM CrossPaste Cloud
 * content key (`GET /v1/account/content-key`).
 *
 * Security & isolation invariants:
 * - Stored under dedicated `cloud_content_key_<sha256(accountId)>` keys in
 *   `chrome.storage.local`, isolated from general session metadata (`cloud_session_state`)
 *   and bearer token storage (`cloud_session_token`).
 * - Validates `accountId` binding, `keyId`, `algorithm === "AES-256-GCM"`, `createdAt >= 0`,
 *   and exact 32-byte key length on load; corrupt or cross-account swapped entries are
 *   removed and treated as missing so callers safely re-fetch from the server.
 * - Actively erased on sign-out, terminal device revocation, account switch, or device
 *   signing-key rotation.
 * - Never logs raw key bytes or base64 key strings.
 */

import { base64Encode, sha256HexUtf8 } from "./encoding";
import { parseCloudContentKey, type CloudContentKey } from "./types";

export const CONTENT_KEY_STORAGE_PREFIX = "cloud_content_key_";
const STORED_SCHEMA_VERSION = 1;

interface StoredContentKeyRecord {
  readonly schemaVersion: number;
  readonly accountId: string;
  readonly keyId: string;
  readonly algorithm: string;
  readonly key: string;
  readonly createdAt: number;
}

export interface CloudContentKeyStore {
  load(accountId: string): Promise<CloudContentKey | null>;
  save(accountId: string, contentKey: CloudContentKey): Promise<boolean>;
  delete(accountId: string): Promise<boolean>;
  clearAll(): Promise<void>;
}

export function contentKeyStorageKey(accountId: string): string {
  return `${CONTENT_KEY_STORAGE_PREFIX}${sha256HexUtf8(accountId.trim())}`;
}

export class ChromeStorageCloudContentKeyStore implements CloudContentKeyStore {
  async load(accountId: string): Promise<CloudContentKey | null> {
    const normalized = accountId.trim();
    if (normalized.length === 0) return null;
    const storageKey = contentKeyStorageKey(normalized);

    let raw: unknown;
    try {
      const stored = await chrome.storage.local.get(storageKey);
      raw = stored[storageKey];
    } catch {
      return null;
    }

    if (raw === undefined || raw === null) {
      return null;
    }

    const parsed = decodeStoredRecord(normalized, raw);
    if (!parsed) {
      console.warn(
        "[CloudContentKeyStore] Removing corrupt or mismatched persisted content key",
      );
      await chrome.storage.local.remove(storageKey).catch(() => {});
      return null;
    }
    return parsed;
  }

  async save(accountId: string, contentKey: CloudContentKey): Promise<boolean> {
    const normalized = accountId.trim();
    if (normalized.length === 0) return false;
    const record: StoredContentKeyRecord = {
      schemaVersion: STORED_SCHEMA_VERSION,
      accountId: normalized,
      keyId: contentKey.keyId,
      algorithm: contentKey.algorithm,
      key: base64Encode(contentKey.keyBytes),
      createdAt: contentKey.createdAt,
    };
    const validated = decodeStoredRecord(normalized, record);
    if (!validated) return false;

    try {
      await chrome.storage.local.set({
        [contentKeyStorageKey(normalized)]: record,
      });
      return true;
    } catch {
      console.error("[CloudContentKeyStore] Failed to persist content key");
      return false;
    }
  }

  async delete(accountId: string): Promise<boolean> {
    const normalized = accountId.trim();
    if (normalized.length === 0) return true;
    try {
      await chrome.storage.local.remove(contentKeyStorageKey(normalized));
      return true;
    } catch {
      console.error("[CloudContentKeyStore] Failed to delete content key");
      return false;
    }
  }

  async clearAll(): Promise<void> {
    try {
      const all = await chrome.storage.local.get(null);
      const keys = Object.keys(all).filter((k) =>
        k.startsWith(CONTENT_KEY_STORAGE_PREFIX),
      );
      if (keys.length > 0) {
        await chrome.storage.local.remove(keys);
      }
    } catch {
      console.error("[CloudContentKeyStore] Failed to clear content keys");
    }
  }
}

export class InMemoryCloudContentKeyStore implements CloudContentKeyStore {
  private readonly keys = new Map<string, CloudContentKey>();

  async load(accountId: string): Promise<CloudContentKey | null> {
    const normalized = accountId.trim();
    if (normalized.length === 0) return null;
    const found = this.keys.get(normalized);
    if (!found) return null;
    return {
      ...found,
      keyBytes: new Uint8Array(found.keyBytes),
    };
  }

  async save(accountId: string, contentKey: CloudContentKey): Promise<boolean> {
    const normalized = accountId.trim();
    if (normalized.length === 0) return false;
    this.keys.set(normalized, {
      ...contentKey,
      keyBytes: new Uint8Array(contentKey.keyBytes),
    });
    return true;
  }

  async delete(accountId: string): Promise<boolean> {
    const normalized = accountId.trim();
    if (normalized.length === 0) return true;
    this.keys.delete(normalized);
    return true;
  }

  async clearAll(): Promise<void> {
    this.keys.clear();
  }

  size(): number {
    return this.keys.size;
  }
}

function decodeStoredRecord(
  expectedAccountId: string,
  raw: unknown,
): CloudContentKey | null {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return null;
  const rec = raw as Partial<StoredContentKeyRecord>;
  if (
    rec.schemaVersion !== STORED_SCHEMA_VERSION ||
    rec.accountId !== expectedAccountId ||
    typeof rec.keyId !== "string" ||
    typeof rec.algorithm !== "string" ||
    typeof rec.key !== "string" ||
    typeof rec.createdAt !== "number"
  ) {
    return null;
  }
  return parseCloudContentKey({
    keyId: rec.keyId,
    algorithm: rec.algorithm,
    key: rec.key,
    createdAt: rec.createdAt,
  });
}
