/**
 * MV3 persistent `CloudSession` state machine for the CrossPaste Chrome extension.
 *
 * Design invariants:
 * - Zero reliance on long-lived Service Worker memory: every session state
 *   (`LoggedOut` / `SignedInNoPlan` / `Ready` / `Revoked`), JWT + expiration,
 *   entitlement/quota, resend cooldown, and clock-skew offset persists in
 *   `chrome.storage.local` (with JWT and per-account content keys stored under
 *   isolated keys).
 * - Single-flight `POST /v1/auth/device-token` refresh with proactive lead window
 *   (120s), automatic single retry on `clock_skew` using `serverTime`, and terminal
 *   `Revoked` cleanup on `device_revoked` / `device_unknown`.
 * - Session epoch pinning ensures late responses from a previous session can never
 *   clobber a sign-out or newer sign-in.
 * - Never logs or broadcasts JWTs, verification codes, or content key material.
 */

import {
  HttpCloudAuthClient,
  type CloudAuthClient,
} from "./auth-client";
import {
  ChromeStorageCloudContentKeyStore,
  type CloudContentKeyStore,
} from "./content-key-store";
import {
  CloudDeviceIdentityProvider,
  CloudDeviceKey,
} from "./device-identity";
import {
  EMAIL_CODE_RESEND_COOLDOWN_SECONDS,
  isValidEmail,
  isValidEmailCode,
  normalizeEmail,
  sanitizeEmailCode,
} from "./rules";
import {
  ChromeStorageCloudSessionStore,
  createInitialSessionState,
  toSessionSnapshot,
  type CloudSessionStore,
  type PersistedAccessTokenRecord,
  type PersistedCloudSessionState,
  type PersistedSignInRollbackRecord,
} from "./session-store";
import {
  CloudFailureCode,
  EMPTY_CLOUD_ENTITLEMENT,
  EMPTY_CLOUD_QUOTA,
  cloudFailed,
  cloudOk,
  cloudSignedOut,
  deriveSignedInStatus,
  extractDisplayEmail,
  isRateLimitedFailure,
  isUnauthorizedFailure,
  normalizeCloudPlan,
  parseCloudContentKey,
  type AccessToken,
  type CloudAccount,
  type CloudContentKey,
  type CloudDeviceList,
  type CloudEntitlement,
  type CloudPlan,
  type CloudResult,
  type CloudSessionSnapshot,
  type EmailCodeStartResponse,
} from "./types";

export const TOKEN_REFRESH_LEAD_SECONDS = 120;

interface PinnedSession {
  readonly epoch: number;
  readonly accountId: string;
  readonly deviceId: string;
}

interface InFlightTokenRefresh {
  readonly sessionEpoch: number;
  readonly deviceId: string;
  networkStarted: boolean;
  readonly promise: Promise<CloudResult<AccessToken>>;
}

interface InFlightContentKeyFetch {
  readonly sessionEpoch: number;
  readonly accountId: string;
  readonly expectedKeyId: string | null;
  readonly promise: Promise<CloudResult<CloudContentKey>>;
}

export interface CloudSessionOptions {
  readonly client?: CloudAuthClient;
  readonly identityProvider?: CloudDeviceIdentityProvider;
  readonly sessionStore?: CloudSessionStore;
  readonly contentKeyStore?: CloudContentKeyStore;
  readonly clockMs?: () => number;
  readonly onSnapshotChanged?: (snapshot: CloudSessionSnapshot) => void;
}

function isActiveStatus(
  status: PersistedCloudSessionState["status"],
): status is "SignedInNoPlan" | "Ready" {
  return status === "SignedInNoPlan" || status === "Ready";
}

function isTokenFreshAt(
  token: PersistedAccessTokenRecord,
  nowSecs: number,
): boolean {
  return (
    nowSecs >= token.issuedAtSecs &&
    nowSecs < token.expiresAtSecs - TOKEN_REFRESH_LEAD_SECONDS
  );
}

function isTokenUnexpiredAt(
  token: PersistedAccessTokenRecord,
  nowSecs: number,
): boolean {
  return nowSecs >= token.issuedAtSecs && nowSecs < token.expiresAtSecs;
}

function matchesPinned(
  state: PersistedCloudSessionState,
  pinned: PinnedSession,
): boolean {
  return (
    !state.unconfirmedCommit &&
    isActiveStatus(state.status) &&
    state.sessionEpoch === pinned.epoch &&
    state.accountId === pinned.accountId &&
    state.deviceId === pinned.deviceId
  );
}

function tokenMatchesState(
  token: PersistedAccessTokenRecord,
  state: PersistedCloudSessionState,
): boolean {
  return (
    token.sessionEpoch === state.sessionEpoch &&
    token.accountId === state.accountId &&
    token.deviceId === state.deviceId
  );
}

function stringArraysEqual(
  a: readonly string[],
  b: readonly string[],
): boolean {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) {
    if (a[i] !== b[i]) return false;
  }
  return true;
}

function storageFailureResult<T>(
  err: unknown,
  fallbackMessage: string,
): CloudResult<T> {
  return cloudFailed({
    code: CloudFailureCode.SESSION_PERSIST_FAILED,
    message: err instanceof Error ? err.message : fallbackMessage,
  });
}

export class CloudSession {
  private readonly client: CloudAuthClient;
  private readonly identityProvider: CloudDeviceIdentityProvider;
  private readonly sessionStore: CloudSessionStore;
  private readonly contentKeyStore: CloudContentKeyStore;
  private readonly clockMs: () => number;
  private readonly onSnapshotChanged?: (snapshot: CloudSessionSnapshot) => void;

  /** Serializes read-modify-write state transitions within the current SW wake cycle. */
  private stateQueue: Promise<void> = Promise.resolve();
  private inFlightRefresh: InFlightTokenRefresh | null = null;
  private inFlightContentKey: InFlightContentKeyFetch | null = null;
  private pendingSignOutRevoke: Promise<void> | null = null;
  private signInGeneration = 0;

  constructor(options: CloudSessionOptions = {}) {
    this.client = options.client ?? new HttpCloudAuthClient();
    this.identityProvider =
      options.identityProvider ?? new CloudDeviceIdentityProvider();
    this.sessionStore =
      options.sessionStore ?? new ChromeStorageCloudSessionStore();
    this.contentKeyStore =
      options.contentKeyStore ?? new ChromeStorageCloudContentKeyStore();
    this.clockMs = options.clockMs ?? Date.now;
    this.onSnapshotChanged = options.onSnapshotChanged;
  }

  /** Serializes state store read-modify-write operations so concurrent transitions cannot clobber each other. */
  private runSerialized<T>(fn: () => Promise<T>): Promise<T> {
    const next = this.stateQueue.then(fn, fn);
    this.stateQueue = next.then(
      () => undefined,
      () => undefined,
    );
    return next;
  }

  private emitSnapshot(state: PersistedCloudSessionState): CloudSessionSnapshot {
    const snapshot = toSessionSnapshot(state);
    this.onSnapshotChanged?.(snapshot);
    return snapshot;
  }

  /**
   * Restores persisted session state upon Service Worker wakeup, validates the
   * persisted device signing key fingerprint, and broadcasts the sanitized snapshot.
   */
  async restoreOnWakeup(): Promise<CloudSessionSnapshot> {
    const state = await this.loadCheckedState();
    return this.emitSnapshot(state);
  }

  /** Returns the latest sanitized snapshot directly from persistent storage. */
  async getSnapshot(): Promise<CloudSessionSnapshot> {
    const state = await this.loadCheckedState();
    return toSessionSnapshot(state);
  }

  /**
   * Retries pending content-key deletions for accounts that are NOT currently signed in,
   * returning any account IDs whose deletion still failed and must be retried later.
   */
  private async flushPendingKeyDeletes(
    candidates: Iterable<string>,
    activeAccountId: string | null,
  ): Promise<string[]> {
    const normalizedActive = activeAccountId?.trim() || null;
    const remaining: string[] = [];
    const seen = new Set<string>();
    for (const rawId of candidates) {
      const id = rawId.trim();
      if (id.length === 0 || seen.has(id)) continue;
      seen.add(id);
      if (normalizedActive !== null && id === normalizedActive) {
        continue;
      }
      const deleted = await this.contentKeyStore.delete(id);
      if (!deleted) {
        remaining.push(id);
      }
    }
    return remaining;
  }

  private async isStillPinned(pinned: PinnedSession): Promise<boolean> {
    const latest = await this.loadConfirmedState();
    return matchesPinned(latest, pinned);
  }

  /**
   * Loads persisted state inside `runSerialized` and recovers any unconfirmed
   * 2-phase sign-in commit BEFORE returning.
   *
   * Invariants:
   * - Never returns a state with `unconfirmedCommit === true`.
   * - Propagates storage read failures (`loadState` / `loadRollback`) without
   *   mutating or clearing persisted state or rollback records so recovery
   *   succeeds cleanly once storage recovers.
   * - Only falls back to `LoggedOut` when storage read succeeds and confirms
   *   there is no matching rollback record.
   */
  private async loadConfirmedStateSerialized(): Promise<PersistedCloudSessionState> {
    const latest = await this.sessionStore.loadState();
    if (!latest.unconfirmedCommit) {
      return latest;
    }
    const rb = await this.sessionStore.loadRollback();
    if (rb && rb.expectedEpoch === latest.sessionEpoch) {
      const restoredState: PersistedCloudSessionState = {
        ...rb.prevState,
        unconfirmedCommit: false,
      };
      await this.sessionStore.restoreFromRollback(restoredState, rb.prevToken);
      this.emitSnapshot(restoredState);
      return restoredState;
    }
    // Storage read succeeded and confirmed no matching rollback record exists:
    // never activate the unconfirmed candidate and never run its pending deletes.
    const fallback = createInitialSessionState(latest.sessionEpoch + 1);
    await this.sessionStore.restoreFromRollback(fallback, null);
    this.emitSnapshot(fallback);
    return fallback;
  }

  /**
   * Loads a guaranteed-confirmed state (`unconfirmedCommit === false`) in a
   * single path: fast-paths already-confirmed state without contending on
   * `stateQueue`, and serializes behind any active commit / runs crash recovery
   * whenever an unconfirmed commit is observed.
   */
  private async loadConfirmedState(): Promise<PersistedCloudSessionState> {
    const state = await this.sessionStore.loadState();
    if (!state.unconfirmedCommit) {
      return state;
    }
    return this.runSerialized(() => this.loadConfirmedStateSerialized());
  }

  /**
   * Loads a guaranteed-confirmed persisted state, flushes pending content-key
   * deletions from earlier storage failures (re-checking `unconfirmedCommit`
   * under serialization), and clears active sessions cleanly to `LoggedOut` if
   * the local ECDSA signing key rotated.
   */
  private async loadCheckedState(): Promise<PersistedCloudSessionState> {
    let state = await this.loadConfirmedState();

    if (state.pendingContentKeyDeletes.length > 0) {
      state = await this.runSerialized(async () => {
        const latest = await this.loadConfirmedStateSerialized();
        if (latest.pendingContentKeyDeletes.length === 0) {
          return latest;
        }
        const activeAccount = isActiveStatus(latest.status)
          ? latest.accountId
          : null;
        const remaining = await this.flushPendingKeyDeletes(
          latest.pendingContentKeyDeletes,
          activeAccount,
        );
        if (stringArraysEqual(remaining, latest.pendingContentKeyDeletes)) {
          return latest;
        }
        const updated: PersistedCloudSessionState = {
          ...latest,
          pendingContentKeyDeletes: remaining,
        };
        try {
          await this.sessionStore.saveState(updated);
          return updated;
        } catch {
          // Non-fatal: already-deleted keys remain idempotent on future wakeup.
          return latest;
        }
      });
    }

    if (!isActiveStatus(state.status) || !state.keyFingerprint) {
      return state;
    }
    const existingKey = await this.identityProvider.loadExistingDeviceKey();
    if (existingKey && existingKey.fingerprint() === state.keyFingerprint) {
      return state;
    }
    // Local signing key is missing or rotated -> clear stale session & content key.
    return this.runSerialized(async () => {
      const latest = await this.loadConfirmedStateSerialized();
      if (!isActiveStatus(latest.status) || !latest.keyFingerprint) {
        return latest;
      }
      const keyNow = await this.identityProvider.loadExistingDeviceKey();
      if (keyNow && keyNow.fingerprint() === latest.keyFingerprint) {
        return latest;
      }
      console.warn(
        "[CloudSession] Device signing key missing or rotated; clearing local cloud session",
      );
      const pendingDeletes = new Set(latest.pendingContentKeyDeletes);
      if (latest.accountId) {
        pendingDeletes.add(latest.accountId.trim());
      }
      const remainingDeletes = await this.flushPendingKeyDeletes(
        pendingDeletes,
        null,
      );
      const cleared: PersistedCloudSessionState = {
        schemaVersion: 1,
        status: "LoggedOut",
        sessionEpoch: latest.sessionEpoch + 1,
        accountId: null,
        deviceId: null,
        keyFingerprint: null,
        email: null,
        entitlement: {
          ...EMPTY_CLOUD_ENTITLEMENT,
          quota: { ...EMPTY_CLOUD_QUOTA },
        },
        canDeleteAccount: false,
        lastCheckedAt: null,
        revokedReason: null,
        revokedAt: null,
        resendCooldownUntil: latest.resendCooldownUntil,
        resendCooldownEmail: latest.resendCooldownEmail,
        clockOffsetSeconds: latest.clockOffsetSeconds,
        pendingContentKeyDeletes: remainingDeletes,
        unconfirmedCommit: false,
      };
      await this.sessionStore.saveStateAndToken(cleared, null);
      this.emitSnapshot(cleared);
      return cleared;
    });
  }

  private async currentPinnedSession(): Promise<PinnedSession | null> {
    const state = await this.loadCheckedState();
    if (!isActiveStatus(state.status) || !state.accountId || !state.deviceId) {
      return null;
    }
    return {
      epoch: state.sessionEpoch,
      accountId: state.accountId,
      deviceId: state.deviceId,
    };
  }

  // ─── Email Code Sign-In Flow ────────────────────────────────────────────

  /** Reserves a monotonic sign-in attempt ID so stale responses can be discarded. */
  beginSignInAttempt(): number {
    this.signInGeneration += 1;
    return this.signInGeneration;
  }

  /** Invalidates any in-flight `verifyEmailCode` request. */
  cancelPendingSignIn(): void {
    this.signInGeneration += 1;
  }

  /**
   * Requests a 6-digit email verification code via `POST /v1/auth/code/start`,
   * normalizing the email, enforcing persisted 60s resend cooldowns, and mapping
   * HTTP 429 `Retry-After` responses.
   */
  async startEmailCode(
    rawEmail: string,
  ): Promise<CloudResult<EmailCodeStartResponse>> {
    const normalized = normalizeEmail(rawEmail);
    if (!isValidEmail(normalized)) {
      return cloudFailed({
        status: 400,
        code: CloudFailureCode.INVALID_REQUEST,
        message: "invalid email address",
      });
    }

    const nowMs = this.clockMs();
    let state: PersistedCloudSessionState;
    try {
      state = await this.loadConfirmedState();
    } catch (err) {
      return storageFailureResult(err, "failed to read cloud session state");
    }
    if (
      state.resendCooldownEmail === normalized &&
      state.resendCooldownUntil !== null &&
      nowMs < state.resendCooldownUntil
    ) {
      const remainingSeconds = Math.max(
        1,
        Math.ceil((state.resendCooldownUntil - nowMs) / 1000),
      );
      return cloudFailed({
        status: 429,
        code: CloudFailureCode.RATE_LIMITED,
        message: "please wait before requesting another code",
        retryAfterSeconds: remainingSeconds,
      });
    }

    const result = await this.client.startEmailCode(normalized);
    if (result.ok) {
      const cooldownSeconds =
        result.value.retryAfterSeconds > 0
          ? result.value.retryAfterSeconds
          : EMAIL_CODE_RESEND_COOLDOWN_SECONDS;
      const cooldownUntil = this.clockMs() + cooldownSeconds * 1000;
      await this.runSerialized(async () => {
        const latest = await this.loadConfirmedStateSerialized();
        const updated: PersistedCloudSessionState = {
          ...latest,
          resendCooldownEmail: normalized,
          resendCooldownUntil: cooldownUntil,
        };
        await this.sessionStore.saveState(updated);
        this.emitSnapshot(updated);
      }).catch(() => {
        // Best-effort local cooldown cache; server already accepted the request.
      });
      return result;
    }

    if (result.kind === "failed" && isRateLimitedFailure(result.failure)) {
      const retryAfterSeconds =
        result.failure.retryAfterSeconds !== null &&
        result.failure.retryAfterSeconds > 0
          ? result.failure.retryAfterSeconds
          : EMAIL_CODE_RESEND_COOLDOWN_SECONDS;
      const cooldownUntil = this.clockMs() + retryAfterSeconds * 1000;
      await this.runSerialized(async () => {
        const latest = await this.loadConfirmedStateSerialized();
        const updated: PersistedCloudSessionState = {
          ...latest,
          resendCooldownEmail: normalized,
          resendCooldownUntil: cooldownUntil,
        };
        await this.sessionStore.saveState(updated);
        this.emitSnapshot(updated);
      }).catch(() => {
        // Best-effort local cooldown cache; still return the 429 result.
      });
      return cloudFailed({
        ...result.failure,
        status: result.failure.status ?? 429,
        code: CloudFailureCode.RATE_LIMITED,
        retryAfterSeconds,
      });
    }

    return result;
  }

  /**
   * Verifies a 6-digit email login code via `POST /v1/auth/code/verify` (with fixed
   * `device.platform = "extension"`), persists the session & JWT, fetches and stores
   * the account's 32B AES-256-GCM content key, and hydrates `/v1/account`.
   */
  async verifyEmailCode(
    email: string,
    challengeId: string,
    code: string,
    reservedAttempt?: number,
  ): Promise<CloudResult<CloudSessionSnapshot>> {
    const sanitizedCode = sanitizeEmailCode(code);
    const trimmedChallengeId = challengeId.trim();
    if (!isValidEmailCode(sanitizedCode) || trimmedChallengeId.length === 0) {
      return cloudFailed({
        status: 400,
        code: CloudFailureCode.INVALID_REQUEST,
        message: "invalid verification code",
      });
    }

    const attempt = reservedAttempt ?? this.beginSignInAttempt();
    if (attempt === 0 || this.signInGeneration !== attempt) {
      return cloudFailed({ code: CloudFailureCode.STALE_SIGN_IN });
    }

    // Serialize behind any in-flight sign-out cleanup + DELETE so the server never
    // reuses a device row only for the stale DELETE to revoke it right afterward.
    while (this.pendingSignOutRevoke) {
      await this.pendingSignOutRevoke;
    }
    if (this.signInGeneration !== attempt) {
      return cloudFailed({ code: CloudFailureCode.STALE_SIGN_IN });
    }

    const normalizedEmail = normalizeEmail(email);
    const { device, deviceKey } =
      await this.identityProvider.buildDeviceRegistration();
    if (this.signInGeneration !== attempt) {
      return cloudFailed({ code: CloudFailureCode.STALE_SIGN_IN });
    }

    const verified = await this.client.verifyEmailCode({
      challengeId: trimmedChallengeId,
      code: sanitizedCode,
      device,
    });
    if (!verified.ok) {
      return verified;
    }

    const auth = verified.value;
    const nowMs = this.clockMs();
    const nowSecs = Math.floor(nowMs / 1000);

    const commitResult = await this.runSerialized(
      async (): Promise<
        | {
            outcome: "committed";
            epoch: number;
            accountId: string;
            deviceId: string;
            state: PersistedCloudSessionState;
          }
        | { outcome: "stale" }
        | { outcome: "persist_failed"; message: string }
      > => {
        if (this.signInGeneration !== attempt) {
          return { outcome: "stale" };
        }
        let prev: PersistedCloudSessionState;
        let rawPrevToken: PersistedAccessTokenRecord | null;
        try {
          prev = await this.loadConfirmedStateSerialized();
          rawPrevToken = await this.sessionStore.loadToken();
        } catch (err) {
          return {
            outcome: "persist_failed",
            message:
              err instanceof Error
                ? err.message
                : "failed to read persisted cloud session",
          };
        }
        // Re-check after all async reads in case cancellation occurred while reading storage.
        if (this.signInGeneration !== attempt) {
          return { outcome: "stale" };
        }

        const rollbackState: PersistedCloudSessionState = {
          ...prev,
          unconfirmedCommit: false,
        };
        const rollbackToken: PersistedAccessTokenRecord | null =
          rawPrevToken && tokenMatchesState(rawPrevToken, prev)
            ? rawPrevToken
            : null;

        const nextEpoch = prev.sessionEpoch + 1;

        // WAL durability: record replaced account in pendingContentKeyDeletes
        // before confirmation so an abrupt SW termination after confirmation can
        // never lose track of an old account's content key. While unconfirmedCommit
        // is true, recovery rolls back to rollbackState BEFORE processing deletes.
        const pendingDeletes = new Set(prev.pendingContentKeyDeletes);
        pendingDeletes.delete(auth.accountId.trim());
        if (prev.accountId && prev.accountId !== auth.accountId) {
          pendingDeletes.add(prev.accountId.trim());
        }

        const entitlement: CloudEntitlement = {
          plan: auth.token.plan,
          entitlementEndsAt: null,
          entitlementResolved: true,
          quota: auth.token.quota,
          usedBytes: 0,
        };
        const stagedState: PersistedCloudSessionState = {
          schemaVersion: 1,
          status: deriveSignedInStatus(auth.token.plan),
          sessionEpoch: nextEpoch,
          accountId: auth.accountId,
          deviceId: auth.deviceId,
          keyFingerprint: deviceKey.fingerprint(),
          email: normalizedEmail.length > 0 ? normalizedEmail : null,
          entitlement,
          canDeleteAccount: false,
          lastCheckedAt: nowMs,
          revokedReason: null,
          revokedAt: null,
          resendCooldownUntil: null,
          resendCooldownEmail: null,
          clockOffsetSeconds: rollbackState.clockOffsetSeconds,
          pendingContentKeyDeletes: [...pendingDeletes],
          unconfirmedCommit: true,
        };
        const tokenRecord: PersistedAccessTokenRecord = {
          schemaVersion: 1,
          sessionEpoch: nextEpoch,
          accountId: auth.accountId,
          deviceId: auth.deviceId,
          accessToken: auth.token.accessToken,
          issuedAtSecs: nowSecs,
          expiresAtSecs: nowSecs + Math.max(0, auth.token.expiresIn),
        };
        const rollbackRecord: PersistedSignInRollbackRecord = {
          schemaVersion: 1,
          expectedEpoch: nextEpoch,
          prevState: rollbackState,
          prevToken: rollbackToken,
        };

        // Phase 1 (Stage): atomically persist unconfirmed state + candidate token +
        // rollback record. If cancelled or crashed before Phase 2 confirms, any new
        // Service Worker will restore rollbackState + rollbackToken untouched.
        try {
          await this.sessionStore.stageSignInCommit(
            stagedState,
            tokenRecord,
            rollbackRecord,
          );
        } catch (err) {
          return {
            outcome: "persist_failed",
            message:
              err instanceof Error
                ? err.message
                : "failed to stage cloud session",
          };
        }

        if (this.signInGeneration !== attempt) {
          try {
            await this.sessionStore.restoreFromRollback(
              rollbackState,
              rollbackToken,
            );
            return { outcome: "stale" };
          } catch (err) {
            // Persisted unconfirmedCommit + cloud_session_rollback ensures even a
            // brand-new Service Worker after crash/restart recovers rollbackState!
            console.error(
              "[CloudSession] Failed to roll back cancelled staged sign-in",
            );
            return {
              outcome: "persist_failed",
              message:
                err instanceof Error
                  ? err.message
                  : "failed to roll back cancelled sign-in",
            };
          }
        }

        // Phase 2 (Confirm): single atomic commit point clearing unconfirmedCommit
        // and removing cloud_session_rollback.
        const confirmedState: PersistedCloudSessionState = {
          ...stagedState,
          unconfirmedCommit: false,
        };
        try {
          await this.sessionStore.confirmSignInCommit(confirmedState);
        } catch (err) {
          // Confirm failed while unconfirmedCommit + rollbackRecord remain durable on
          // disk; attempt immediate rollback (next SW wakeup also recovers safely).
          await this.sessionStore
            .restoreFromRollback(rollbackState, rollbackToken)
            .catch(() => {});
          return {
            outcome: "persist_failed",
            message:
              err instanceof Error
                ? err.message
                : "failed to confirm cloud session commit",
          };
        }

        // Confirmed on disk with prevAccountId already in pendingContentKeyDeletes:
        // delete previous account's content key and best-effort prune succeeded entries.
        const remainingDeletes = await this.flushPendingKeyDeletes(
          pendingDeletes,
          auth.accountId,
        );
        let finalState = confirmedState;
        if (
          !stringArraysEqual(
            remainingDeletes,
            confirmedState.pendingContentKeyDeletes,
          )
        ) {
          finalState = {
            ...confirmedState,
            pendingContentKeyDeletes: remainingDeletes,
          };
          await this.sessionStore.saveState(finalState).catch(() => {
            // Non-fatal: the already-deleted keys remain idempotent on future wakeup.
            finalState = confirmedState;
          });
        }

        this.inFlightRefresh = null;
        this.inFlightContentKey = null;
        this.emitSnapshot(finalState);
        return {
          outcome: "committed",
          epoch: nextEpoch,
          accountId: auth.accountId,
          deviceId: auth.deviceId,
          state: finalState,
        };
      },
    );

    if (commitResult.outcome === "stale") {
      return cloudFailed({ code: CloudFailureCode.STALE_SIGN_IN });
    }
    if (commitResult.outcome === "persist_failed") {
      return cloudFailed({
        code: CloudFailureCode.SESSION_PERSIST_FAILED,
        message: commitResult.message,
      });
    }

    const pinned: PinnedSession = {
      epoch: commitResult.epoch,
      accountId: commitResult.accountId,
      deviceId: commitResult.deviceId,
    };

    // Immediately pull & persist the 32B AES-256-GCM account content key BEFORE
    // hydrating `/v1/account` so an account-plan change in `/v1/account` cannot
    // clear the just-issued JWT out from under `/v1/account/content-key`.
    const keyRes = await this.fetchAndPersistContentKeyPinned(pinned, null);
    if (!keyRes.ok && keyRes.kind === "signed_out") {
      return keyRes;
    }
    const acctRes = await this.refreshAccountPinned(pinned);
    if (!acctRes.ok && acctRes.kind === "signed_out") {
      return acctRes;
    }
    try {
      if (!(await this.isStillPinned(pinned))) {
        return cloudSignedOut("session_changed");
      }
      return cloudOk(await this.getSnapshot());
    } catch (err) {
      return storageFailureResult(err, "failed to read cloud session state");
    }
  }

  // ─── Token Renewal (Single-Flight + Clock-Skew + Revocation) ────────────

  /**
   * Returns a valid access token from persistent storage or coalesces concurrent
   * callers onto a single in-flight `POST /v1/auth/device-token` exchange.
   */
  async getValidAccessToken(
    forceRefresh = false,
  ): Promise<CloudResult<AccessToken>> {
    return this.getValidAccessTokenFor(forceRefresh, null, null);
  }

  /** Forces a fresh `POST /v1/auth/device-token` exchange (e.g. after plan change). */
  async forceRefreshAccessToken(): Promise<CloudResult<AccessToken>> {
    return this.getValidAccessTokenFor(true, null, null);
  }

  private async getValidAccessTokenFor(
    forceRefresh: boolean,
    expected: PinnedSession | null,
    staleAccessToken: string | null,
  ): Promise<CloudResult<AccessToken>> {
    while (true) {
      let state: PersistedCloudSessionState;
      let persistedToken: PersistedAccessTokenRecord | null;
      try {
        state = await this.loadCheckedState();
        if (!isActiveStatus(state.status) || !state.accountId || !state.deviceId) {
          return cloudSignedOut(expected ? "session_changed" : "no_session");
        }
        if (expected && !matchesPinned(state, expected)) {
          return cloudSignedOut("session_changed");
        }
        persistedToken = await this.sessionStore.loadToken();
      } catch (err) {
        return storageFailureResult(err, "failed to read cloud session state");
      }

      const nowSecs = Math.floor(this.clockMs() / 1000);
      const freshToken =
        persistedToken !== null &&
        tokenMatchesState(persistedToken, state) &&
        isTokenFreshAt(persistedToken, nowSecs)
          ? persistedToken
          : null;
      // Reuse a fresh persisted token unless explicitly forced AND either no
      // stale-token comparator was supplied or storage still holds that stale token.
      if (
        freshToken !== null &&
        (!forceRefresh ||
          (staleAccessToken !== null &&
            freshToken.accessToken !== staleAccessToken))
      ) {
        if (expected) {
          try {
            if (!(await this.isStillPinned(expected))) {
              return cloudSignedOut("session_changed");
            }
          } catch (err) {
            return storageFailureResult(
              err,
              "failed to verify cloud session state",
            );
          }
        }
        return cloudOk({
          accessToken: freshToken.accessToken,
          expiresIn: Math.max(0, freshToken.expiresAtSecs - nowSecs),
          plan: state.entitlement.plan,
          quota: state.entitlement.quota,
        });
      }

      const currentInFlight = this.inFlightRefresh;
      if (
        currentInFlight &&
        currentInFlight.sessionEpoch === state.sessionEpoch &&
        currentInFlight.deviceId === state.deviceId
      ) {
        if (
          !forceRefresh ||
          staleAccessToken !== null ||
          !currentInFlight.networkStarted
        ) {
          const awaited = await currentInFlight.promise;
          if (
            staleAccessToken !== null &&
            awaited.ok &&
            awaited.value.accessToken === staleAccessToken
          ) {
            continue;
          }
          return awaited;
        }
        const awaited = await currentInFlight.promise;
        if (!awaited.ok && awaited.kind === "signed_out") {
          return awaited;
        }
        continue;
      }

      const pinned: PinnedSession = {
        epoch: state.sessionEpoch,
        accountId: state.accountId,
        deviceId: state.deviceId,
      };
      const entry: InFlightTokenRefresh = {
        sessionEpoch: pinned.epoch,
        deviceId: pinned.deviceId,
        networkStarted: false,
        promise: Promise.resolve(cloudFailed({})),
      };

      const refreshPromise = this.executeDeviceTokenRefresh(
        pinned,
        state.clockOffsetSeconds,
        entry,
      ).finally(() => {
        if (this.inFlightRefresh === entry) {
          this.inFlightRefresh = null;
        }
      });
      (entry as { promise: Promise<CloudResult<AccessToken>> }).promise =
        refreshPromise;
      this.inFlightRefresh = entry;

      return refreshPromise;
    }
  }

  private async executeDeviceTokenRefresh(
    pinned: PinnedSession,
    initialClockOffset: number,
    entry: InFlightTokenRefresh,
  ): Promise<CloudResult<AccessToken>> {
    const deviceKey = await this.identityProvider.loadExistingDeviceKey();
    if (!deviceKey) {
      await this.loadCheckedState().catch(() => {});
      return cloudSignedOut("key_missing");
    }
    try {
      if (!(await this.isStillPinned(pinned))) {
        return cloudSignedOut("session_changed");
      }
    } catch (err) {
      return storageFailureResult(err, "failed to verify cloud session state");
    }

    entry.networkStarted = true;
    let clockOffset = initialClockOffset;
    let result = await this.postDeviceToken(
      deviceKey,
      pinned.deviceId,
      clockOffset,
    );

    if (!result.ok && result.kind === "clock_skew") {
      const serverTime = result.serverTime;
      clockOffset = serverTime - Math.floor(this.clockMs() / 1000);
      await this.persistClockOffset(clockOffset);
      try {
        if (!(await this.isStillPinned(pinned))) {
          return cloudSignedOut("session_changed");
        }
      } catch (err) {
        return storageFailureResult(
          err,
          "failed to verify cloud session state",
        );
      }
      result = await this.postDeviceToken(
        deviceKey,
        pinned.deviceId,
        clockOffset,
      );
    }

    if (result.ok) {
      const token = result.value;
      const nowMs = this.clockMs();
      const nowSecs = Math.floor(nowMs / 1000);
      let committed: boolean;
      try {
        committed = await this.runSerialized(async () => {
          const latest = await this.loadConfirmedStateSerialized();
          if (!matchesPinned(latest, pinned)) {
            return false;
          }
          const preservedEndsAt =
            token.plan === latest.entitlement.plan &&
            token.plan !== "none" &&
            token.plan !== "cloud_lifetime"
              ? latest.entitlement.entitlementEndsAt
              : null;
          const nextEntitlement: CloudEntitlement = {
            plan: token.plan,
            entitlementEndsAt: preservedEndsAt,
            entitlementResolved: true,
            quota: token.quota,
            usedBytes: latest.entitlement.usedBytes,
          };
          const nextState: PersistedCloudSessionState = {
            ...latest,
            status: deriveSignedInStatus(token.plan),
            entitlement: nextEntitlement,
            lastCheckedAt: nowMs,
            clockOffsetSeconds: clockOffset,
          };
          const tokenRecord: PersistedAccessTokenRecord = {
            schemaVersion: 1,
            sessionEpoch: pinned.epoch,
            accountId: pinned.accountId,
            deviceId: pinned.deviceId,
            accessToken: token.accessToken,
            issuedAtSecs: nowSecs,
            expiresAtSecs: nowSecs + Math.max(0, token.expiresIn),
          };
          await this.sessionStore.saveStateAndToken(nextState, tokenRecord);
          this.emitSnapshot(nextState);
          return true;
        });
      } catch (err) {
        return storageFailureResult(
          err,
          "failed to persist refreshed access token",
        );
      }
      if (!committed) {
        return cloudSignedOut("session_changed");
      }
      return result;
    }

    if (result.kind === "signed_out") {
      console.warn(
        `[CloudSession] Terminal device-token rejection (${result.code}); revoking local session`,
      );
      try {
        const { transitioned } = await this.transitionToRevoked(
          pinned,
          result.code,
        );
        return transitioned ? result : cloudSignedOut("session_changed");
      } catch (err) {
        return storageFailureResult(
          err,
          "failed to persist revoked session state",
        );
      }
    }

    if (result.kind === "clock_skew") {
      console.error(
        "[CloudSession] device-token still reported clock_skew after retry",
      );
      return result;
    }

    return result;
  }

  private async postDeviceToken(
    deviceKey: CloudDeviceKey,
    deviceId: string,
    clockOffsetSeconds: number,
  ): Promise<CloudResult<AccessToken>> {
    const timestamp =
      Math.floor(this.clockMs() / 1000) + clockOffsetSeconds;
    const nonce = CloudDeviceKey.randomNonce();
    const signature = await deviceKey.signProof(deviceId, timestamp, nonce);
    return this.client.deviceToken({
      deviceId,
      timestamp,
      nonce,
      signature,
    });
  }

  private async persistClockOffset(offsetSeconds: number): Promise<void> {
    await this.runSerialized(async () => {
      const latest = await this.loadConfirmedStateSerialized();
      if (latest.clockOffsetSeconds === offsetSeconds) return;
      await this.sessionStore.saveState({
        ...latest,
        clockOffsetSeconds: offsetSeconds,
      });
    }).catch(() => {
      // Best-effort clock-offset cache; retry still uses the in-memory offset.
    });
  }

  // ─── Authenticated Wrapper (with 401 Single Retry) ──────────────────────

  /**
   * Executes an authenticated cloud API operation with a valid JWT pinned to the
   * current session epoch, retrying once on HTTP 401 after a forced single-flight
   * `device-token` renewal.
   */
  async withAccessToken<T>(
    op: (accessToken: string) => Promise<CloudResult<T>>,
  ): Promise<CloudResult<T>> {
    let pinned: PinnedSession | null;
    try {
      pinned = await this.currentPinnedSession();
    } catch (err) {
      return storageFailureResult(err, "failed to read cloud session state");
    }
    if (!pinned) {
      return cloudSignedOut("no_session");
    }
    return this.withAccessTokenPinned(pinned, op);
  }

  private async withAccessTokenPinned<T>(
    pinned: PinnedSession,
    op: (accessToken: string) => Promise<CloudResult<T>>,
  ): Promise<CloudResult<T>> {
    const firstToken = await this.getValidAccessTokenFor(false, pinned, null);
    if (!firstToken.ok) {
      return firstToken;
    }
    try {
      if (!(await this.isStillPinned(pinned))) {
        return cloudSignedOut("session_changed");
      }
    } catch (err) {
      return storageFailureResult(err, "failed to verify cloud session state");
    }

    const firstResult = await op(firstToken.value.accessToken);
    if (
      firstResult.ok ||
      firstResult.kind !== "failed" ||
      !isUnauthorizedFailure(firstResult.failure)
    ) {
      try {
        if (!(await this.isStillPinned(pinned))) {
          return cloudSignedOut("session_changed");
        }
      } catch (err) {
        return storageFailureResult(
          err,
          "failed to verify cloud session state",
        );
      }
      return firstResult;
    }

    const refreshed = await this.getValidAccessTokenFor(
      true,
      pinned,
      firstToken.value.accessToken,
    );
    if (!refreshed.ok) {
      return refreshed;
    }
    try {
      if (!(await this.isStillPinned(pinned))) {
        return cloudSignedOut("session_changed");
      }
    } catch (err) {
      return storageFailureResult(err, "failed to verify cloud session state");
    }

    const retryResult = await op(refreshed.value.accessToken);
    try {
      if (!(await this.isStillPinned(pinned))) {
        return cloudSignedOut("session_changed");
      }
    } catch (err) {
      return storageFailureResult(err, "failed to verify cloud session state");
    }
    return retryResult;
  }

  // ─── Content Key Resolution ─────────────────────────────────────────────

  /**
   * Loads the active account's 32-byte AES-256-GCM content key from local storage;
   * fetches and persists it from `GET /v1/account/content-key` when absent, corrupt,
   * or mismatched with `expectedKeyId`. Coalesces concurrent fetches.
   */
  async getContentKey(
    expectedKeyId?: string,
  ): Promise<CloudResult<CloudContentKey>> {
    let pinned: PinnedSession | null;
    try {
      pinned = await this.currentPinnedSession();
    } catch (err) {
      return storageFailureResult(err, "failed to read cloud session state");
    }
    if (!pinned) {
      return cloudSignedOut("no_session");
    }
    const normalizedExpected = expectedKeyId?.trim() || null;
    const cached = await this.contentKeyStore.load(pinned.accountId);
    if (
      cached &&
      (normalizedExpected === null || cached.keyId === normalizedExpected)
    ) {
      try {
        if (!(await this.isStillPinned(pinned))) {
          return cloudSignedOut("session_changed");
        }
      } catch (err) {
        return storageFailureResult(
          err,
          "failed to verify cloud session state",
        );
      }
      return cloudOk(cached);
    }
    return this.fetchAndPersistContentKeyPinned(pinned, normalizedExpected);
  }

  private async fetchAndPersistContentKeyPinned(
    pinned: PinnedSession,
    expectedKeyId: string | null,
  ): Promise<CloudResult<CloudContentKey>> {
    const existing = this.inFlightContentKey;
    if (
      existing &&
      existing.sessionEpoch === pinned.epoch &&
      existing.accountId === pinned.accountId &&
      existing.expectedKeyId === expectedKeyId
    ) {
      return existing.promise;
    }

    const promise = this.executeContentKeyFetch(pinned, expectedKeyId).finally(
      () => {
        if (this.inFlightContentKey?.promise === promise) {
          this.inFlightContentKey = null;
        }
      },
    );
    this.inFlightContentKey = {
      sessionEpoch: pinned.epoch,
      accountId: pinned.accountId,
      expectedKeyId,
      promise,
    };
    return promise;
  }

  private async executeContentKeyFetch(
    pinned: PinnedSession,
    expectedKeyId: string | null,
  ): Promise<CloudResult<CloudContentKey>> {
    const fetched = await this.withAccessTokenPinned(pinned, (jwt) =>
      this.client.getContentKey(jwt),
    );
    if (!fetched.ok) {
      return fetched;
    }

    const parsed = parseCloudContentKey(fetched.value);
    if (!parsed) {
      console.error(
        `[CloudSession] Invalid content key payload for keyId=${fetched.value.keyId}`,
      );
      return cloudFailed({
        status: 200,
        code: CloudFailureCode.BAD_RESPONSE,
        message: "invalid cloud content key payload",
      });
    }

    // Re-check pinned session epoch under serialization so a racing sign-out /
    // revocation never has its deleted key written back to storage.
    let stillActive: boolean;
    try {
      stillActive = await this.runSerialized(async () => {
        const latest = await this.loadConfirmedStateSerialized();
        if (!matchesPinned(latest, pinned)) {
          return false;
        }
        const trimmedId = pinned.accountId.trim();
        if (latest.pendingContentKeyDeletes.includes(trimmedId)) {
          await this.sessionStore.saveState({
            ...latest,
            pendingContentKeyDeletes: latest.pendingContentKeyDeletes.filter(
              (id) => id !== trimmedId,
            ),
          });
        }
        await this.contentKeyStore.save(pinned.accountId, parsed);
        return true;
      });
    } catch (err) {
      return storageFailureResult(err, "failed to persist content key state");
    }

    if (!stillActive) {
      return cloudSignedOut("session_changed");
    }

    if (expectedKeyId !== null && parsed.keyId !== expectedKeyId) {
      console.warn(
        `[CloudSession] Server returned keyId=${parsed.keyId} instead of expected=${expectedKeyId}`,
      );
      return cloudFailed({
        status: 200,
        code: CloudFailureCode.CONTENT_KEY_ID_MISMATCH,
        message: `expected content key '${expectedKeyId}', server returned '${parsed.keyId}'`,
      });
    }

    return cloudOk(parsed);
  }

  // ─── Account & Device Management ────────────────────────────────────────

  /** Re-reads `GET /v1/account` and persists updated email, entitlement, and quota usage. */
  async refreshAccount(): Promise<CloudResult<CloudAccount>> {
    let pinned: PinnedSession | null;
    try {
      pinned = await this.currentPinnedSession();
    } catch (err) {
      return storageFailureResult(err, "failed to read cloud session state");
    }
    if (!pinned) {
      return cloudSignedOut("no_session");
    }
    return this.refreshAccountPinned(pinned);
  }

  private async refreshAccountPinned(
    pinned: PinnedSession,
  ): Promise<CloudResult<CloudAccount>> {
    const result = await this.withAccessTokenPinned(pinned, (jwt) =>
      this.client.getAccount(jwt),
    );
    if (!result.ok) {
      return result;
    }

    const account = result.value;
    let applied: boolean;
    try {
      applied = await this.runSerialized(async () => {
        const latest = await this.loadConfirmedStateSerialized();
        if (!matchesPinned(latest, pinned)) return false;

        const updatedEmail = extractDisplayEmail(account) ?? latest.email;
        const planChanged =
          latest.entitlement.plan !== account.plan ||
          latest.entitlement.quota.storageBytes !== account.quota.storageBytes ||
          latest.entitlement.quota.maxItemBytes !== account.quota.maxItemBytes ||
          latest.entitlement.quota.retentionDays !== account.quota.retentionDays;

        const nextState: PersistedCloudSessionState = {
          ...latest,
          status: deriveSignedInStatus(account.plan),
          email: updatedEmail,
          entitlement: {
            plan: account.plan,
            entitlementEndsAt: account.entitlementEndsAt,
            entitlementResolved: true,
            quota: account.quota,
            usedBytes: account.usedBytes,
          },
          canDeleteAccount: account.canDeleteAccount,
        };
        // Invalidate cached JWT atomically if plan/quota changed so the next call
        // obtains updated JWT claims.
        if (planChanged) {
          await this.sessionStore.saveStateAndToken(nextState, null);
        } else {
          await this.sessionStore.saveState(nextState);
        }
        this.emitSnapshot(nextState);
        return true;
      });
    } catch (err) {
      return storageFailureResult(
        err,
        "failed to persist refreshed account state",
      );
    }
    if (!applied) {
      return cloudSignedOut("session_changed");
    }

    return result;
  }

  /** Lists active devices via `GET /v1/devices`. */
  async refreshDevices(): Promise<CloudResult<CloudDeviceList>> {
    return this.withAccessToken((jwt) => this.client.getDevices(jwt));
  }

  /**
   * Revokes a device via `DELETE /v1/devices/{id}`; HTTP 404 counts as already removed.
   * Removing the current device immediately clears local credentials and transitions to `LoggedOut`.
   */
  async removeDevice(deviceId: string): Promise<CloudResult<void>> {
    let pinned: PinnedSession | null;
    try {
      pinned = await this.currentPinnedSession();
    } catch (err) {
      return storageFailureResult(err, "failed to read cloud session state");
    }
    if (!pinned) {
      return cloudSignedOut("no_session");
    }
    const result = await this.withAccessTokenPinned(pinned, (jwt) =>
      this.client.removeDevice(jwt, deviceId),
    );
    const gone =
      result.ok ||
      (result.kind === "failed" && result.failure.status === 404);
    if (!gone) {
      return result;
    }
    if (deviceId === pinned.deviceId) {
      try {
        await this.clearToLoggedOut(pinned);
      } catch (err) {
        return storageFailureResult(
          err,
          "failed to clear local session after device removal",
        );
      }
    }
    return cloudOk(undefined);
  }

  // ─── Sign-Out, Revocation & External Signal Hooks ───────────────────────

  /**
   * Clears all local session credentials, JWT, and per-account content key immediately,
   * transitions to `LoggedOut`, and best-effort revokes this device on the server.
   */
  async signOut(): Promise<CloudSessionSnapshot> {
    this.signInGeneration += 1;

    // Synchronously install the sign-out barrier BEFORE any async work so a rapid
    // verifyEmailCode() cannot race ahead of local cleanup or server-side DELETE.
    const prevRevoke = this.pendingSignOutRevoke;
    let resolveRevokeBarrier!: () => void;
    const revokeBarrier = new Promise<void>((resolve) => {
      resolveRevokeBarrier = resolve;
    });
    this.pendingSignOutRevoke = revokeBarrier;

    try {
      const cleanup = await this.runSerialized(async () => {
        const latest = await this.sessionStore.loadState();
        const prevToken = await this.sessionStore.loadToken();
        const unconfirmedRb = latest.unconfirmedCommit
          ? await this.sessionStore.loadRollback()
          : null;
        const effectiveState =
          unconfirmedRb && unconfirmedRb.expectedEpoch === latest.sessionEpoch
            ? unconfirmedRb.prevState
            : latest;
        const effectiveToken =
          unconfirmedRb && unconfirmedRb.expectedEpoch === latest.sessionEpoch
            ? unconfirmedRb.prevToken
            : prevToken;

        const nowSecs = Math.floor(this.clockMs() / 1000);
        const reusableJwt =
          effectiveToken &&
          tokenMatchesState(effectiveToken, effectiveState) &&
          isTokenUnexpiredAt(effectiveToken, nowSecs)
            ? effectiveToken.accessToken
            : null;
        const revokeTarget =
          !effectiveState.unconfirmedCommit &&
          isActiveStatus(effectiveState.status) &&
          effectiveState.deviceId
            ? {
                deviceId: effectiveState.deviceId,
                clockOffsetSeconds: effectiveState.clockOffsetSeconds,
                reusableJwt,
              }
            : null;

        const pendingDeletes = new Set([
          ...latest.pendingContentKeyDeletes,
          ...effectiveState.pendingContentKeyDeletes,
        ]);
        if (latest.accountId) {
          pendingDeletes.add(latest.accountId.trim());
        }
        if (effectiveState.accountId) {
          pendingDeletes.add(effectiveState.accountId.trim());
        }

        const remainingDeletes = await this.flushPendingKeyDeletes(
          pendingDeletes,
          null,
        );

        const loggedOut: PersistedCloudSessionState = {
          schemaVersion: 1,
          status: "LoggedOut",
          sessionEpoch: latest.sessionEpoch + 1,
          accountId: null,
          deviceId: null,
          keyFingerprint: null,
          email: null,
          entitlement: {
            ...EMPTY_CLOUD_ENTITLEMENT,
            quota: { ...EMPTY_CLOUD_QUOTA },
          },
          canDeleteAccount: false,
          lastCheckedAt: null,
          revokedReason: null,
          revokedAt: null,
          resendCooldownUntil: null,
          resendCooldownEmail: null,
          clockOffsetSeconds: effectiveState.clockOffsetSeconds,
          pendingContentKeyDeletes: remainingDeletes,
          unconfirmedCommit: false,
        };
        await this.sessionStore.restoreFromRollback(loggedOut, null);
        this.inFlightRefresh = null;
        this.inFlightContentKey = null;
        const snapshot = this.emitSnapshot(loggedOut);
        return { snapshot, revokeTarget };
      });

      if (prevRevoke) {
        await prevRevoke;
      }
      if (cleanup.revokeTarget) {
        await this.revokeOnServerBestEffort(
          cleanup.revokeTarget.deviceId,
          cleanup.revokeTarget.clockOffsetSeconds,
          cleanup.revokeTarget.reusableJwt,
        );
      }

      return cleanup.snapshot;
    } finally {
      if (this.pendingSignOutRevoke === revokeBarrier) {
        this.pendingSignOutRevoke = null;
      }
      resolveRevokeBarrier();
    }
  }

  /** Transitions `Revoked` -> `LoggedOut` after the user acknowledges the revocation notice. */
  async dismissRevoked(): Promise<CloudSessionSnapshot> {
    return this.runSerialized(async () => {
      const latest = await this.loadConfirmedStateSerialized();
      if (latest.status !== "Revoked") {
        return toSessionSnapshot(latest);
      }
      const nextState: PersistedCloudSessionState = {
        ...latest,
        status: "LoggedOut",
        revokedReason: null,
        revokedAt: null,
      };
      await this.sessionStore.saveState(nextState);
      return this.emitSnapshot(nextState);
    });
  }

  /**
   * Handles an external terminal revocation signal (such as AccountHub WS close code 4001)
   * by wiping credentials and entering `Revoked`.
   */
  async handleExternalDeviceRevoked(
    reason = "device_revoked",
  ): Promise<CloudSessionSnapshot> {
    const pinned = await this.currentPinnedSession();
    if (!pinned) {
      return this.getSnapshot();
    }
    const { snapshot } = await this.transitionToRevoked(pinned, reason);
    return snapshot;
  }

  /**
   * Handles a `402 subscription_required` signal from sync endpoints by downgrading
   * `Ready` -> `SignedInNoPlan` and invalidating cached JWT claims.
   */
  async markSubscriptionRequired(): Promise<CloudSessionSnapshot> {
    return this.runSerialized(async () => {
      const latest = await this.loadConfirmedStateSerialized();
      if (!isActiveStatus(latest.status)) {
        return toSessionSnapshot(latest);
      }
      const nextState: PersistedCloudSessionState = {
        ...latest,
        status: "SignedInNoPlan",
        entitlement: {
          ...latest.entitlement,
          plan: "none",
          entitlementEndsAt: null,
          entitlementResolved: true,
        },
      };
      await this.sessionStore.saveStateAndToken(nextState, null);
      return this.emitSnapshot(nextState);
    });
  }

  /**
   * Handles a real-time plan change push (`{"type":"plan"}`) by updating persisted
   * entitlement status and forcing a fresh JWT + account refresh.
   */
  async handleExternalPlanChanged(
    rawPlan: string | CloudPlan,
  ): Promise<CloudResult<AccessToken>> {
    const plan = normalizeCloudPlan(rawPlan);
    try {
      await this.runSerialized(async () => {
        const latest = await this.loadConfirmedStateSerialized();
        if (!isActiveStatus(latest.status)) return;
        const nextState: PersistedCloudSessionState = {
          ...latest,
          status: deriveSignedInStatus(plan),
          entitlement: {
            ...latest.entitlement,
            plan,
            entitlementEndsAt:
              plan === "none" || plan === "cloud_lifetime"
                ? null
                : latest.entitlement.entitlementEndsAt,
            entitlementResolved: true,
          },
        };
        await this.sessionStore.saveStateAndToken(nextState, null);
        this.emitSnapshot(nextState);
      });
    } catch (err) {
      return storageFailureResult(
        err,
        "failed to persist updated plan status",
      );
    }
    return this.forceRefreshAccessToken();
  }

  private async transitionToRevoked(
    pinned: PinnedSession,
    code: string,
  ): Promise<{ transitioned: boolean; snapshot: CloudSessionSnapshot }> {
    return this.runSerialized(async () => {
      const latest = await this.loadConfirmedStateSerialized();
      if (!matchesPinned(latest, pinned)) {
        return { transitioned: false, snapshot: toSessionSnapshot(latest) };
      }
      this.signInGeneration += 1;
      const pendingDeletes = new Set(latest.pendingContentKeyDeletes);
      pendingDeletes.add(pinned.accountId.trim());
      const remainingDeletes = await this.flushPendingKeyDeletes(
        pendingDeletes,
        null,
      );

      const revokedState: PersistedCloudSessionState = {
        schemaVersion: 1,
        status: "Revoked",
        sessionEpoch: latest.sessionEpoch + 1,
        accountId: null,
        deviceId: null,
        keyFingerprint: null,
        email: null,
        entitlement: {
          ...EMPTY_CLOUD_ENTITLEMENT,
          quota: { ...EMPTY_CLOUD_QUOTA },
        },
        canDeleteAccount: false,
        lastCheckedAt: null,
        revokedReason: code,
        revokedAt: this.clockMs(),
        resendCooldownUntil: null,
        resendCooldownEmail: null,
        clockOffsetSeconds: latest.clockOffsetSeconds,
        pendingContentKeyDeletes: remainingDeletes,
        unconfirmedCommit: false,
      };
      await this.sessionStore.saveStateAndToken(revokedState, null);
      this.inFlightRefresh = null;
      this.inFlightContentKey = null;
      return { transitioned: true, snapshot: this.emitSnapshot(revokedState) };
    });
  }

  private async clearToLoggedOut(
    pinned: PinnedSession,
  ): Promise<CloudSessionSnapshot> {
    return this.runSerialized(async () => {
      const latest = await this.loadConfirmedStateSerialized();
      if (!matchesPinned(latest, pinned)) {
        return toSessionSnapshot(latest);
      }
      this.signInGeneration += 1;
      const pendingDeletes = new Set(latest.pendingContentKeyDeletes);
      pendingDeletes.add(pinned.accountId.trim());
      const remainingDeletes = await this.flushPendingKeyDeletes(
        pendingDeletes,
        null,
      );

      const loggedOut: PersistedCloudSessionState = {
        schemaVersion: 1,
        status: "LoggedOut",
        sessionEpoch: latest.sessionEpoch + 1,
        accountId: null,
        deviceId: null,
        keyFingerprint: null,
        email: null,
        entitlement: {
          ...EMPTY_CLOUD_ENTITLEMENT,
          quota: { ...EMPTY_CLOUD_QUOTA },
        },
        canDeleteAccount: false,
        lastCheckedAt: null,
        revokedReason: null,
        revokedAt: null,
        resendCooldownUntil: null,
        resendCooldownEmail: null,
        clockOffsetSeconds: latest.clockOffsetSeconds,
        pendingContentKeyDeletes: remainingDeletes,
        unconfirmedCommit: false,
      };
      await this.sessionStore.saveStateAndToken(loggedOut, null);
      this.inFlightRefresh = null;
      this.inFlightContentKey = null;
      return this.emitSnapshot(loggedOut);
    });
  }

  private async revokeOnServerBestEffort(
    deviceId: string,
    clockOffsetSeconds: number,
    reusableJwt: string | null,
  ): Promise<void> {
    if (reusableJwt) {
      const first = await this.client.removeDevice(reusableJwt, deviceId);
      if (
        first.ok ||
        first.kind !== "failed" ||
        !isUnauthorizedFailure(first.failure)
      ) {
        return;
      }
    }

    const deviceKey = await this.identityProvider.loadExistingDeviceKey();
    if (!deviceKey) return;

    let offset = clockOffsetSeconds;
    let tokenRes = await this.postDeviceToken(deviceKey, deviceId, offset);
    if (!tokenRes.ok && tokenRes.kind === "clock_skew") {
      offset = tokenRes.serverTime - Math.floor(this.clockMs() / 1000);
      tokenRes = await this.postDeviceToken(deviceKey, deviceId, offset);
    }
    if (!tokenRes.ok) return;
    await this.client.removeDevice(tokenRes.value.accessToken, deviceId);
  }
}
