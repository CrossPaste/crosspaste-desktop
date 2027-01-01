/**
 * Shared types, account-fingerprint derivation, heartbeat parsing, and pure
 * state derivation for same-machine CrossPaste Desktop detection & cloud
 * duplicate-upload protection.
 *
 * Kept free of Service Worker / DOM side effects so both the MV3 Service Worker
 * and Side Panel React UI can import it directly.
 */

import { sha256HexUtf8 } from "@/shared/cloud/encoding";
import { normalizePlatformToken } from "@/shared/cloud/target-scope";

/** Must match `crates/crosspaste-app/src/native_messaging/protocol.rs`. */
export const ACCOUNT_FINGERPRINT_PREFIX = "crosspaste-host-match:";
const ACCOUNT_FINGERPRINT_HEX_LEN = 16; // first 8 bytes of SHA-256
const MAX_ACCOUNT_FINGERPRINT_CHARS = 64;

/** Real 128x128 PNG icon shipped in `manifest.json` and `dist/public/icons/icon-128.png`. */
export const DESKTOP_CONFLICT_NOTIFICATION_ICON_PATH = "public/icons/icon-128.png";
export const DESKTOP_CONFLICT_NOTIFICATION_ID = "crosspaste_desktop_conflict";

export const HEURISTIC_DUPLICATE_WINDOW_MS = 5_000;
export const HEURISTIC_ORIGIN_TIME_TOLERANCE_MS = 30_000;

export type DesktopOsPlatform = "macos" | "windows" | "linux";

export type DesktopConflictKind =
  | "none"
  | "desktop_running_local"
  | "desktop_cloud_duplicate_risk"
  | "heuristic_duplicate_detected";

export type DesktopConflictAccountMatch = "same" | "different" | "unknown" | "none";

/**
 * Parsed heartbeat message pushed from `com.crosspaste.desktop`.
 *
 * Modern `crosspaste native-messaging-host` pushes structured cloud fields;
 * legacy fallback scripts emit `{ status: "running" }` where cloud fields are `null`.
 */
export interface NativeHostHeartbeat {
  readonly status: "running";
  readonly cloudSignedIn: boolean | null;
  readonly cloudSyncEnabled: boolean | null;
  readonly accountFingerprint: string | null;
  readonly receivedAt: number;
}

/**
 * Inbound status frame sent from the Chrome extension to `com.crosspaste.desktop`
 * (matches `ExtensionStatusFrame` in `crates/crosspaste-app/src/native_messaging/protocol.rs`).
 */
export interface ExtensionStatusFrame {
  readonly type: "extension_status";
  readonly cloudSyncEnabled: boolean;
  readonly cloudSignedIn: boolean;
  readonly accountFingerprint: string | null;
  readonly extensionId?: string;
}

export interface HeuristicDuplicateMatch {
  readonly accountId: string;
  readonly originDeviceId: string;
  readonly originDeviceName: string | null;
  readonly platform: DesktopOsPlatform;
  readonly hash: string;
  readonly pasteType: number;
  readonly detectedAt: number;
}

export interface IgnoredHeuristicDevice {
  readonly deviceId: string;
  readonly deviceName: string | null;
  readonly platform: DesktopOsPlatform;
  readonly ignoredAt: number;
}

export interface DesktopConflictState {
  readonly kind: DesktopConflictKind;
  readonly desktopConnected: boolean;
  readonly desktopCloudSignedIn: boolean | null;
  readonly desktopCloudSyncEnabled: boolean | null;
  readonly desktopAccountFingerprint: string | null;
  readonly extensionCloudSignedIn: boolean;
  readonly extensionCloudSyncEnabled: boolean;
  readonly accountMatch: DesktopConflictAccountMatch;
  /** User explicitly opted in (via secondary confirmation) to keep syncing despite conflict. */
  readonly allowSyncDespiteConflict: boolean;
  /** Effective clipboard polling / auto-clipboard-write pause state. */
  readonly capturePaused: boolean;
  /** Effective cloud outbox upload pause state. */
  readonly uploadPaused: boolean;
  readonly heuristicMatch: HeuristicDuplicateMatch | null;
  readonly ignoredHeuristicDevices: readonly IgnoredHeuristicDevice[];
  readonly updatedAt: number;
}

export const INITIAL_DESKTOP_CONFLICT_STATE: DesktopConflictState = Object.freeze({
  kind: "none",
  desktopConnected: false,
  desktopCloudSignedIn: null,
  desktopCloudSyncEnabled: null,
  desktopAccountFingerprint: null,
  extensionCloudSignedIn: false,
  extensionCloudSyncEnabled: false,
  accountMatch: "none",
  allowSyncDespiteConflict: false,
  capturePaused: false,
  uploadPaused: false,
  heuristicMatch: null,
  ignoredHeuristicDevices: [],
  updatedAt: 0,
});

/**
 * Computes `SHA-256("crosspaste-host-match:" || accountId.trim())` truncated to the
 * first 16 lowercase hex characters, matching Rust `compute_account_fingerprint`.
 */
export function computeAccountFingerprint(
  accountId: string | null | undefined,
): string | null {
  const trimmed = (accountId ?? "").trim();
  if (trimmed.length === 0) return null;
  return sha256HexUtf8(`${ACCOUNT_FINGERPRINT_PREFIX}${trimmed}`).slice(
    0,
    ACCOUNT_FINGERPRINT_HEX_LEN,
  );
}

/** Normalizes a platform token into a desktop PC OS, or returns `null` for non-PC platforms. */
export function toDesktopOsPlatform(raw: string | null | undefined): DesktopOsPlatform | null {
  if (!raw) return null;
  const normalized = normalizePlatformToken(raw);
  if (normalized === "macos" || normalized === "windows" || normalized === "linux") {
    return normalized;
  }
  return null;
}

/** Sanitizes an untrusted fingerprint string from Native Messaging. */
export function sanitizeAccountFingerprint(raw: unknown): string | null {
  if (typeof raw !== "string") return null;
  const trimmed = raw.trim().toLowerCase();
  if (trimmed.length === 0 || trimmed.length > MAX_ACCOUNT_FINGERPRINT_CHARS) {
    return null;
  }
  return trimmed;
}

/**
 * Parses an inbound Native Messaging JSON payload from `com.crosspaste.desktop`.
 * Returns `null` when the payload is not a valid running status message.
 */
export function parseNativeHostMessage(
  raw: unknown,
  nowMs: number = Date.now(),
): NativeHostHeartbeat | null {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
    return null;
  }
  const obj = raw as Record<string, unknown>;
  if (obj.status !== "running") {
    return null;
  }

  const cloudSignedIn =
    typeof obj.cloudSignedIn === "boolean" ? obj.cloudSignedIn : null;
  const cloudSyncEnabled =
    typeof obj.cloudSyncEnabled === "boolean" ? obj.cloudSyncEnabled : null;
  const accountFingerprint = sanitizeAccountFingerprint(obj.accountFingerprint);

  return {
    status: "running",
    cloudSignedIn,
    cloudSyncEnabled,
    accountFingerprint,
    receivedAt: nowMs,
  };
}

/** Checks whether two heartbeats carry identical semantic fields (ignoring `receivedAt`). */
export function nativeHostHeartbeatEquals(
  a: NativeHostHeartbeat | null,
  b: NativeHostHeartbeat | null,
): boolean {
  if (a === b) return true;
  if (!a || !b) return false;
  return (
    a.status === b.status &&
    a.cloudSignedIn === b.cloudSignedIn &&
    a.cloudSyncEnabled === b.cloudSyncEnabled &&
    a.accountFingerprint === b.accountFingerprint
  );
}

/** Validates a 32-character Chrome extension ID (`a`..`p`). */
export function normalizeChromeExtensionId(raw: string | null | undefined): string | undefined {
  if (!raw) return undefined;
  const trimmed = raw.trim().toLowerCase();
  if (/^[a-p]{32}$/.test(trimmed)) {
    return trimmed;
  }
  return undefined;
}

export interface DeriveDesktopConflictInput {
  readonly desktopConnected: boolean;
  readonly nativeHost: NativeHostHeartbeat | null;
  readonly heuristicMatch: HeuristicDuplicateMatch | null;
  readonly extensionCloudSignedIn: boolean;
  readonly extensionCloudSyncEnabled: boolean;
  readonly extensionAccountId: string | null;
  readonly allowSyncDespiteConflict: boolean;
  readonly ignoredHeuristicDevices: readonly IgnoredHeuristicDevice[];
  readonly updatedAt: number;
}

/**
 * Pure state derivation for `DesktopConflictState`.
 *
 * Precedence:
 * 1. Level 1 Native Messaging (`desktopConnected === true`):
 *    - `desktop_cloud_duplicate_risk` when both desktop and extension have cloud sync enabled
 *      (whether signed into the same or different cloud accounts).
 *    - `desktop_running_local` when desktop is running locally (desktop not signed into cloud,
 *      desktop cloud sync off, legacy fallback script, or extension not syncing to cloud).
 * 2. Level 2 Heuristic (`desktopConnected === false` and active non-ignored `heuristicMatch`
 *    matching the currently signed-in cloud-syncing account):
 *    - `heuristic_duplicate_detected`.
 * 3. Otherwise `none`.
 *
 * Whenever `kind !== "none"`, capture & cloud upload pause by default unless the user has
 * explicitly confirmed `allowSyncDespiteConflict === true`.
 */
export function deriveDesktopConflictState(
  input: DeriveDesktopConflictInput,
): DesktopConflictState {
  const extFp = computeAccountFingerprint(input.extensionAccountId);
  const ignoredIds = new Set(input.ignoredHeuristicDevices.map((d) => d.deviceId));

  if (input.desktopConnected) {
    const deskSignedIn = input.nativeHost?.cloudSignedIn ?? null;
    const deskSyncEnabled = input.nativeHost?.cloudSyncEnabled ?? null;
    const deskFp = input.nativeHost?.accountFingerprint ?? null;

    let accountMatch: DesktopConflictAccountMatch = "none";
    if (input.extensionCloudSignedIn) {
      if (deskSignedIn === true) {
        if (deskFp && extFp) {
          accountMatch = deskFp === extFp ? "same" : "different";
        } else {
          accountMatch = "unknown";
        }
      } else if (deskSignedIn === null) {
        accountMatch = "unknown";
      }
    }

    const kind: DesktopConflictKind =
      deskSyncEnabled === true && input.extensionCloudSyncEnabled
        ? "desktop_cloud_duplicate_risk"
        : "desktop_running_local";

    const paused = !input.allowSyncDespiteConflict;
    return {
      kind,
      desktopConnected: true,
      desktopCloudSignedIn: deskSignedIn,
      desktopCloudSyncEnabled: deskSyncEnabled,
      desktopAccountFingerprint: deskFp,
      extensionCloudSignedIn: input.extensionCloudSignedIn,
      extensionCloudSyncEnabled: input.extensionCloudSyncEnabled,
      accountMatch,
      allowSyncDespiteConflict: input.allowSyncDespiteConflict,
      capturePaused: paused,
      uploadPaused: paused,
      heuristicMatch: null,
      ignoredHeuristicDevices: input.ignoredHeuristicDevices,
      updatedAt: input.updatedAt,
    };
  }

  const activeHeuristic =
    input.heuristicMatch &&
    input.extensionCloudSignedIn &&
    input.extensionCloudSyncEnabled &&
    input.extensionAccountId !== null &&
    input.heuristicMatch.accountId === input.extensionAccountId &&
    !ignoredIds.has(input.heuristicMatch.originDeviceId)
      ? input.heuristicMatch
      : null;

  if (activeHeuristic) {
    const paused = !input.allowSyncDespiteConflict;
    return {
      kind: "heuristic_duplicate_detected",
      desktopConnected: false,
      desktopCloudSignedIn: null,
      desktopCloudSyncEnabled: null,
      desktopAccountFingerprint: null,
      extensionCloudSignedIn: input.extensionCloudSignedIn,
      extensionCloudSyncEnabled: input.extensionCloudSyncEnabled,
      accountMatch: "same",
      allowSyncDespiteConflict: input.allowSyncDespiteConflict,
      capturePaused: paused,
      uploadPaused: paused,
      heuristicMatch: activeHeuristic,
      ignoredHeuristicDevices: input.ignoredHeuristicDevices,
      updatedAt: input.updatedAt,
    };
  }

  return {
    kind: "none",
    desktopConnected: false,
    desktopCloudSignedIn: null,
    desktopCloudSyncEnabled: null,
    desktopAccountFingerprint: null,
    extensionCloudSignedIn: input.extensionCloudSignedIn,
    extensionCloudSyncEnabled: input.extensionCloudSyncEnabled,
    accountMatch: "none",
    allowSyncDespiteConflict: input.allowSyncDespiteConflict,
    capturePaused: false,
    uploadPaused: false,
    heuristicMatch: null,
    ignoredHeuristicDevices: input.ignoredHeuristicDevices,
    updatedAt: input.updatedAt,
  };
}
