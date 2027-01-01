import {
  createContext,
  useContext,
  useState,
  useEffect,
  useCallback,
  useMemo,
  createElement,
  type ReactNode,
} from "react";
import {
  DEFAULT_CLOUD_SYNC_SETTINGS,
  createInitialSessionState,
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
} from "@/shared/cloud";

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
  readonly signOut: () => Promise<CloudSessionSnapshot>;
  readonly dismissRevoked: () => Promise<CloudSessionSnapshot>;
  readonly refreshAccount: () => Promise<CloudResult<CloudAccount>>;
  readonly refreshDevices: () => Promise<CloudResult<CloudDeviceList>>;
  readonly removeDevice: (deviceId: string) => Promise<CloudResult<void>>;
  readonly updateSettings: (
    patch: Partial<CloudSyncSettings>,
  ) => Promise<CloudSyncSettings>;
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
  const [loading, setLoading] = useState<boolean>(true);
  const [refreshingAccount, setRefreshingAccount] = useState<boolean>(false);
  const [refreshingDevices, setRefreshingDevices] = useState<boolean>(false);
  const [syncingNow, setSyncingNow] = useState<boolean>(false);

  const hydrateStatus = useCallback(async () => {
    try {
      const [sessionRes, statusRes] = await Promise.all([
        chrome.runtime.sendMessage({ type: "CLOUD_GET_SESSION" }) as Promise<
          { session?: CloudSessionSnapshot } | undefined
        >,
        chrome.runtime.sendMessage({
          type: "CLOUD_GET_SYNC_STATUS",
        }) as Promise<CloudSyncStatusSnapshot | undefined>,
      ]);
      if (sessionRes?.session) {
        setSession(sessionRes.session);
      }
      if (statusRes && typeof statusRes === "object" && "settings" in statusRes) {
        setLinkState(statusRes.linkState ?? "disconnected");
        setSettings(statusRes.settings ?? DEFAULT_CLOUD_SYNC_SETTINGS);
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
  }, []);

  useEffect(() => {
    let active = true;
    void hydrateStatus();

    const listener = (message: Record<string, unknown>) => {
      if (!active || !message || typeof message !== "object") return;
      switch (message.type) {
        case "CLOUD_SESSION_CHANGED": {
          const next = message.session as CloudSessionSnapshot | undefined;
          if (next) {
            setSession(next);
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
          if (nextSettings) setSettings(nextSettings);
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
  }, [hydrateStatus]);

  const startEmailCode = useCallback(
    async (email: string): Promise<CloudResult<EmailCodeStartResponse>> => {
      try {
        const res = (await chrome.runtime.sendMessage({
          type: "CLOUD_START_EMAIL_CODE",
          email,
        })) as CloudResult<EmailCodeStartResponse> | undefined;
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

  const verifyEmailCode = useCallback(
    async (
      email: string,
      challengeId: string,
      code: string,
    ): Promise<CloudResult<CloudSessionSnapshot>> => {
      try {
        const res = (await chrome.runtime.sendMessage({
          type: "CLOUD_VERIFY_EMAIL_CODE",
          email,
          challengeId,
          code,
        })) as CloudResult<CloudSessionSnapshot> | undefined;
        if (res?.ok) {
          setSession(res.value);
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
    [hydrateStatus],
  );

  const cancelPendingSignIn = useCallback(async () => {
    await chrome.runtime
      .sendMessage({ type: "CLOUD_CANCEL_SIGN_IN" })
      .catch(() => {});
  }, []);

  const signOut = useCallback(async (): Promise<CloudSessionSnapshot> => {
    try {
      const res = (await chrome.runtime.sendMessage({
        type: "CLOUD_SIGN_OUT",
      })) as { session?: CloudSessionSnapshot } | undefined;
      const next = res?.session ?? INITIAL_SESSION;
      setSession(next);
      setDevices([]);
      setLinkState("disconnected");
      setLastNotice(null);
      setOutboxPendingCount(0);
      setOutboxFailedCount(0);
      return next;
    } catch {
      return INITIAL_SESSION;
    }
  }, []);

  const dismissRevoked = useCallback(async (): Promise<CloudSessionSnapshot> => {
    try {
      const res = (await chrome.runtime.sendMessage({
        type: "CLOUD_DISMISS_REVOKED",
      })) as { session?: CloudSessionSnapshot } | undefined;
      const next = res?.session ?? INITIAL_SESSION;
      setSession(next);
      return next;
    } catch {
      return INITIAL_SESSION;
    }
  }, []);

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
    async (patch: Partial<CloudSyncSettings>): Promise<CloudSyncSettings> => {
      try {
        const res = (await chrome.runtime.sendMessage({
          type: "CLOUD_UPDATE_SYNC_SETTINGS",
          settings: patch,
        })) as { settings?: CloudSyncSettings } | undefined;
        if (res?.settings) {
          setSettings(res.settings);
          return res.settings;
        }
      } catch {
        // Ignore transient messaging failure.
      }
      return settings;
    },
    [settings],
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
