import {
  createContext,
  useContext,
  useState,
  useEffect,
  useCallback,
  useMemo,
  useRef,
  createElement,
  type ReactNode,
} from "react";
import {
  CloudFailureCode,
  DEFAULT_CLOUD_SYNC_SETTINGS,
  EMAIL_CODE_RESEND_COOLDOWN_SECONDS,
  createInitialSessionState,
  normalizeEmail,
  toSessionSnapshot,
  type BlobDownloadOptions,
  type BlobDownloadResult,
  type CloudAccount,
  type CloudBlobDownloadProgress,
  type CloudDevice,
  type CloudDeviceList,
  type CloudLinkState,
  type CloudResult,
  type CloudSessionSnapshot,
  type CloudSyncNotice,
  type CloudSyncSettings,
  type CloudSyncStatusSnapshot,
  type EmailCodeStartResponse,
  cloudFailed,
  cloudOk,
} from "@/shared/cloud";

export const STORAGE_KEY_PENDING_EMAIL_SIGN_IN = "cloud_pending_email_sign_in";
const DEFAULT_EMAIL_CODE_EXPIRES_SECONDS = 600;

export interface PendingEmailSignIn {
  readonly email: string;
  readonly challengeId: string;
  readonly expiresAtMs: number;
  readonly cooldownUntilMs: number;
}

function parsePendingEmailSignIn(
  raw: unknown,
  nowMs: number = Date.now(),
): PendingEmailSignIn | null {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return null;
  const obj = raw as Record<string, unknown>;
  const email = typeof obj.email === "string" ? normalizeEmail(obj.email) : "";
  const challengeId =
    typeof obj.challengeId === "string" ? obj.challengeId.trim() : "";
  const expiresAtMs =
    typeof obj.expiresAtMs === "number" && Number.isFinite(obj.expiresAtMs)
      ? obj.expiresAtMs
      : 0;
  const cooldownUntilMs =
    typeof obj.cooldownUntilMs === "number" &&
    Number.isFinite(obj.cooldownUntilMs)
      ? obj.cooldownUntilMs
      : 0;
  if (!email || !challengeId || expiresAtMs <= nowMs) return null;
  return { email, challengeId, expiresAtMs, cooldownUntilMs };
}

export async function readPendingEmailSignIn(): Promise<PendingEmailSignIn | null> {
  try {
    const area = chrome?.storage?.session;
    if (!area?.get) return null;
    const stored = await area.get(STORAGE_KEY_PENDING_EMAIL_SIGN_IN);
    const parsed = parsePendingEmailSignIn(
      stored[STORAGE_KEY_PENDING_EMAIL_SIGN_IN],
    );
    if (!parsed && STORAGE_KEY_PENDING_EMAIL_SIGN_IN in stored) {
      await area.remove(STORAGE_KEY_PENDING_EMAIL_SIGN_IN).catch(() => {});
    }
    return parsed;
  } catch {
    return null;
  }
}

let pendingEmailStorageQueue: Promise<void> = Promise.resolve();

export function persistPendingEmailSignIn(
  pending: PendingEmailSignIn | null,
): Promise<void> {
  const op = pendingEmailStorageQueue.then(async () => {
    try {
      const area = chrome?.storage?.session;
      if (!area) return;
      if (pending) {
        await area.set({ [STORAGE_KEY_PENDING_EMAIL_SIGN_IN]: pending });
      } else {
        await area.remove(STORAGE_KEY_PENDING_EMAIL_SIGN_IN);
      }
    } catch {
      // Best-effort session persistence; keep in-memory state working.
    }
  });
  pendingEmailStorageQueue = op.then(
    () => undefined,
    () => undefined,
  );
  return op;
}

export async function requestUpdateCloudSettings(
  patch: Partial<CloudSyncSettings>,
): Promise<CloudResult<{ settings: CloudSyncSettings; revision?: number }>> {
  try {
    const res = (await chrome.runtime.sendMessage({
      type: "CLOUD_UPDATE_SYNC_SETTINGS",
      settings: patch,
    })) as
      | { settings?: CloudSyncSettings; revision?: number; error?: string }
      | undefined;
    if (res && !res.error && res.settings) {
      return cloudOk({
        settings: res.settings,
        ...(typeof res.revision === "number" ? { revision: res.revision } : {}),
      });
    }
    return cloudFailed({
      status: null,
      message: res?.error ?? "Failed to save cloud sync settings",
    });
  } catch (err) {
    return cloudFailed({
      status: null,
      message:
        err instanceof Error
          ? err.message
          : "Failed to save cloud sync settings",
    });
  }
}

export interface EmailCodeStartGuard {
  readonly nextGeneration: () => number;
  readonly isCurrent: (gen: number) => boolean;
}

/**
 * Sends `CLOUD_START_EMAIL_CODE` guarded by a monotonic generation counter so a
 * delayed send/resend response arriving after cancel or a newer email request
 * never restores a cancelled OTP challenge into session storage or UI state.
 */
export async function executeGuardedStartEmailCode(
  email: string,
  guard: EmailCodeStartGuard,
  onPendingUpdated: (next: PendingEmailSignIn) => void,
  onCooldownUpdated: (normalizedEmail: string, cooldownUntilMs: number) => void,
): Promise<CloudResult<EmailCodeStartResponse>> {
  const normalized = normalizeEmail(email);
  const gen = guard.nextGeneration();
  try {
    const res = (await chrome.runtime.sendMessage({
      type: "CLOUD_START_EMAIL_CODE",
      email: normalized,
    })) as CloudResult<EmailCodeStartResponse> | undefined;
    if (!guard.isCurrent(gen)) {
      return cloudFailed({
        status: null,
        code: CloudFailureCode.STALE_SIGN_IN,
        message: "Sign-in request superseded or cancelled",
      });
    }
    if (res?.ok) {
      const now = Date.now();
      const waitSecs =
        res.value.retryAfterSeconds > 0
          ? res.value.retryAfterSeconds
          : EMAIL_CODE_RESEND_COOLDOWN_SECONDS;
      const expiresSecs =
        res.value.expiresInSeconds > 0
          ? res.value.expiresInSeconds
          : DEFAULT_EMAIL_CODE_EXPIRES_SECONDS;
      onPendingUpdated({
        email: normalized,
        challengeId: res.value.challengeId,
        expiresAtMs: now + expiresSecs * 1000,
        cooldownUntilMs: now + waitSecs * 1000,
      });
    } else if (
      res &&
      !res.ok &&
      res.kind === "failed" &&
      res.failure.retryAfterSeconds &&
      res.failure.retryAfterSeconds > 0
    ) {
      onCooldownUpdated(
        normalized,
        Date.now() + res.failure.retryAfterSeconds * 1000,
      );
    }
    return (
      res ??
      cloudFailed({ status: null, message: "Background worker unavailable" })
    );
  } catch (err) {
    if (!guard.isCurrent(gen)) {
      return cloudFailed({
        status: null,
        code: CloudFailureCode.STALE_SIGN_IN,
        message: "Sign-in request superseded or cancelled",
      });
    }
    return cloudFailed({
      status: null,
      message: err instanceof Error ? err.message : "Network error",
    });
  }
}

export function shouldApplySettingsRevision(
  currentRevision: number,
  incomingRevision: number | undefined,
): boolean {
  if (typeof incomingRevision !== "number") return true;
  return incomingRevision >= currentRevision;
}

/**
 * Determines whether a `CLOUD_SESSION_CHANGED` snapshot should invalidate an
 * in-flight or persisted email-code sign-in attempt.
 *
 * Invalidates when sign-in completes (`Ready` / `SignedInNoPlan`) or when an
 * active signed-in session transitions into `Revoked`. Cooldown broadcasts
 * emitted while already `Revoked` (or `LoggedOut`) must NOT cancel a fresh
 * sign-in started on the revocation screen.
 */
export function shouldInvalidatePendingSignInOnSessionChange(
  prevStatus: CloudSessionSnapshot["status"],
  nextStatus: CloudSessionSnapshot["status"],
): boolean {
  if (nextStatus === "Ready" || nextStatus === "SignedInNoPlan") {
    return true;
  }
  return (
    nextStatus === "Revoked" &&
    (prevStatus === "Ready" || prevStatus === "SignedInNoPlan")
  );
}

export async function requestCloudSignOut(): Promise<
  CloudResult<CloudSessionSnapshot>
> {
  try {
    const res = (await chrome.runtime.sendMessage({
      type: "CLOUD_SIGN_OUT",
    })) as { session?: CloudSessionSnapshot; error?: string } | undefined;
    if (
      res &&
      !res.error &&
      res.session &&
      (res.session.status === "LoggedOut" || res.session.status === "Revoked")
    ) {
      return cloudOk(res.session);
    }
    return cloudFailed({
      status: null,
      message: res?.error ?? "Sign-out failed",
    });
  } catch (err) {
    return cloudFailed({
      status: null,
      message: err instanceof Error ? err.message : "Sign-out failed",
    });
  }
}

export interface CloudStateContextValue {
  readonly session: CloudSessionSnapshot;
  readonly linkState: CloudLinkState;
  readonly settings: CloudSyncSettings;
  readonly devices: readonly CloudDevice[];
  readonly maxDevices: number;
  readonly canManageDevices: boolean;
  readonly outboxPendingCount: number;
  readonly outboxFailedCount: number;
  readonly lastNotice: CloudSyncNotice | null;
  readonly downloadProgress: Readonly<Record<string, CloudBlobDownloadProgress>>;
  readonly pendingEmailSignIn: PendingEmailSignIn | null;
  readonly loading: boolean;
  readonly refreshingAccount: boolean;
  readonly refreshingDevices: boolean;
  readonly syncingNow: boolean;
  readonly startEmailCode: (
    email: string,
  ) => Promise<CloudResult<EmailCodeStartResponse>>;
  readonly verifyEmailCode: (
    email: string,
    challengeId: string,
    code: string,
  ) => Promise<CloudResult<CloudSessionSnapshot>>;
  readonly cancelPendingSignIn: () => Promise<void>;
  readonly signOut: () => Promise<CloudResult<CloudSessionSnapshot>>;
  readonly dismissRevoked: () => Promise<CloudResult<CloudSessionSnapshot>>;
  readonly refreshAccount: () => Promise<CloudResult<CloudAccount>>;
  readonly refreshDevices: () => Promise<CloudResult<CloudDeviceList>>;
  readonly removeDevice: (deviceId: string) => Promise<CloudResult<void>>;
  readonly updateSettings: (
    patch: Partial<CloudSyncSettings>,
  ) => Promise<CloudResult<CloudSyncSettings>>;
  readonly syncNow: () => Promise<void>;
  readonly retryFailedOutbox: () => Promise<number>;
  readonly dismissNotice: () => Promise<void>;
  readonly downloadCloudBlob: (
    pasteUuid: string,
    options?: BlobDownloadOptions,
  ) => Promise<BlobDownloadResult>;
}

const INITIAL_SESSION: CloudSessionSnapshot = toSessionSnapshot(
  createInitialSessionState(),
);

const CloudStateContext = createContext<CloudStateContextValue | null>(null);

export function blobProgressKey(pasteUuid: string, blobIdx: number): string {
  return `${pasteUuid}:${blobIdx}`;
}

export function CloudStateProvider({ children }: { children: ReactNode }) {
  const [session, setSession] = useState<CloudSessionSnapshot>(INITIAL_SESSION);
  const [linkState, setLinkState] = useState<CloudLinkState>("disconnected");
  const [settings, setSettings] = useState<CloudSyncSettings>(
    DEFAULT_CLOUD_SYNC_SETTINGS,
  );
  const [devices, setDevices] = useState<readonly CloudDevice[]>([]);
  const [maxDevices, setMaxDevices] = useState<number>(5);
  const [canManageDevices, setCanManageDevices] = useState<boolean>(true);
  const [outboxPendingCount, setOutboxPendingCount] = useState<number>(0);
  const [outboxFailedCount, setOutboxFailedCount] = useState<number>(0);
  const [lastNotice, setLastNotice] = useState<CloudSyncNotice | null>(null);
  const [downloadProgress, setDownloadProgress] = useState<
    Record<string, CloudBlobDownloadProgress>
  >({});
  const [pendingEmailSignIn, setPendingEmailSignIn] =
    useState<PendingEmailSignIn | null>(null);
  const [loading, setLoading] = useState<boolean>(true);
  const [refreshingAccount, setRefreshingAccount] = useState<boolean>(false);
  const [refreshingDevices, setRefreshingDevices] = useState<boolean>(false);
  const [syncingNow, setSyncingNow] = useState<boolean>(false);

  const signInRequestGenRef = useRef<number>(0);
  const settingsRevisionRef = useRef<number>(-1);
  const sessionStatusRef = useRef<CloudSessionSnapshot["status"]>(
    INITIAL_SESSION.status,
  );

  const applySessionSnapshot = useCallback((next: CloudSessionSnapshot) => {
    sessionStatusRef.current = next.status;
    setSession(next);
  }, []);

  const applySettingsSnapshot = useCallback(
    (nextSettings: CloudSyncSettings, revision?: number) => {
      if (!shouldApplySettingsRevision(settingsRevisionRef.current, revision)) {
        return;
      }
      if (typeof revision === "number") {
        settingsRevisionRef.current = revision;
      }
      setSettings(nextSettings);
    },
    [],
  );

  const updatePendingEmailSignIn = useCallback(
    (next: PendingEmailSignIn | null) => {
      setPendingEmailSignIn(next);
      void persistPendingEmailSignIn(next);
    },
    [],
  );

  const hydrateStatus = useCallback(async () => {
    const signInGenAtStart = signInRequestGenRef.current;
    try {
      const [sessionRes, statusRes, persistedPending] = await Promise.all([
        chrome.runtime.sendMessage({ type: "CLOUD_GET_SESSION" }) as Promise<
          { session?: CloudSessionSnapshot; error?: string } | undefined
        >,
        chrome.runtime.sendMessage({
          type: "CLOUD_GET_SYNC_STATUS",
        }) as Promise<CloudSyncStatusSnapshot | undefined>,
        readPendingEmailSignIn(),
      ]);
      const nextSession = sessionRes?.session;
      if (nextSession) {
        applySessionSnapshot(nextSession);
      }
      if (
        nextSession &&
        (nextSession.status === "Ready" ||
          nextSession.status === "SignedInNoPlan")
      ) {
        signInRequestGenRef.current += 1;
        updatePendingEmailSignIn(null);
      } else if (signInGenAtStart === signInRequestGenRef.current) {
        setPendingEmailSignIn(persistedPending);
      }
      if (statusRes && typeof statusRes === "object" && "settings" in statusRes) {
        setLinkState(statusRes.linkState ?? "disconnected");
        applySettingsSnapshot(
          statusRes.settings ?? DEFAULT_CLOUD_SYNC_SETTINGS,
          statusRes.settingsRevision,
        );
        setDevices(statusRes.devices ?? []);
        setMaxDevices(statusRes.maxDevices ?? 5);
        setCanManageDevices(statusRes.canManageDevices ?? true);
        setOutboxPendingCount(statusRes.outboxPendingCount ?? 0);
        setOutboxFailedCount(statusRes.outboxFailedCount ?? 0);
        setLastNotice(statusRes.lastNotice ?? null);
      }
    } catch {
      // Ignore in test/stub contexts where background worker is unavailable.
    } finally {
      setLoading(false);
    }
  }, [applySessionSnapshot, applySettingsSnapshot, updatePendingEmailSignIn]);

  useEffect(() => {
    let active = true;
    void hydrateStatus();

    const listener = (message: Record<string, unknown>) => {
      if (!active || !message || typeof message !== "object") return;
      switch (message.type) {
        case "CLOUD_SESSION_CHANGED": {
          const next = message.session as CloudSessionSnapshot | undefined;
          if (next) {
            const prevStatus = sessionStatusRef.current;
            applySessionSnapshot(next);
            if (
              shouldInvalidatePendingSignInOnSessionChange(
                prevStatus,
                next.status,
              )
            ) {
              signInRequestGenRef.current += 1;
              updatePendingEmailSignIn(null);
            }
            if (next.status === "LoggedOut" || next.status === "Revoked") {
              setDevices([]);
              setLinkState("disconnected");
              setLastNotice(null);
              setOutboxPendingCount(0);
              setOutboxFailedCount(0);
            }
          }
          break;
        }
        case "CLOUD_LINK_STATE_CHANGED": {
          const nextLink = message.linkState as CloudLinkState | undefined;
          if (nextLink) setLinkState(nextLink);
          break;
        }
        case "CLOUD_SYNC_SETTINGS_CHANGED": {
          const nextSettings = message.settings as CloudSyncSettings | undefined;
          const revision =
            typeof message.revision === "number" ? message.revision : undefined;
          if (nextSettings) applySettingsSnapshot(nextSettings, revision);
          break;
        }
        case "CLOUD_DEVICES_UPDATED": {
          const nextDevices = message.devices as CloudDevice[] | undefined;
          if (Array.isArray(nextDevices)) setDevices(nextDevices);
          if (typeof message.maxDevices === "number") {
            setMaxDevices(message.maxDevices);
          }
          if (typeof message.canManageDevices === "boolean") {
            setCanManageDevices(message.canManageDevices);
          }
          break;
        }
        case "CLOUD_SYNC_NOTICE": {
          const notice = message.notice as CloudSyncNotice | undefined;
          if (notice) setLastNotice(notice);
          break;
        }
        case "CLOUD_SYNC_NOTICE_CLEARED": {
          setLastNotice(null);
          break;
        }
        case "CLOUD_BLOB_DOWNLOAD_PROGRESS": {
          const progress = message.progress as
            | CloudBlobDownloadProgress
            | undefined;
          if (progress && progress.pasteUuid) {
            const key = blobProgressKey(progress.pasteUuid, progress.blobIdx);
            setDownloadProgress((prev) => ({
              ...prev,
              [key]: progress,
            }));
          }
          break;
        }
      }
    };

    chrome.runtime.onMessage.addListener(listener);
    return () => {
      active = false;
      chrome.runtime.onMessage.removeListener(listener);
    };
  }, [
    applySessionSnapshot,
    applySettingsSnapshot,
    hydrateStatus,
    updatePendingEmailSignIn,
  ]);

  const startEmailCode = useCallback(
    async (email: string): Promise<CloudResult<EmailCodeStartResponse>> => {
      return executeGuardedStartEmailCode(
        email,
        {
          nextGeneration: () => ++signInRequestGenRef.current,
          isCurrent: (gen) => gen === signInRequestGenRef.current,
        },
        (next) => updatePendingEmailSignIn(next),
        (normalized, nextCooldown) => {
          setPendingEmailSignIn((prev) => {
            if (
              !prev ||
              prev.email !== normalized ||
              prev.expiresAtMs <= Date.now()
            ) {
              return prev;
            }
            const updated: PendingEmailSignIn = {
              ...prev,
              cooldownUntilMs: Math.max(prev.cooldownUntilMs, nextCooldown),
            };
            void persistPendingEmailSignIn(updated);
            return updated;
          });
        },
      );
    },
    [updatePendingEmailSignIn],
  );

  const verifyEmailCode = useCallback(
    async (
      email: string,
      challengeId: string,
      code: string,
    ): Promise<CloudResult<CloudSessionSnapshot>> => {
      const gen = ++signInRequestGenRef.current;
      try {
        const res = (await chrome.runtime.sendMessage({
          type: "CLOUD_VERIFY_EMAIL_CODE",
          email,
          challengeId,
          code,
        })) as CloudResult<CloudSessionSnapshot> | undefined;
        if (gen !== signInRequestGenRef.current) {
          return cloudFailed({
            status: null,
            code: CloudFailureCode.STALE_SIGN_IN,
            message: "Sign-in verification superseded or cancelled",
          });
        }
        if (res?.ok) {
          updatePendingEmailSignIn(null);
          applySessionSnapshot(res.value);
          void hydrateStatus();
        }
        return (
          res ??
          cloudFailed({ status: null, message: "Background worker unavailable" })
        );
      } catch (err) {
        return cloudFailed({
          status: null,
          message: err instanceof Error ? err.message : "Network error",
        });
      }
    },
    [applySessionSnapshot, hydrateStatus, updatePendingEmailSignIn],
  );

  const cancelPendingSignIn = useCallback(async () => {
    signInRequestGenRef.current += 1;
    updatePendingEmailSignIn(null);
    await chrome.runtime
      .sendMessage({ type: "CLOUD_CANCEL_SIGN_IN" })
      .catch(() => {});
  }, [updatePendingEmailSignIn]);

  const signOut = useCallback(async (): Promise<
    CloudResult<CloudSessionSnapshot>
  > => {
    const res = await requestCloudSignOut();
    if (res.ok) {
      signInRequestGenRef.current += 1;
      updatePendingEmailSignIn(null);
      applySessionSnapshot(res.value);
      setDevices([]);
      setLinkState("disconnected");
      setLastNotice(null);
      setOutboxPendingCount(0);
      setOutboxFailedCount(0);
      return res;
    }
    await hydrateStatus();
    return res;
  }, [applySessionSnapshot, hydrateStatus, updatePendingEmailSignIn]);

  const dismissRevoked = useCallback(async (): Promise<
    CloudResult<CloudSessionSnapshot>
  > => {
    try {
      const res = (await chrome.runtime.sendMessage({
        type: "CLOUD_DISMISS_REVOKED",
      })) as { session?: CloudSessionSnapshot; error?: string } | undefined;
      if (res && !res.error && res.session) {
        applySessionSnapshot(res.session);
        return cloudOk(res.session);
      }
      await hydrateStatus();
      return cloudFailed({
        status: null,
        message: res?.error ?? "Failed to dismiss notice",
      });
    } catch (err) {
      await hydrateStatus();
      return cloudFailed({
        status: null,
        message: err instanceof Error ? err.message : "Failed to dismiss notice",
      });
    }
  }, [applySessionSnapshot, hydrateStatus]);

  const refreshAccount = useCallback(async (): Promise<
    CloudResult<CloudAccount>
  > => {
    setRefreshingAccount(true);
    try {
      const res = (await chrome.runtime.sendMessage({
        type: "CLOUD_REFRESH_ACCOUNT",
      })) as CloudResult<CloudAccount> | undefined;
      await hydrateStatus();
      return (
        res ??
        cloudFailed({ status: null, message: "Background worker unavailable" })
      );
    } catch (err) {
      return cloudFailed({
        status: null,
        message: err instanceof Error ? err.message : "Network error",
      });
    } finally {
      setRefreshingAccount(false);
    }
  }, [hydrateStatus]);

  const refreshDevices = useCallback(async (): Promise<
    CloudResult<CloudDeviceList>
  > => {
    setRefreshingDevices(true);
    try {
      const res = (await chrome.runtime.sendMessage({
        type: "CLOUD_GET_DEVICES",
      })) as CloudResult<CloudDeviceList> | undefined;
      if (res?.ok) {
        setDevices(res.value.devices);
        setMaxDevices(res.value.maxDevices);
        setCanManageDevices(res.value.canManageDevices);
      }
      return (
        res ??
        cloudFailed({ status: null, message: "Background worker unavailable" })
      );
    } catch (err) {
      return cloudFailed({
        status: null,
        message: err instanceof Error ? err.message : "Network error",
      });
    } finally {
      setRefreshingDevices(false);
    }
  }, []);

  const removeDevice = useCallback(
    async (deviceId: string): Promise<CloudResult<void>> => {
      try {
        const res = (await chrome.runtime.sendMessage({
          type: "CLOUD_REMOVE_DEVICE",
          deviceId,
        })) as CloudResult<void> | undefined;
        if (res?.ok) {
          setDevices((prev) => prev.filter((d) => d.deviceId !== deviceId));
        }
        return (
          res ??
          cloudFailed({ status: null, message: "Background worker unavailable" })
        );
      } catch (err) {
        return cloudFailed({
          status: null,
          message: err instanceof Error ? err.message : "Network error",
        });
      }
    },
    [],
  );

  const updateSettings = useCallback(
    async (
      patch: Partial<CloudSyncSettings>,
    ): Promise<CloudResult<CloudSyncSettings>> => {
      const res = await requestUpdateCloudSettings(patch);
      if (res.ok) {
        applySettingsSnapshot(res.value.settings, res.value.revision);
        return cloudOk(res.value.settings);
      }
      return res;
    },
    [applySettingsSnapshot],
  );

  const syncNow = useCallback(async () => {
    setSyncingNow(true);
    try {
      await chrome.runtime.sendMessage({ type: "CLOUD_SYNC_NOW" });
      await hydrateStatus();
    } catch {
      // Ignore transient error.
    } finally {
      setSyncingNow(false);
    }
  }, [hydrateStatus]);

  const retryFailedOutbox = useCallback(async (): Promise<number> => {
    try {
      const res = (await chrome.runtime.sendMessage({
        type: "CLOUD_RETRY_OUTBOX",
      })) as { retried?: number } | undefined;
      await hydrateStatus();
      return res?.retried ?? 0;
    } catch {
      return 0;
    }
  }, [hydrateStatus]);

  const dismissNotice = useCallback(async () => {
    setLastNotice(null);
    await chrome.runtime
      .sendMessage({ type: "CLOUD_DISMISS_NOTICE" })
      .catch(() => {});
  }, []);

  const downloadCloudBlob = useCallback(
    async (
      pasteUuid: string,
      options?: BlobDownloadOptions,
    ): Promise<BlobDownloadResult> => {
      try {
        const res = (await chrome.runtime.sendMessage({
          type: "CLOUD_DOWNLOAD_BLOB",
          pasteUuid,
          ...(options?.fileName !== undefined
            ? { fileName: options.fileName }
            : {}),
          ...(options?.blobIdx !== undefined
            ? { blobIdx: options.blobIdx }
            : {}),
          ...(options?.triggerBrowserDownload
            ? { triggerBrowserDownload: true }
            : {}),
        })) as BlobDownloadResult | undefined;
        return (
          res ?? {
            ok: false,
            code: "network_error",
            message: "Background worker unavailable",
          }
        );
      } catch (err) {
        return {
          ok: false,
          code: "network_error",
          message: err instanceof Error ? err.message : "Download failed",
        };
      } finally {
        setDownloadProgress((prev) => {
          const next = { ...prev };
          for (const key of Object.keys(next)) {
            if (
              key.startsWith(`${pasteUuid}:`) &&
              (options?.blobIdx === undefined ||
                key === blobProgressKey(pasteUuid, options.blobIdx))
            ) {
              delete next[key];
            }
          }
          return next;
        });
      }
    },
    [],
  );

  const value = useMemo<CloudStateContextValue>(
    () => ({
      session,
      linkState,
      settings,
      devices,
      maxDevices,
      canManageDevices,
      outboxPendingCount,
      outboxFailedCount,
      lastNotice,
      downloadProgress,
      pendingEmailSignIn,
      loading,
      refreshingAccount,
      refreshingDevices,
      syncingNow,
      startEmailCode,
      verifyEmailCode,
      cancelPendingSignIn,
      signOut,
      dismissRevoked,
      refreshAccount,
      refreshDevices,
      removeDevice,
      updateSettings,
      syncNow,
      retryFailedOutbox,
      dismissNotice,
      downloadCloudBlob,
    }),
    [
      session,
      linkState,
      settings,
      devices,
      maxDevices,
      canManageDevices,
      outboxPendingCount,
      outboxFailedCount,
      lastNotice,
      downloadProgress,
      pendingEmailSignIn,
      loading,
      refreshingAccount,
      refreshingDevices,
      syncingNow,
      startEmailCode,
      verifyEmailCode,
      cancelPendingSignIn,
      signOut,
      dismissRevoked,
      refreshAccount,
      refreshDevices,
      removeDevice,
      updateSettings,
      syncNow,
      retryFailedOutbox,
      dismissNotice,
      downloadCloudBlob,
    ],
  );

  return createElement(CloudStateContext.Provider, { value }, children);
}

export function useCloudState(): CloudStateContextValue {
  const ctx = useContext(CloudStateContext);
  if (!ctx) {
    throw new Error("useCloudState must be used within CloudStateProvider");
  }
  return ctx;
}
