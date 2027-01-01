/**
 * MV3 persistent storage for `CloudSession` in `chrome.storage.local`.
 *
 * Isolates non-sensitive session metadata & quota (`cloud_session_state`) from
 * the bearer JWT (`cloud_session_token`) so Side Panel broadcasts and status
 * inspections never read or expose raw access tokens.
 */

import {
  EMPTY_CLOUD_ENTITLEMENT,
  EMPTY_CLOUD_QUOTA,
  normalizeCloudPlan,
  type CloudEntitlement,
  type CloudSessionSnapshot,
  type CloudSessionStatus,
} from "./types";

export const STORAGE_KEY_CLOUD_SESSION_STATE = "cloud_session_state";
export const STORAGE_KEY_CLOUD_SESSION_TOKEN = "cloud_session_token";
export const STORAGE_KEY_CLOUD_SESSION_ROLLBACK = "cloud_session_rollback";

const SESSION_SCHEMA_VERSION = 1;
const TOKEN_SCHEMA_VERSION = 1;
const ROLLBACK_SCHEMA_VERSION = 1;

const VALID_STATUSES = new Set<CloudSessionStatus>([
  "LoggedOut",
  "SignedInNoPlan",
  "Ready",
  "Revoked",
]);

export interface PersistedCloudSessionState {
  readonly schemaVersion: 1;
  readonly status: CloudSessionStatus;
  readonly sessionEpoch: number;
  readonly accountId: string | null;
  readonly deviceId: string | null;
  readonly keyFingerprint: string | null;
  readonly email: string | null;
  readonly entitlement: CloudEntitlement;
  readonly canDeleteAccount: boolean;
  readonly lastCheckedAt: number | null;
  readonly revokedReason: string | null;
  readonly revokedAt: number | null;
  readonly resendCooldownUntil: number | null;
  readonly resendCooldownEmail: string | null;
  readonly clockOffsetSeconds: number;
  /** Account IDs whose content-key deletion failed and must be retried on wakeup/transitions. */
  readonly pendingContentKeyDeletes: readonly string[];
  /**
   * True only during the brief staged phase of a 2-phase sign-in commit before
   * confirmation. If a Service Worker restarts while `true`, recovery restores
   * `cloud_session_rollback` before running any `pendingContentKeyDeletes`.
   */
  readonly unconfirmedCommit: boolean;
}

export interface PersistedAccessTokenRecord {
  readonly schemaVersion: 1;
  readonly sessionEpoch: number;
  readonly accountId: string;
  readonly deviceId: string;
  readonly accessToken: string;
  readonly issuedAtSecs: number;
  readonly expiresAtSecs: number;
}

export interface PersistedSignInRollbackRecord {
  readonly schemaVersion: 1;
  readonly expectedEpoch: number;
  readonly prevState: PersistedCloudSessionState;
  readonly prevToken: PersistedAccessTokenRecord | null;
}

export interface CloudSessionStore {
  /**
   * Loads persisted session state. Returns `createInitialSessionState()` when
   * absent or corrupt, and rejects on underlying storage read failures so
   * callers never mistake transient I/O errors for confirmed `LoggedOut` state.
   */
  loadState(): Promise<PersistedCloudSessionState>;
  saveState(state: PersistedCloudSessionState): Promise<void>;
  /**
   * Loads persisted access token. Returns `null` when absent or corrupt, and
   * rejects on underlying storage read failures.
   */
  loadToken(): Promise<PersistedAccessTokenRecord | null>;
  saveToken(token: PersistedAccessTokenRecord): Promise<void>;
  clearToken(): Promise<void>;
  /** Atomically persists state together with token (or wipes token when `null`). */
  saveStateAndToken(
    state: PersistedCloudSessionState,
    token: PersistedAccessTokenRecord | null,
  ): Promise<void>;
  /**
   * Loads persisted 2-phase sign-in rollback record. Returns `null` only when
   * the storage read succeeds and no valid record exists; rejects on storage
   * read failures so recovery never destroys a valid rollback record.
   */
  loadRollback(): Promise<PersistedSignInRollbackRecord | null>;
  /** Phase 1: atomically writes staged unconfirmed state, candidate token, and rollback record. */
  stageSignInCommit(
    stagedState: PersistedCloudSessionState,
    token: PersistedAccessTokenRecord,
    rollback: PersistedSignInRollbackRecord,
  ): Promise<void>;
  /** Phase 2: atomically confirms the staged state (`unconfirmedCommit: false`) and clears rollback. */
  confirmSignInCommit(confirmedState: PersistedCloudSessionState): Promise<void>;
  /** Atomically restores `prevState` + `prevToken` (or clears token) and removes rollback record. */
  restoreFromRollback(
    prevState: PersistedCloudSessionState,
    prevToken: PersistedAccessTokenRecord | null,
  ): Promise<void>;
}

export function createInitialSessionState(
  sessionEpoch = 0,
): PersistedCloudSessionState {
  return {
    schemaVersion: SESSION_SCHEMA_VERSION,
    status: "LoggedOut",
    sessionEpoch,
    accountId: null,
    deviceId: null,
    keyFingerprint: null,
    email: null,
    entitlement: { ...EMPTY_CLOUD_ENTITLEMENT, quota: { ...EMPTY_CLOUD_QUOTA } },
    canDeleteAccount: false,
    lastCheckedAt: null,
    revokedReason: null,
    revokedAt: null,
    resendCooldownUntil: null,
    resendCooldownEmail: null,
    clockOffsetSeconds: 0,
    pendingContentKeyDeletes: [],
    unconfirmedCommit: false,
  };
}

/** Projects persisted state into a sanitized public snapshot safe to broadcast to Side Panel. */
export function toSessionSnapshot(
  state: PersistedCloudSessionState,
): CloudSessionSnapshot {
  return {
    status: state.status,
    accountId: state.accountId,
    deviceId: state.deviceId,
    email: state.email,
    entitlement: {
      ...state.entitlement,
      quota: { ...state.entitlement.quota },
    },
    canDeleteAccount: state.canDeleteAccount,
    lastCheckedAt: state.lastCheckedAt,
    revokedReason: state.revokedReason,
    revokedAt: state.revokedAt,
    resendCooldownUntil: state.resendCooldownUntil,
    resendCooldownEmail: state.resendCooldownEmail,
  };
}

function parsePersistedState(raw: unknown): PersistedCloudSessionState {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
    return createInitialSessionState();
  }
  const obj = raw as Record<string, unknown>;
  if (obj.schemaVersion !== SESSION_SCHEMA_VERSION) {
    return createInitialSessionState();
  }
  const status =
    typeof obj.status === "string" &&
    VALID_STATUSES.has(obj.status as CloudSessionStatus)
      ? (obj.status as CloudSessionStatus)
      : "LoggedOut";
  const sessionEpoch =
    typeof obj.sessionEpoch === "number" &&
    Number.isSafeInteger(obj.sessionEpoch) &&
    obj.sessionEpoch >= 0
      ? obj.sessionEpoch
      : 0;

  const accountId =
    typeof obj.accountId === "string" && obj.accountId.length > 0
      ? obj.accountId
      : null;
  const deviceId =
    typeof obj.deviceId === "string" && obj.deviceId.length > 0
      ? obj.deviceId
      : null;
  const keyFingerprint =
    typeof obj.keyFingerprint === "string" && obj.keyFingerprint.length > 0
      ? obj.keyFingerprint
      : null;

  // Enforce invariant: SignedInNoPlan / Ready MUST have accountId, deviceId, and keyFingerprint.
  if (
    (status === "SignedInNoPlan" || status === "Ready") &&
    (!accountId || !deviceId || !keyFingerprint)
  ) {
    return createInitialSessionState(sessionEpoch);
  }

  const rawEnt =
    obj.entitlement && typeof obj.entitlement === "object"
      ? (obj.entitlement as Record<string, unknown>)
      : {};
  const rawQuota =
    rawEnt.quota && typeof rawEnt.quota === "object"
      ? (rawEnt.quota as Record<string, unknown>)
      : {};

  const plan = normalizeCloudPlan(rawEnt.plan);
  const entitlement: CloudEntitlement = {
    plan,
    entitlementEndsAt:
      typeof rawEnt.entitlementEndsAt === "number" &&
      Number.isSafeInteger(rawEnt.entitlementEndsAt)
        ? rawEnt.entitlementEndsAt
        : null,
    entitlementResolved: Boolean(rawEnt.entitlementResolved),
    quota: {
      storageBytes:
        typeof rawQuota.storageBytes === "number" &&
        Number.isSafeInteger(rawQuota.storageBytes) &&
        rawQuota.storageBytes >= 0
          ? rawQuota.storageBytes
          : 0,
      maxItemBytes:
        typeof rawQuota.maxItemBytes === "number" &&
        Number.isSafeInteger(rawQuota.maxItemBytes) &&
        rawQuota.maxItemBytes >= 0
          ? rawQuota.maxItemBytes
          : 0,
      retentionDays:
        typeof rawQuota.retentionDays === "number" &&
        Number.isSafeInteger(rawQuota.retentionDays) &&
        rawQuota.retentionDays >= 0
          ? rawQuota.retentionDays
          : 0,
    },
    usedBytes:
      typeof rawEnt.usedBytes === "number" &&
      Number.isSafeInteger(rawEnt.usedBytes) &&
      rawEnt.usedBytes >= 0
        ? rawEnt.usedBytes
        : 0,
  };

  return {
    schemaVersion: SESSION_SCHEMA_VERSION,
    status,
    sessionEpoch,
    accountId:
      status === "SignedInNoPlan" || status === "Ready" ? accountId : null,
    deviceId:
      status === "SignedInNoPlan" || status === "Ready" ? deviceId : null,
    keyFingerprint:
      status === "SignedInNoPlan" || status === "Ready" ? keyFingerprint : null,
    email:
      (status === "SignedInNoPlan" || status === "Ready") &&
      typeof obj.email === "string" &&
      obj.email.length > 0
        ? obj.email
        : null,
    entitlement:
      status === "SignedInNoPlan" || status === "Ready"
        ? entitlement
        : { ...EMPTY_CLOUD_ENTITLEMENT, quota: { ...EMPTY_CLOUD_QUOTA } },
    canDeleteAccount:
      (status === "SignedInNoPlan" || status === "Ready") &&
      Boolean(obj.canDeleteAccount),
    lastCheckedAt:
      typeof obj.lastCheckedAt === "number" && Number.isSafeInteger(obj.lastCheckedAt)
        ? obj.lastCheckedAt
        : null,
    revokedReason:
      status === "Revoked" && typeof obj.revokedReason === "string"
        ? obj.revokedReason
        : null,
    revokedAt:
      status === "Revoked" &&
      typeof obj.revokedAt === "number" &&
      Number.isSafeInteger(obj.revokedAt)
        ? obj.revokedAt
        : null,
    resendCooldownUntil:
      typeof obj.resendCooldownUntil === "number" &&
      Number.isSafeInteger(obj.resendCooldownUntil)
        ? obj.resendCooldownUntil
        : null,
    resendCooldownEmail:
      typeof obj.resendCooldownEmail === "string" &&
      obj.resendCooldownEmail.length > 0
        ? obj.resendCooldownEmail
        : null,
    clockOffsetSeconds:
      typeof obj.clockOffsetSeconds === "number" &&
      Number.isSafeInteger(obj.clockOffsetSeconds)
        ? obj.clockOffsetSeconds
        : 0,
    pendingContentKeyDeletes: parsePendingContentKeyDeletes(
      obj.pendingContentKeyDeletes,
    ),
    unconfirmedCommit: Boolean(obj.unconfirmedCommit),
  };
}

function parsePendingContentKeyDeletes(raw: unknown): string[] {
  if (!Array.isArray(raw)) return [];
  const seen = new Set<string>();
  const out: string[] = [];
  for (const entry of raw) {
    if (typeof entry !== "string") continue;
    const trimmed = entry.trim();
    if (trimmed.length === 0 || seen.has(trimmed)) continue;
    seen.add(trimmed);
    out.push(trimmed);
  }
  return out;
}

function parsePersistedToken(raw: unknown): PersistedAccessTokenRecord | null {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return null;
  const obj = raw as Record<string, unknown>;
  if (
    obj.schemaVersion !== TOKEN_SCHEMA_VERSION ||
    typeof obj.sessionEpoch !== "number" ||
    !Number.isSafeInteger(obj.sessionEpoch) ||
    typeof obj.accountId !== "string" ||
    obj.accountId.length === 0 ||
    typeof obj.deviceId !== "string" ||
    obj.deviceId.length === 0 ||
    typeof obj.accessToken !== "string" ||
    obj.accessToken.length === 0 ||
    typeof obj.issuedAtSecs !== "number" ||
    !Number.isSafeInteger(obj.issuedAtSecs) ||
    typeof obj.expiresAtSecs !== "number" ||
    !Number.isSafeInteger(obj.expiresAtSecs)
  ) {
    return null;
  }
  return {
    schemaVersion: TOKEN_SCHEMA_VERSION,
    sessionEpoch: obj.sessionEpoch,
    accountId: obj.accountId,
    deviceId: obj.deviceId,
    accessToken: obj.accessToken,
    issuedAtSecs: obj.issuedAtSecs,
    expiresAtSecs: obj.expiresAtSecs,
  };
}

function parsePersistedRollback(
  raw: unknown,
): PersistedSignInRollbackRecord | null {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return null;
  const obj = raw as Record<string, unknown>;
  if (
    obj.schemaVersion !== ROLLBACK_SCHEMA_VERSION ||
    typeof obj.expectedEpoch !== "number" ||
    !Number.isSafeInteger(obj.expectedEpoch) ||
    obj.expectedEpoch < 0 ||
    !obj.prevState ||
    typeof obj.prevState !== "object" ||
    Array.isArray(obj.prevState)
  ) {
    return null;
  }
  const prevState = parsePersistedState(obj.prevState);
  const prevToken =
    obj.prevToken === null || obj.prevToken === undefined
      ? null
      : parsePersistedToken(obj.prevToken);
  return {
    schemaVersion: ROLLBACK_SCHEMA_VERSION,
    expectedEpoch: obj.expectedEpoch,
    prevState: { ...prevState, unconfirmedCommit: false },
    prevToken,
  };
}

export class ChromeStorageCloudSessionStore implements CloudSessionStore {
  async loadState(): Promise<PersistedCloudSessionState> {
    const stored = await chrome.storage.local.get(
      STORAGE_KEY_CLOUD_SESSION_STATE,
    );
    return parsePersistedState(stored[STORAGE_KEY_CLOUD_SESSION_STATE]);
  }

  async saveState(state: PersistedCloudSessionState): Promise<void> {
    await chrome.storage.local.set({
      [STORAGE_KEY_CLOUD_SESSION_STATE]: state,
    });
  }

  async loadToken(): Promise<PersistedAccessTokenRecord | null> {
    const stored = await chrome.storage.local.get(
      STORAGE_KEY_CLOUD_SESSION_TOKEN,
    );
    return parsePersistedToken(stored[STORAGE_KEY_CLOUD_SESSION_TOKEN]);
  }

  async saveToken(token: PersistedAccessTokenRecord): Promise<void> {
    await chrome.storage.local.set({
      [STORAGE_KEY_CLOUD_SESSION_TOKEN]: token,
    });
  }

  async clearToken(): Promise<void> {
    await chrome.storage.local.remove(STORAGE_KEY_CLOUD_SESSION_TOKEN);
  }

  async saveStateAndToken(
    state: PersistedCloudSessionState,
    token: PersistedAccessTokenRecord | null,
  ): Promise<void> {
    if (token !== null) {
      await chrome.storage.local.set({
        [STORAGE_KEY_CLOUD_SESSION_STATE]: state,
        [STORAGE_KEY_CLOUD_SESSION_TOKEN]: token,
      });
      return;
    }
    await chrome.storage.local.set({
      [STORAGE_KEY_CLOUD_SESSION_STATE]: state,
      [STORAGE_KEY_CLOUD_SESSION_TOKEN]: null,
    });
    await chrome.storage.local
      .remove(STORAGE_KEY_CLOUD_SESSION_TOKEN)
      .catch(() => {});
  }

  async loadRollback(): Promise<PersistedSignInRollbackRecord | null> {
    const stored = await chrome.storage.local.get(
      STORAGE_KEY_CLOUD_SESSION_ROLLBACK,
    );
    return parsePersistedRollback(stored[STORAGE_KEY_CLOUD_SESSION_ROLLBACK]);
  }

  async stageSignInCommit(
    stagedState: PersistedCloudSessionState,
    token: PersistedAccessTokenRecord,
    rollback: PersistedSignInRollbackRecord,
  ): Promise<void> {
    await chrome.storage.local.set({
      [STORAGE_KEY_CLOUD_SESSION_STATE]: stagedState,
      [STORAGE_KEY_CLOUD_SESSION_TOKEN]: token,
      [STORAGE_KEY_CLOUD_SESSION_ROLLBACK]: rollback,
    });
  }

  async confirmSignInCommit(
    confirmedState: PersistedCloudSessionState,
  ): Promise<void> {
    await chrome.storage.local.set({
      [STORAGE_KEY_CLOUD_SESSION_STATE]: confirmedState,
      [STORAGE_KEY_CLOUD_SESSION_ROLLBACK]: null,
    });
    await chrome.storage.local
      .remove(STORAGE_KEY_CLOUD_SESSION_ROLLBACK)
      .catch(() => {});
  }

  async restoreFromRollback(
    prevState: PersistedCloudSessionState,
    prevToken: PersistedAccessTokenRecord | null,
  ): Promise<void> {
    if (prevToken !== null) {
      await chrome.storage.local.set({
        [STORAGE_KEY_CLOUD_SESSION_STATE]: prevState,
        [STORAGE_KEY_CLOUD_SESSION_TOKEN]: prevToken,
        [STORAGE_KEY_CLOUD_SESSION_ROLLBACK]: null,
      });
      await chrome.storage.local
        .remove(STORAGE_KEY_CLOUD_SESSION_ROLLBACK)
        .catch(() => {});
      return;
    }
    await chrome.storage.local.set({
      [STORAGE_KEY_CLOUD_SESSION_STATE]: prevState,
      [STORAGE_KEY_CLOUD_SESSION_TOKEN]: null,
      [STORAGE_KEY_CLOUD_SESSION_ROLLBACK]: null,
    });
    await chrome.storage.local
      .remove([
        STORAGE_KEY_CLOUD_SESSION_TOKEN,
        STORAGE_KEY_CLOUD_SESSION_ROLLBACK,
      ])
      .catch(() => {});
  }
}

export class InMemoryCloudSessionStore implements CloudSessionStore {
  private state: PersistedCloudSessionState;
  private token: PersistedAccessTokenRecord | null;
  private rollback: PersistedSignInRollbackRecord | null = null;

  constructor(
    initialState?: PersistedCloudSessionState,
    initialToken: PersistedAccessTokenRecord | null = null,
  ) {
    this.state = initialState ?? createInitialSessionState();
    this.token = initialToken;
  }

  async loadState(): Promise<PersistedCloudSessionState> {
    return parsePersistedState(structuredClone(this.state));
  }

  async saveState(state: PersistedCloudSessionState): Promise<void> {
    this.state = structuredClone(state);
  }

  async loadToken(): Promise<PersistedAccessTokenRecord | null> {
    return this.token ? structuredClone(this.token) : null;
  }

  async saveToken(token: PersistedAccessTokenRecord): Promise<void> {
    this.token = structuredClone(token);
  }

  async clearToken(): Promise<void> {
    this.token = null;
  }

  async saveStateAndToken(
    state: PersistedCloudSessionState,
    token: PersistedAccessTokenRecord | null,
  ): Promise<void> {
    this.state = structuredClone(state);
    this.token = token ? structuredClone(token) : null;
  }

  async loadRollback(): Promise<PersistedSignInRollbackRecord | null> {
    return this.rollback ? parsePersistedRollback(structuredClone(this.rollback)) : null;
  }

  async stageSignInCommit(
    stagedState: PersistedCloudSessionState,
    token: PersistedAccessTokenRecord,
    rollback: PersistedSignInRollbackRecord,
  ): Promise<void> {
    this.state = structuredClone(stagedState);
    this.token = structuredClone(token);
    this.rollback = structuredClone(rollback);
  }

  async confirmSignInCommit(
    confirmedState: PersistedCloudSessionState,
  ): Promise<void> {
    this.state = structuredClone(confirmedState);
    this.rollback = null;
  }

  async restoreFromRollback(
    prevState: PersistedCloudSessionState,
    prevToken: PersistedAccessTokenRecord | null,
  ): Promise<void> {
    this.state = structuredClone(prevState);
    this.token = prevToken ? structuredClone(prevToken) : null;
    this.rollback = null;
  }
}
