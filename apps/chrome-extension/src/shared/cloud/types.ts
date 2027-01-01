/**
 * Wire DTOs and domain models for CrossPaste Cloud (`crosspaste-cloud/docs/openapi.yaml`
 * and `crates/crosspaste-app/src/account/types.rs`).
 */

import { decodeStrictBase64 } from "./encoding";
import { ALGORITHM, KEY_SIZE_BYTES } from "./envelope-types";
import type { EXTENSION_CLOUD_PLATFORM } from "./target-scope";

export type CloudPlan =
  | "none"
  | "cloud_monthly"
  | "cloud_yearly"
  | "cloud_lifetime";

export function normalizeCloudPlan(raw: unknown): CloudPlan {
  if (typeof raw !== "string") return "none";
  switch (raw.trim().toLowerCase()) {
    case "cloud_monthly":
      return "cloud_monthly";
    case "cloud_yearly":
      return "cloud_yearly";
    case "cloud_lifetime":
      return "cloud_lifetime";
    default:
      return "none";
  }
}

export function hasCloudEntitlement(plan: CloudPlan): boolean {
  return plan !== "none";
}

export interface CloudQuota {
  readonly storageBytes: number;
  readonly maxItemBytes: number;
  readonly retentionDays: number;
}

export const EMPTY_CLOUD_QUOTA: CloudQuota = Object.freeze({
  storageBytes: 0,
  maxItemBytes: 0,
  retentionDays: 0,
});

export interface CloudEntitlement {
  readonly plan: CloudPlan;
  /** Unix epoch seconds; `null` for `none`, `cloud_lifetime`, or before `/v1/account` is fetched. */
  readonly entitlementEndsAt: number | null;
  readonly entitlementResolved: boolean;
  readonly quota: CloudQuota;
  readonly usedBytes: number;
}

export const EMPTY_CLOUD_ENTITLEMENT: CloudEntitlement = Object.freeze({
  plan: "none",
  entitlementEndsAt: null,
  entitlementResolved: false,
  quota: EMPTY_CLOUD_QUOTA,
  usedBytes: 0,
});

export interface DeviceRegistration {
  readonly appInstanceId: string;
  readonly name: string;
  readonly platform: typeof EXTENSION_CLOUD_PLATFORM;
  /** Standard base64 DER SubjectPublicKeyInfo for ECDSA P-256. */
  readonly signPublicKey: string;
  readonly clientVersion?: string;
}

export interface EmailCodeStartRequest {
  readonly email: string;
}

export interface EmailCodeStartResponse {
  readonly challengeId: string;
  readonly retryAfterSeconds: number;
  readonly expiresInSeconds: number;
}

export interface EmailCodeVerifyRequest {
  readonly challengeId: string;
  readonly code: string;
  readonly device: DeviceRegistration;
}

export interface DeviceTokenRequest {
  readonly deviceId: string;
  readonly timestamp: number;
  readonly nonce: string;
  /** Unpadded base64url ASN.1 DER ECDSA P-256 / SHA-256 signature. */
  readonly signature: string;
}

export interface AccessToken {
  readonly accessToken: string;
  readonly expiresIn: number;
  readonly plan: CloudPlan;
  readonly quota: CloudQuota;
}

export interface AuthSessionResponse {
  readonly accountId: string;
  readonly deviceId: string;
  readonly isNewAccount: boolean;
  readonly token: AccessToken;
}

export interface CloudIdentity {
  readonly provider: string;
  readonly subject: string;
}

export interface ContentKeyResponse {
  readonly keyId: string;
  readonly algorithm: string;
  /** Standard base64-encoded 32-byte AES-256-GCM key. */
  readonly key: string;
  readonly createdAt: number;
}

export interface CloudContentKey {
  readonly keyId: string;
  readonly algorithm: typeof ALGORITHM;
  readonly keyBytes: Uint8Array<ArrayBuffer>;
  readonly createdAt: number;
}

/**
 * Validates and parses a `GET /v1/account/content-key` payload into a 32-byte
 * AES-256-GCM `CloudContentKey`. Returns `null` on malformed base64, wrong length,
 * unsupported algorithm, or invalid metadata.
 */
export function parseCloudContentKey(
  response: ContentKeyResponse,
): CloudContentKey | null {
  if (
    typeof response.keyId !== "string" ||
    response.keyId.trim().length === 0 ||
    response.algorithm !== ALGORITHM ||
    typeof response.key !== "string" ||
    !Number.isSafeInteger(response.createdAt) ||
    response.createdAt < 0
  ) {
    return null;
  }
  const decoded = decodeStrictBase64(response.key.trim());
  if (!decoded || decoded.byteLength !== KEY_SIZE_BYTES) {
    return null;
  }
  return {
    keyId: response.keyId,
    algorithm: ALGORITHM,
    keyBytes: decoded,
    createdAt: response.createdAt,
  };
}

/** Safe summary for diagnostics/logging — never includes raw key material. */
export function formatContentKeyRedacted(
  key: Pick<CloudContentKey, "keyId" | "algorithm" | "createdAt">,
): string {
  return `CloudContentKey(keyId=${key.keyId}, algorithm=${key.algorithm}, key=[REDACTED], createdAt=${key.createdAt})`;
}

export interface CloudAccount {
  readonly accountId: string;
  readonly identities: readonly CloudIdentity[];
  readonly plan: CloudPlan;
  readonly entitlementEndsAt: number | null;
  readonly entitlements: readonly string[];
  readonly quota: CloudQuota;
  readonly usedBytes: number;
  readonly createdAt: number;
  readonly canDeleteAccount: boolean;
}

export function extractDisplayEmail(account: CloudAccount): string | null {
  const emailIdentity = account.identities.find(
    (id) => id.provider === "email" && id.subject.includes("@"),
  );
  if (emailIdentity) return emailIdentity.subject;
  const fallback = account.identities.find((id) => id.subject.includes("@"));
  return fallback?.subject ?? null;
}

export interface CloudDevice {
  readonly deviceId: string;
  readonly appInstanceId: string;
  readonly name: string;
  readonly platform: string;
  readonly clientVersion?: string;
  readonly createdAt: number;
  readonly lastSeenAt: number | null;
  readonly online: boolean;
  readonly isCurrent: boolean;
  readonly isOwner: boolean;
  readonly canRemove: boolean;
}

export interface CloudDeviceList {
  readonly devices: readonly CloudDevice[];
  readonly maxDevices: number;
  readonly canManageDevices: boolean;
}

export interface CloudFailure {
  /** `null` when no HTTP response arrived (network / timeout / abort error). */
  readonly status: number | null;
  readonly code: string | null;
  readonly message: string | null;
  readonly retryAfterSeconds: number | null;
  /** Missing or size-mismatched R2 blob indexes returned on `POST /v1/items/{id}/complete` 409. */
  readonly missing?: readonly number[];
}

export const CloudFailureCode = {
  INVALID_REQUEST: "invalid_request",
  UNAUTHORIZED: "unauthorized",
  NOT_FOUND: "not_found",
  CONFLICT: "conflict",
  SEQ_CONFLICT: "seq_conflict",
  ITEM_DELETED: "item_deleted",
  SUBSCRIPTION_REQUIRED: "subscription_required",
  QUOTA_EXCEEDED: "quota_exceeded",
  ITEM_TOO_LARGE: "item_too_large",
  RATE_LIMITED: "rate_limited",
  DEVICE_MANAGE_FORBIDDEN: "device_manage_forbidden",
  STALE_SIGN_IN: "stale_sign_in",
  SESSION_PERSIST_FAILED: "session_persist_failed",
  BAD_RESPONSE: "bad_response",
  CONTENT_KEY_ID_MISMATCH: "content_key_id_mismatch",
  PRESIGNED_EXPIRED: "presigned_expired",
  INTEGRITY_MISMATCH: "blob_integrity_mismatch",
} as const;

export type CloudResult<T> =
  | { readonly ok: true; readonly value: T }
  | { readonly ok: false; readonly kind: "signed_out"; readonly code: string }
  | { readonly ok: false; readonly kind: "clock_skew"; readonly serverTime: number }
  | { readonly ok: false; readonly kind: "failed"; readonly failure: CloudFailure };

export function cloudOk<T>(value: T): CloudResult<T> {
  return { ok: true, value };
}

export function cloudSignedOut(code: string): CloudResult<never> {
  return { ok: false, kind: "signed_out", code };
}

export function cloudClockSkew(serverTime: number): CloudResult<never> {
  return { ok: false, kind: "clock_skew", serverTime };
}

export function cloudFailed(failure: Partial<CloudFailure>): CloudResult<never> {
  return {
    ok: false,
    kind: "failed",
    failure: {
      status: failure.status ?? null,
      code: failure.code ?? null,
      message: failure.message ?? null,
      retryAfterSeconds: failure.retryAfterSeconds ?? null,
      ...(failure.missing !== undefined ? { missing: [...failure.missing] } : {}),
    },
  };
}

export function isRateLimitedFailure(failure: CloudFailure): boolean {
  return failure.status === 429 || failure.code === CloudFailureCode.RATE_LIMITED;
}

export function isUnauthorizedFailure(failure: CloudFailure): boolean {
  return failure.status === 401 || failure.code === CloudFailureCode.UNAUTHORIZED;
}

export function isSubscriptionRequiredFailure(failure: CloudFailure): boolean {
  return (
    failure.status === 402 ||
    failure.code === CloudFailureCode.SUBSCRIPTION_REQUIRED
  );
}

export function isItemDeletedFailure(failure: CloudFailure): boolean {
  return (
    failure.status === 409 && failure.code === CloudFailureCode.ITEM_DELETED
  );
}

export function isQuotaExceededFailure(failure: CloudFailure): boolean {
  return (
    failure.code === CloudFailureCode.QUOTA_EXCEEDED ||
    (failure.status === 413 && failure.code !== CloudFailureCode.ITEM_TOO_LARGE)
  );
}

export function isItemTooLargeFailure(failure: CloudFailure): boolean {
  return failure.code === CloudFailureCode.ITEM_TOO_LARGE;
}

export function isRetryableCloudFailure(failure: CloudFailure): boolean {
  if (failure.status === null) return true; // Network / timeout error
  if (failure.status === 408 || failure.status === 429) return true;
  if (failure.status >= 500 && failure.status < 600) return true;
  return false;
}

// ─── Cloud Sync Wire DTOs (`openapi.yaml` / `sync_models.rs`) ──────────

export type CloudItemKind =
  | "text"
  | "url"
  | "html"
  | "rtf"
  | "color"
  | "image"
  | "file"
  | "unknown";

export function normalizeCloudItemKind(raw: unknown): CloudItemKind {
  if (typeof raw !== "string") return "unknown";
  switch (raw.trim().toLowerCase()) {
    case "text":
      return "text";
    case "url":
      return "url";
    case "html":
      return "html";
    case "rtf":
      return "rtf";
    case "color":
      return "color";
    case "image":
      return "image";
    case "file":
      return "file";
    default:
      return "unknown";
  }
}

export function pasteTypeIntToCloudItemKind(
  pasteType: number,
): Exclude<CloudItemKind, "unknown"> | null {
  switch (pasteType) {
    case 0:
      return "text";
    case 1:
      return "url";
    case 2:
      return "html";
    case 3:
      return "file";
    case 4:
      return "image";
    case 5:
      return "rtf";
    case 6:
      return "color";
    default:
      return null;
  }
}

export interface CloudBlobDeclaration {
  readonly idx: number;
  readonly cipherSize: number;
}

export interface CloudItemUpsertRequest {
  readonly kind: Exclude<CloudItemKind, "unknown">;
  readonly keyId: string;
  readonly inlineCipher?: string | null;
  readonly blobs?: readonly CloudBlobDeclaration[] | null;
  readonly createdAt?: number;
}

export interface CloudUploadTarget {
  readonly idx: number;
  readonly method: "PUT";
  readonly url: string;
  readonly headers: Readonly<Record<string, string>>;
  readonly expiresAt: number;
}

export type CloudItemUpsertResponse =
  | {
      readonly itemId: string;
      readonly complete: true;
      readonly seq: number;
      readonly uploads: readonly CloudUploadTarget[];
    }
  | {
      readonly itemId: string;
      readonly complete: false;
      readonly seq: null;
      readonly uploads: readonly CloudUploadTarget[];
    };

export interface CloudItem {
  readonly itemId: string;
  readonly seq: number;
  readonly kind: CloudItemKind;
  readonly originDeviceId: string;
  readonly originAppInstanceId?: string;
  readonly keyId: string;
  readonly cipherSize: number;
  readonly inlineCipher: string | null;
  readonly blobCount: number;
  readonly createdAt: number;
  readonly deleted: boolean;
}

export interface CloudItemPage {
  readonly items: readonly CloudItem[];
  readonly nextAfter: number;
  readonly hasMore: boolean;
}

export interface CloudItemCompleteResponse {
  readonly seq: number;
}

export interface CloudDownloadTarget {
  readonly idx: number;
  readonly url: string;
  readonly cipherSize: number;
  readonly expiresAt: number;
}

export interface CloudItemDownloadsResponse {
  readonly blobs: readonly CloudDownloadTarget[];
}

export interface CloudManifestPatchRequest {
  readonly expectedSeq: number;
  readonly keyId: string;
  readonly inlineCipher: string;
}

export interface CloudManifestPatchResponse {
  readonly itemId: string;
  readonly seq: number;
}

export const MIN_CLOUD_AUTO_UPLOAD_MAX_SIZE_MIB = 1;
export const MAX_CLOUD_AUTO_UPLOAD_MAX_SIZE_MIB = 100;
export const DEFAULT_CLOUD_AUTO_UPLOAD_MAX_SIZE_MIB = 25;

export function clampAutoUploadMaxSizeMib(raw: unknown): number {
  if (typeof raw !== "number" || !Number.isFinite(raw)) {
    return DEFAULT_CLOUD_AUTO_UPLOAD_MAX_SIZE_MIB;
  }
  const rounded = Math.round(raw);
  return Math.min(
    MAX_CLOUD_AUTO_UPLOAD_MAX_SIZE_MIB,
    Math.max(MIN_CLOUD_AUTO_UPLOAD_MAX_SIZE_MIB, rounded),
  );
}

/** Real-time R2 blob download progress broadcast to Side Panel UI. */
export interface CloudBlobDownloadProgress {
  readonly pasteUuid: string;
  readonly blobIdx: number;
  readonly loadedBytes: number;
  readonly totalBytes: number;
}

/** Structured cloud sync notices broadcast to Side Panel UI. */
export type CloudSyncNotice =
  | {
      readonly kind: "subscription_required";
      readonly pasteUuid: string;
      readonly message: string | null;
    }
  | {
      readonly kind: "quota_exceeded";
      readonly pasteUuid: string;
      readonly message: string | null;
    }
  | {
      readonly kind: "item_too_large";
      readonly pasteUuid: string;
      readonly actualBytes: number;
      readonly maxBytes: number;
      readonly pasteType?: number;
      readonly message: string | null;
    }
  | {
      readonly kind: "auto_upload_size_exceeded";
      readonly pasteUuid: string;
      readonly actualBytes: number;
      readonly maxBytes: number;
      readonly pasteType?: number;
      readonly message: string | null;
    };

export interface CloudSyncSettings {
  readonly enableCloudSync: boolean;
  readonly autoWriteRemoteToClipboard: boolean;
  readonly autoDownloadOriginalImage: boolean;
  readonly autoUploadMaxSizeMib: number;
}

export const DEFAULT_CLOUD_SYNC_SETTINGS: CloudSyncSettings = Object.freeze({
  enableCloudSync: true,
  autoWriteRemoteToClipboard: false,
  autoDownloadOriginalImage: false,
  autoUploadMaxSizeMib: DEFAULT_CLOUD_AUTO_UPLOAD_MAX_SIZE_MIB,
});

/**
 * Persisted MV3 cloud session lifecycle states:
 * - `LoggedOut`: no active session (default).
 * - `SignedInNoPlan`: authenticated with valid/refreshable credentials, `plan === "none"`.
 * - `Ready`: authenticated with an active cloud subscription (`plan !== "none"`).
 * - `Revoked`: terminal state entered when `device_revoked` or `device_unknown` is received;
 *   all credentials & content keys are cleared while preserving the revocation notice until dismissed.
 */
export type CloudSessionStatus =
  | "LoggedOut"
  | "SignedInNoPlan"
  | "Ready"
  | "Revoked";

/**
 * Public, sanitized snapshot broadcast to the Side Panel and returned by `CLOUD_GET_SESSION`.
 * Invariant: NEVER contains JWT access tokens, verification codes, or content key material.
 */
export interface CloudSessionSnapshot {
  readonly status: CloudSessionStatus;
  readonly accountId: string | null;
  readonly deviceId: string | null;
  readonly email: string | null;
  readonly entitlement: CloudEntitlement;
  readonly canDeleteAccount: boolean;
  readonly lastCheckedAt: number | null;
  readonly revokedReason: string | null;
  readonly revokedAt: number | null;
  readonly resendCooldownUntil: number | null;
  readonly resendCooldownEmail: string | null;
}

export function deriveSignedInStatus(plan: CloudPlan): "SignedInNoPlan" | "Ready" {
  return hasCloudEntitlement(plan) ? "Ready" : "SignedInNoPlan";
}
