/**
 * Device identity (`appInstanceId`, default device name) and ECDSA P-256 signing
 * keypair management for CrossPaste Cloud passwordless device-token authentication.
 *
 * - Generates an ECDSA P-256 keypair via WebCrypto (`extractable: false` when
 *   persisted in IndexedDB so private key bytes cannot be exported after creation).
 * - Exports 91-byte DER SubjectPublicKeyInfo as standard base64 for registration.
 * - Signs `"crosspaste-cloud-auth" || deviceId || timestamp || nonce` and converts
 *   the 64-byte IEEE P1363 WebCrypto output to ASN.1 DER base64url.
 */

import { openDB, type IDBPDatabase } from "idb";
import { APP_VERSION } from "@/shared/app/version.generated";
import { ensureLocalAppInstanceId } from "@/shared/storage/sync-retirement";
import {
  derSignatureToRaw,
  deviceProofMessage,
  rawSignatureToDer,
} from "./der-signature";
import {
  base64Encode,
  base64UrlDecode,
  base64UrlEncode,
  sha256Hex,
  toArrayBufferView,
  utf8Encode,
} from "./encoding";
import { EXTENSION_CLOUD_PLATFORM } from "./target-scope";
import type { DeviceRegistration } from "./types";

export const MAX_APP_INSTANCE_ID_CHARS = 64;
export const MAX_DEVICE_NAME_CHARS = 64;
export const MAX_CLIENT_VERSION_CHARS = 32;
export const DEVICE_NONCE_BYTES = 24; // 32 unpadded base64url chars (server requires >= 22)

const STORAGE_KEY_DEVICE_NAME = "cloud_device_name";
const STORAGE_KEY_DEVICE_KEY_FALLBACK = "cloud_device_signing_key_v1";

const IDB_NAME = "crosspaste-cloud-keys";
const IDB_VERSION = 1;
const IDB_STORE_DEVICE_KEYS = "device_keys";
const IDB_PRIMARY_KEY_ID = "primary";

const ECDSA_P256_KEY_ALGO: EcKeyGenParams = {
  name: "ECDSA",
  namedCurve: "P-256",
};

const ECDSA_SIGN_ALGO: EcdsaParams = {
  name: "ECDSA",
  hash: "SHA-256",
};

function truncateChars(value: string, maxChars: number): string {
  const chars = [...value];
  return chars.length <= maxChars ? value : chars.slice(0, maxChars).join("");
}

/**
 * Returns the persisted extension `appInstanceId` guaranteed to be non-empty and
 * `<= 64` characters, migrating from `sync-retirement.ts` (`local_app_instance_id`).
 */
export async function ensureCloudAppInstanceId(): Promise<string> {
  const raw = await ensureLocalAppInstanceId();
  const trimmed = raw.trim();
  if (trimmed.length === 0) {
    const fresh = crypto.randomUUID();
    await chrome.storage.local.set({ local_app_instance_id: fresh });
    return fresh;
  }
  const clamped = truncateChars(trimmed, MAX_APP_INSTANCE_ID_CHARS);
  if (clamped !== raw) {
    await chrome.storage.local.set({ local_app_instance_id: clamped });
  }
  return clamped;
}

/** Detects a human-friendly default device name (e.g. `Chrome on macOS`). */
export async function detectDefaultDeviceName(): Promise<string> {
  const platformOs = await readChromePlatformOs();
  switch (platformOs) {
    case "mac":
      return "Chrome on macOS";
    case "win":
      return "Chrome on Windows";
    case "linux":
      return "Chrome on Linux";
    case "cros":
      return "Chrome on ChromeOS";
    case "android":
      return "Chrome on Android";
    case "openbsd":
      return "Chrome on OpenBSD";
    case "fuchsia":
      return "Chrome on Fuchsia";
    default:
      return detectDeviceNameFromNavigator();
  }
}

async function readChromePlatformOs(): Promise<string | null> {
  try {
    if (
      typeof chrome !== "undefined" &&
      typeof chrome.runtime?.getPlatformInfo === "function"
    ) {
      const info = await chrome.runtime.getPlatformInfo();
      return info?.os ?? null;
    }
  } catch {
    // Fall back to navigator detection.
  }
  return null;
}

function detectDeviceNameFromNavigator(): string {
  const nav = globalThis.navigator as
    | (Navigator & { userAgentData?: { platform?: string } })
    | undefined;
  const rawPlatform = (
    nav?.userAgentData?.platform ??
    nav?.platform ??
    nav?.userAgent ??
    ""
  ).toLowerCase();

  if (rawPlatform.includes("mac")) return "Chrome on macOS";
  if (rawPlatform.includes("win")) return "Chrome on Windows";
  if (rawPlatform.includes("cros")) return "Chrome on ChromeOS";
  if (rawPlatform.includes("android")) return "Chrome on Android";
  if (rawPlatform.includes("linux")) return "Chrome on Linux";
  return "Chrome";
}

/** Returns the persisted device name or the auto-detected OS default (`<= 64` chars). */
export async function getCloudDeviceName(): Promise<string> {
  try {
    const stored = await chrome.storage.local.get(STORAGE_KEY_DEVICE_NAME);
    const saved = stored[STORAGE_KEY_DEVICE_NAME];
    if (typeof saved === "string" && saved.trim().length > 0) {
      return truncateChars(saved.trim(), MAX_DEVICE_NAME_CHARS);
    }
  } catch {
    // Fall back to auto-detection if storage is temporarily unavailable.
  }
  return truncateChars(await detectDefaultDeviceName(), MAX_DEVICE_NAME_CHARS);
}

/** Persists a custom device name (`<= 64` chars) in `chrome.storage.local`. */
export async function setCloudDeviceName(name: string): Promise<string> {
  const trimmed = name.trim();
  const normalized =
    trimmed.length > 0
      ? truncateChars(trimmed, MAX_DEVICE_NAME_CHARS)
      : truncateChars(await detectDefaultDeviceName(), MAX_DEVICE_NAME_CHARS);
  await chrome.storage.local.set({ [STORAGE_KEY_DEVICE_NAME]: normalized });
  return normalized;
}

// ─── ECDSA P-256 Device Key ─────────────────────────────────────────────

export class CloudDeviceKey {
  readonly privateKey: CryptoKey;
  readonly publicKey: CryptoKey;
  readonly spkiDer: Uint8Array<ArrayBuffer>;
  readonly spkiBase64: string;
  readonly keyFingerprint: string;

  private constructor(
    privateKey: CryptoKey,
    publicKey: CryptoKey,
    spkiDer: Uint8Array<ArrayBuffer>,
    spkiBase64: string,
    keyFingerprint: string,
  ) {
    this.privateKey = privateKey;
    this.publicKey = publicKey;
    this.spkiDer = spkiDer;
    this.spkiBase64 = spkiBase64;
    this.keyFingerprint = keyFingerprint;
  }

  /**
   * Generates a fresh ECDSA P-256 keypair. Pass `extractable = false` (default)
   * when storing in IndexedDB so private key bytes cannot be exported.
   */
  static async generate(extractable = false): Promise<CloudDeviceKey> {
    const pair = await crypto.subtle.generateKey(
      ECDSA_P256_KEY_ALGO,
      extractable,
      ["sign", "verify"],
    );
    return CloudDeviceKey.fromKeyPair(pair);
  }

  static async fromKeyPair(pair: CryptoKeyPair): Promise<CloudDeviceKey> {
    const spkiBuf = await crypto.subtle.exportKey("spki", pair.publicKey);
    const spkiDer = new Uint8Array(spkiBuf);
    const spkiBase64 = base64Encode(spkiDer);
    const keyFingerprint = sha256Hex(spkiDer);
    return new CloudDeviceKey(
      pair.privateKey,
      pair.publicKey,
      spkiDer,
      spkiBase64,
      keyFingerprint,
    );
  }

  /** Standard base64 DER SubjectPublicKeyInfo (`signPublicKey` on registration). */
  publicKeyBase64(): string {
    return this.spkiBase64;
  }

  /** Lowercase hex SHA-256 of the DER SPKI public key. */
  fingerprint(): string {
    return this.keyFingerprint;
  }

  /** Generates a 24-byte cryptographic nonce as 32 unpadded base64url chars. */
  static randomNonce(): string {
    const bytes = new Uint8Array(DEVICE_NONCE_BYTES);
    crypto.getRandomValues(bytes);
    return base64UrlEncode(bytes);
  }

  /**
   * Signs `"crosspaste-cloud-auth" || deviceId || timestamp || nonce` with ECDSA
   * P-256 / SHA-256, converting WebCrypto's 64-byte IEEE P1363 output to ASN.1 DER
   * and encoding as unpadded base64url (matching `crosspaste-cloud`).
   */
  async signProof(
    deviceId: string,
    timestamp: number,
    nonce: string,
  ): Promise<string> {
    const message = utf8Encode(deviceProofMessage(deviceId, timestamp, nonce));
    const rawBuf = await crypto.subtle.sign(
      ECDSA_SIGN_ALGO,
      this.privateKey,
      message,
    );
    const der = rawSignatureToDer(new Uint8Array(rawBuf));
    return base64UrlEncode(der);
  }

  /** Verifies a DER base64url proof against this device key's public key. */
  async verifyProof(
    deviceId: string,
    timestamp: number,
    nonce: string,
    signatureDerBase64Url: string,
  ): Promise<boolean> {
    let raw: Uint8Array<ArrayBuffer>;
    try {
      raw = derSignatureToRaw(base64UrlDecode(signatureDerBase64Url));
    } catch {
      return false;
    }
    const message = utf8Encode(deviceProofMessage(deviceId, timestamp, nonce));
    return crypto.subtle.verify(
      ECDSA_SIGN_ALGO,
      this.publicKey,
      toArrayBufferView(raw),
      message,
    );
  }
}

// ─── Device Key Persistence ─────────────────────────────────────────────

export interface DeviceKeyStore {
  load(): Promise<CloudDeviceKey | null>;
  generateAndSave(): Promise<CloudDeviceKey>;
  clear(): Promise<void>;
}

interface StoredIdbDeviceKeyRecord {
  readonly schemaVersion: 1;
  readonly keyPair: CryptoKeyPair;
  readonly spkiBase64: string;
  readonly fingerprint: string;
  readonly createdAt: number;
}

/**
 * Primary MV3 persistence store: keeps a non-extractable WebCrypto ECDSA P-256
 * `CryptoKeyPair` inside IndexedDB (`crosspaste-cloud-keys`), where Chrome
 * structured-clones the key handle without exposing raw private key material.
 */
export class IndexedDbDeviceKeyStore implements DeviceKeyStore {
  private readonly dbName: string;

  constructor(dbName: string = IDB_NAME) {
    this.dbName = dbName;
  }

  private async open(): Promise<IDBPDatabase> {
    return openDB(this.dbName, IDB_VERSION, {
      upgrade(db) {
        if (!db.objectStoreNames.contains(IDB_STORE_DEVICE_KEYS)) {
          db.createObjectStore(IDB_STORE_DEVICE_KEYS);
        }
      },
    });
  }

  async load(): Promise<CloudDeviceKey | null> {
    try {
      const db = await this.open();
      const record = (await db.get(
        IDB_STORE_DEVICE_KEYS,
        IDB_PRIMARY_KEY_ID,
      )) as StoredIdbDeviceKeyRecord | undefined;
      if (!record?.keyPair?.privateKey || !record?.keyPair?.publicKey) {
        return null;
      }
      return await CloudDeviceKey.fromKeyPair(record.keyPair);
    } catch {
      return null;
    }
  }

  async generateAndSave(): Promise<CloudDeviceKey> {
    const key = await CloudDeviceKey.generate(false);
    const db = await this.open();
    const record: StoredIdbDeviceKeyRecord = {
      schemaVersion: 1,
      keyPair: {
        privateKey: key.privateKey,
        publicKey: key.publicKey,
      },
      spkiBase64: key.publicKeyBase64(),
      fingerprint: key.fingerprint(),
      createdAt: Date.now(),
    };
    await db.put(IDB_STORE_DEVICE_KEYS, record, IDB_PRIMARY_KEY_ID);
    return key;
  }

  async clear(): Promise<void> {
    const db = await this.open();
    await db.delete(IDB_STORE_DEVICE_KEYS, IDB_PRIMARY_KEY_ID);
  }
}

interface StoredChromeDeviceKeyRecord {
  readonly schemaVersion: 1;
  readonly privateJwk: JsonWebKey;
  readonly publicJwk: JsonWebKey;
  readonly createdAt: number;
}

/**
 * Isolated `chrome.storage.local` fallback store used when IndexedDB is unavailable
 * (e.g. non-IDB environments). Re-imports private keys as non-extractable on load.
 */
export class ChromeStorageDeviceKeyStore implements DeviceKeyStore {
  private readonly storageKey: string;

  constructor(storageKey: string = STORAGE_KEY_DEVICE_KEY_FALLBACK) {
    this.storageKey = storageKey;
  }

  async load(): Promise<CloudDeviceKey | null> {
    try {
      const stored = await chrome.storage.local.get(this.storageKey);
      const record = stored[this.storageKey] as
        | StoredChromeDeviceKeyRecord
        | undefined;
      if (
        record?.schemaVersion !== 1 ||
        !record.privateJwk ||
        !record.publicJwk
      ) {
        return null;
      }
      const [privateKey, publicKey] = await Promise.all([
        crypto.subtle.importKey(
          "jwk",
          record.privateJwk,
          ECDSA_P256_KEY_ALGO,
          false,
          ["sign"],
        ),
        crypto.subtle.importKey(
          "jwk",
          record.publicJwk,
          ECDSA_P256_KEY_ALGO,
          true,
          ["verify"],
        ),
      ]);
      return await CloudDeviceKey.fromKeyPair({ privateKey, publicKey });
    } catch {
      return null;
    }
  }

  async generateAndSave(): Promise<CloudDeviceKey> {
    const extractablePair = await crypto.subtle.generateKey(
      ECDSA_P256_KEY_ALGO,
      true,
      ["sign", "verify"],
    );
    const [privateJwk, publicJwk] = await Promise.all([
      crypto.subtle.exportKey("jwk", extractablePair.privateKey),
      crypto.subtle.exportKey("jwk", extractablePair.publicKey),
    ]);
    const record: StoredChromeDeviceKeyRecord = {
      schemaVersion: 1,
      privateJwk,
      publicJwk,
      createdAt: Date.now(),
    };
    await chrome.storage.local.set({ [this.storageKey]: record });
    // Return a non-extractable runtime handle.
    const privateKey = await crypto.subtle.importKey(
      "jwk",
      privateJwk,
      ECDSA_P256_KEY_ALGO,
      false,
      ["sign"],
    );
    return CloudDeviceKey.fromKeyPair({
      privateKey,
      publicKey: extractablePair.publicKey,
    });
  }

  async clear(): Promise<void> {
    await chrome.storage.local.remove(this.storageKey);
  }
}

/** Fast in-memory `DeviceKeyStore` for unit tests. */
export class InMemoryDeviceKeyStore implements DeviceKeyStore {
  private current: CloudDeviceKey | null;

  constructor(initial: CloudDeviceKey | null = null) {
    this.current = initial;
  }

  async load(): Promise<CloudDeviceKey | null> {
    return this.current;
  }

  async generateAndSave(): Promise<CloudDeviceKey> {
    this.current = await CloudDeviceKey.generate(false);
    return this.current;
  }

  async clear(): Promise<void> {
    this.current = null;
  }

  /** Test helper to simulate local signing key rotation. */
  setKey(key: CloudDeviceKey | null): void {
    this.current = key;
  }
}

export function createDefaultDeviceKeyStore(): DeviceKeyStore {
  if (typeof indexedDB !== "undefined") {
    return new IndexedDbDeviceKeyStore();
  }
  return new ChromeStorageDeviceKeyStore();
}

// ─── Identity Provider ──────────────────────────────────────────────────

export interface CloudDeviceIdentityOptions {
  readonly keyStore?: DeviceKeyStore;
  readonly getAppInstanceId?: () => Promise<string>;
  readonly getDeviceName?: () => Promise<string>;
  readonly clientVersion?: string;
}

/**
 * Single-flight coordinator that loads or creates the extension's persistent ECDSA
 * P-256 signing key and constructs `DeviceRegistration` payloads with fixed
 * `platform: "extension"`.
 */
export class CloudDeviceIdentityProvider {
  private readonly keyStore: DeviceKeyStore;
  private readonly getAppInstanceIdFn: () => Promise<string>;
  private readonly getDeviceNameFn: () => Promise<string>;
  private readonly clientVersion: string;
  private pendingKeyLoad: Promise<CloudDeviceKey> | null = null;

  constructor(options: CloudDeviceIdentityOptions = {}) {
    this.keyStore = options.keyStore ?? createDefaultDeviceKeyStore();
    this.getAppInstanceIdFn =
      options.getAppInstanceId ?? ensureCloudAppInstanceId;
    this.getDeviceNameFn = options.getDeviceName ?? getCloudDeviceName;
    this.clientVersion = truncateChars(
      (options.clientVersion ?? APP_VERSION).trim(),
      MAX_CLIENT_VERSION_CHARS,
    );
  }

  /**
   * Loads the persisted device signing key (or generates & persists one once on
   * fresh install). Coalesces concurrent calls so two parallel callers never
   * generate conflicting keys.
   */
  async getOrCreateDeviceKey(): Promise<CloudDeviceKey> {
    if (!this.pendingKeyLoad) {
      this.pendingKeyLoad = (async () => {
        const existing = await this.keyStore.load();
        if (existing) return existing;
        return await this.keyStore.generateAndSave();
      })().finally(() => {
        this.pendingKeyLoad = null;
      });
    }
    return this.pendingKeyLoad;
  }

  /** Reads the persisted key without generating a new one if absent. */
  async loadExistingDeviceKey(): Promise<CloudDeviceKey | null> {
    return this.keyStore.load();
  }

  async buildDeviceRegistration(): Promise<{
    device: DeviceRegistration;
    deviceKey: CloudDeviceKey;
  }> {
    const [appInstanceIdRaw, rawName, deviceKey] = await Promise.all([
      this.getAppInstanceIdFn(),
      this.getDeviceNameFn(),
      this.getOrCreateDeviceKey(),
    ]);
    const appInstanceId = truncateChars(
      appInstanceIdRaw.trim(),
      MAX_APP_INSTANCE_ID_CHARS,
    );
    const trimmedName = rawName.trim();
    const name =
      trimmedName.length > 0
        ? truncateChars(trimmedName, MAX_DEVICE_NAME_CHARS)
        : "Chrome";

    const device: DeviceRegistration = {
      appInstanceId,
      name,
      platform: EXTENSION_CLOUD_PLATFORM,
      signPublicKey: deviceKey.publicKeyBase64(),
      ...(this.clientVersion.length > 0
        ? { clientVersion: this.clientVersion }
        : {}),
    };
    return { device, deviceKey };
  }
}
