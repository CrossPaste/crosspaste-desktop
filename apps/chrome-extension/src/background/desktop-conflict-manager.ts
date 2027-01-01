/**
 * MV3-persistent same-machine desktop conflict & duplicate-upload protection manager.
 *
 * Responsibilities:
 * - Persists ephemeral conflict state (`desktop_conflict_session_v1`,
 *   `desktop_conflict_state_v1`, recent heuristic capture buffers) in `chrome.storage.session`
 *   so Service Worker sleep/eviction never loses state.
 * - Persists explicit user choices (`allowSyncDespiteConflict` and per-account
 *   "another computer" ignored device IDs) in `chrome.storage.local`.
 * - Level 1: processes structured Native Messaging heartbeats & disconnects.
 * - Level 2: detects same-account, same-OS desktop duplicate uploads within a 5s window
 *   (handling both local-first and desktop-first arrival orders) when Native Host is absent.
 * - Drives all three alert surfaces:
 *   1. Extension action Badge (`!`) + localized tooltip (`chrome.action.setTitle`).
 *   2. Throttled Chrome system notifications (`chrome.notifications`, real PNG icon).
 *   3. Side Panel broadcast events (`DESKTOP_CONFLICT_CHANGED` + legacy `DESKTOP_STATUS_CHANGED`).
 */

import {
  hasCloudEntitlement,
  type CloudDevice,
  type CloudItem,
  type CloudItemPayloadV1,
  type CloudSessionSnapshot,
  type CloudSyncSettings,
  DEFAULT_CLOUD_SYNC_SETTINGS,
} from "@/shared/cloud";
import {
  DESKTOP_CONFLICT_NOTIFICATION_ICON_PATH,
  DESKTOP_CONFLICT_NOTIFICATION_ID,
  HEURISTIC_DUPLICATE_WINDOW_MS,
  HEURISTIC_ORIGIN_TIME_TOLERANCE_MS,
  INITIAL_DESKTOP_CONFLICT_STATE,
  computeAccountFingerprint,
  deriveDesktopConflictState,
  normalizeChromeExtensionId,
  toDesktopOsPlatform,
  type DesktopConflictState,
  type DesktopOsPlatform,
  type ExtensionStatusFrame,
  type HeuristicDuplicateMatch,
  type IgnoredHeuristicDevice,
  type NativeHostHeartbeat,
} from "@/shared/conflict/desktop-conflict-types";
import { buildTranslatorFromStorage } from "@/shared/i18n/i18n-core";

export const STORAGE_KEY_DESKTOP_CONFLICT_SESSION = "desktop_conflict_session_v1";
export const STORAGE_KEY_DESKTOP_CONFLICT_STATE = "desktop_conflict_state_v1";
export const STORAGE_KEY_DESKTOP_CONFLICT_PREFS = "desktop_conflict_prefs_v1";
export const STORAGE_KEY_RECENT_LOCAL_CAPTURES = "desktop_conflict_recent_local_v1";
export const STORAGE_KEY_RECENT_REMOTE_CAPTURES = "desktop_conflict_recent_remote_v1";

export const NOTIFICATION_THROTTLE_MS = 30_000;
const RECENT_CAPTURE_RETENTION_MS = 60_000;
const MAX_RECENT_CAPTURES = 20;

const BADGE_COLOR_CRITICAL = "#DC2626";
const BADGE_COLOR_WARNING = "#D97706";
const BADGE_TEXT_COLOR = "#FFFFFF";

export interface PersistedDesktopConflictSession {
  readonly desktopConnected: boolean;
  readonly nativeHost: NativeHostHeartbeat | null;
  readonly heuristicMatch: HeuristicDuplicateMatch | null;
  readonly lastNotifiedEpisodeKey: string | null;
  readonly lastNotifiedAt: number;
  readonly updatedAt: number;
}

export interface PersistedDesktopConflictPrefs {
  readonly allowSyncDespiteConflict: boolean;
  readonly allowSyncConfirmedAt: number | null;
  readonly ignoredHeuristicDevices: Record<string, IgnoredHeuristicDevice[]>;
}

export interface RecentLocalCloudCapture {
  readonly accountId: string;
  readonly hash: string;
  readonly pasteType: number;
  readonly pasteUuid: string;
  readonly capturedAt: number;
}

export interface RecentDesktopRemoteCapture {
  readonly accountId: string;
  readonly originDeviceId: string;
  readonly originDeviceName: string | null;
  readonly platform: DesktopOsPlatform;
  readonly hash: string;
  readonly pasteType: number;
  readonly pasteUuid: string;
  readonly originCreateTime: number;
  readonly examinedAt: number;
}

export interface DesktopConflictManagerOptions {
  readonly getCloudState: () => Promise<{
    session: CloudSessionSnapshot;
    settings: CloudSyncSettings;
  }>;
  readonly listAccountDevices: (accountId: string) => Promise<readonly CloudDevice[]>;
  readonly refreshAccountDevices?: (
    accountId: string,
  ) => Promise<readonly CloudDevice[]>;
  readonly detectHostOs?: () => Promise<DesktopOsPlatform | null>;
  readonly onBroadcast?: (message: unknown) => void;
  readonly onProtectionChanged?: (params: {
    prev: DesktopConflictState;
    next: DesktopConflictState;
  }) => void | Promise<void>;
  readonly onExtensionStatusChanged?: (
    frame: ExtensionStatusFrame,
  ) => void | Promise<void>;
  readonly clockMs?: () => number;
  readonly heuristicWindowMs?: number;
  readonly notificationThrottleMs?: number;
}

function defaultSessionState(): PersistedDesktopConflictSession {
  return {
    desktopConnected: false,
    nativeHost: null,
    heuristicMatch: null,
    lastNotifiedEpisodeKey: null,
    lastNotifiedAt: 0,
    updatedAt: 0,
  };
}

function defaultPrefsState(): PersistedDesktopConflictPrefs {
  return {
    allowSyncDespiteConflict: false,
    allowSyncConfirmedAt: null,
    ignoredHeuristicDevices: {},
  };
}

/** Detects the host PC OS platform (`macos` | `windows` | `linux`) for Chrome. */
export async function detectHostDesktopPlatform(): Promise<DesktopOsPlatform | null> {
  try {
    if (
      typeof chrome !== "undefined" &&
      typeof chrome.runtime?.getPlatformInfo === "function"
    ) {
      const info = await chrome.runtime.getPlatformInfo();
      if (info?.os === "mac") return "macos";
      if (info?.os === "win") return "windows";
      if (info?.os === "linux") return "linux";
      if (info?.os) return null; // cros / android / openbsd / fuchsia
    }
  } catch {
    // Fall through to navigator fallback.
  }

  const nav = globalThis.navigator as
    | (Navigator & { userAgentData?: { platform?: string } })
    | undefined;
  const raw = (
    nav?.userAgentData?.platform ??
    nav?.platform ??
    nav?.userAgent ??
    ""
  ).toLowerCase();
  if (!raw) return null;
  if (raw.includes("cros") || raw.includes("android")) return null;
  if (raw.includes("mac")) return "macos";
  if (raw.includes("win")) return "windows";
  if (raw.includes("linux")) return "linux";
  return null;
}

function isCloudSessionSignedIn(session: CloudSessionSnapshot): boolean {
  return (
    (session.status === "Ready" || session.status === "SignedInNoPlan") &&
    session.accountId !== null &&
    session.accountId.trim().length > 0
  );
}

function isCloudSyncEffectivelyEnabled(
  session: CloudSessionSnapshot,
  settings: CloudSyncSettings,
): boolean {
  return (
    session.status === "Ready" &&
    session.accountId !== null &&
    session.accountId.trim().length > 0 &&
    hasCloudEntitlement(session.entitlement.plan) &&
    settings.enableCloudSync
  );
}

function conflictEpisodeKey(state: DesktopConflictState): string | null {
  switch (state.kind) {
    case "desktop_cloud_duplicate_risk":
      return "native:cloud_duplicate_risk";
    case "desktop_running_local":
      return "native:local";
    case "heuristic_duplicate_detected":
      return state.heuristicMatch
        ? `heuristic:${state.heuristicMatch.originDeviceId}`
        : "heuristic:unknown";
    case "none":
      return null;
  }
}

function parseSessionRecord(raw: unknown): PersistedDesktopConflictSession {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
    return defaultSessionState();
  }
  const obj = raw as Partial<PersistedDesktopConflictSession>;
  return {
    desktopConnected: Boolean(obj.desktopConnected),
    nativeHost:
      obj.nativeHost &&
      typeof obj.nativeHost === "object" &&
      obj.nativeHost.status === "running"
        ? {
            status: "running",
            cloudSignedIn:
              typeof obj.nativeHost.cloudSignedIn === "boolean"
                ? obj.nativeHost.cloudSignedIn
                : null,
            cloudSyncEnabled:
              typeof obj.nativeHost.cloudSyncEnabled === "boolean"
                ? obj.nativeHost.cloudSyncEnabled
                : null,
            accountFingerprint:
              typeof obj.nativeHost.accountFingerprint === "string"
                ? obj.nativeHost.accountFingerprint
                : null,
            receivedAt:
              typeof obj.nativeHost.receivedAt === "number"
                ? obj.nativeHost.receivedAt
                : 0,
          }
        : null,
    heuristicMatch:
      obj.heuristicMatch &&
      typeof obj.heuristicMatch === "object" &&
      typeof obj.heuristicMatch.accountId === "string" &&
      typeof obj.heuristicMatch.originDeviceId === "string" &&
      typeof obj.heuristicMatch.hash === "string" &&
      typeof obj.heuristicMatch.pasteType === "number"
        ? {
            accountId: obj.heuristicMatch.accountId,
            originDeviceId: obj.heuristicMatch.originDeviceId,
            originDeviceName:
              typeof obj.heuristicMatch.originDeviceName === "string"
                ? obj.heuristicMatch.originDeviceName
                : null,
            platform:
              toDesktopOsPlatform(obj.heuristicMatch.platform) ?? "macos",
            hash: obj.heuristicMatch.hash,
            pasteType: obj.heuristicMatch.pasteType,
            detectedAt:
              typeof obj.heuristicMatch.detectedAt === "number"
                ? obj.heuristicMatch.detectedAt
                : 0,
          }
        : null,
    lastNotifiedEpisodeKey:
      typeof obj.lastNotifiedEpisodeKey === "string"
        ? obj.lastNotifiedEpisodeKey
        : null,
    lastNotifiedAt:
      typeof obj.lastNotifiedAt === "number" ? obj.lastNotifiedAt : 0,
    updatedAt: typeof obj.updatedAt === "number" ? obj.updatedAt : 0,
  };
}

function parsePrefsRecord(raw: unknown): PersistedDesktopConflictPrefs {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
    return defaultPrefsState();
  }
  const obj = raw as Partial<PersistedDesktopConflictPrefs>;
  const ignoredMap: Record<string, IgnoredHeuristicDevice[]> = {};
  if (
    obj.ignoredHeuristicDevices &&
    typeof obj.ignoredHeuristicDevices === "object" &&
    !Array.isArray(obj.ignoredHeuristicDevices)
  ) {
    for (const [accountId, entries] of Object.entries(
      obj.ignoredHeuristicDevices,
    )) {
      if (!Array.isArray(entries)) continue;
      const valid: IgnoredHeuristicDevice[] = [];
      for (const entry of entries) {
        if (
          entry &&
          typeof entry === "object" &&
          typeof entry.deviceId === "string" &&
          entry.deviceId.trim().length > 0
        ) {
          valid.push({
            deviceId: entry.deviceId.trim(),
            deviceName:
              typeof entry.deviceName === "string" ? entry.deviceName : null,
            platform: toDesktopOsPlatform(entry.platform) ?? "macos",
            ignoredAt:
              typeof entry.ignoredAt === "number" ? entry.ignoredAt : 0,
          });
        }
      }
      if (valid.length > 0) {
        ignoredMap[accountId] = valid;
      }
    }
  }
  return {
    allowSyncDespiteConflict: Boolean(obj.allowSyncDespiteConflict),
    allowSyncConfirmedAt:
      typeof obj.allowSyncConfirmedAt === "number"
        ? obj.allowSyncConfirmedAt
        : null,
    ignoredHeuristicDevices: ignoredMap,
  };
}

function conflictStatesEqual(
  a: DesktopConflictState,
  b: DesktopConflictState,
): boolean {
  return (
    a.kind === b.kind &&
    a.desktopConnected === b.desktopConnected &&
    a.desktopCloudSignedIn === b.desktopCloudSignedIn &&
    a.desktopCloudSyncEnabled === b.desktopCloudSyncEnabled &&
    a.desktopAccountFingerprint === b.desktopAccountFingerprint &&
    a.extensionCloudSignedIn === b.extensionCloudSignedIn &&
    a.extensionCloudSyncEnabled === b.extensionCloudSyncEnabled &&
    a.accountMatch === b.accountMatch &&
    a.allowSyncDespiteConflict === b.allowSyncDespiteConflict &&
    a.capturePaused === b.capturePaused &&
    a.uploadPaused === b.uploadPaused &&
    (a.heuristicMatch?.originDeviceId ?? null) ===
      (b.heuristicMatch?.originDeviceId ?? null) &&
    (a.heuristicMatch?.hash ?? null) === (b.heuristicMatch?.hash ?? null) &&
    a.ignoredHeuristicDevices.length === b.ignoredHeuristicDevices.length &&
    a.ignoredHeuristicDevices.every(
      (item, idx) => item.deviceId === b.ignoredHeuristicDevices[idx]?.deviceId,
    )
  );
}

interface CommitOutcome {
  readonly state: DesktopConflictState;
  readonly prevState: DesktopConflictState;
  readonly stateChanged: boolean;
  readonly protectionChanged: boolean;
}

interface PendingRemoteLookup {
  readonly accountId: string;
  readonly hash: string;
  readonly pasteType: number;
  readonly pasteUuid: string;
  readonly examinedAt: number;
  readonly originCreateTime: number;
  readonly generation: number;
  readonly settled: Promise<void>;
}

export class DesktopConflictManager {
  private readonly getCloudState: DesktopConflictManagerOptions["getCloudState"];
  private readonly listAccountDevices: DesktopConflictManagerOptions["listAccountDevices"];
  private readonly refreshAccountDevices?: DesktopConflictManagerOptions["refreshAccountDevices"];
  private readonly detectHostOs: () => Promise<DesktopOsPlatform | null>;
  private readonly onBroadcast?: (message: unknown) => void;
  private readonly onProtectionChanged?: DesktopConflictManagerOptions["onProtectionChanged"];
  private readonly onExtensionStatusChanged?: DesktopConflictManagerOptions["onExtensionStatusChanged"];
  private readonly clockMs: () => number;
  private readonly heuristicWindowMs: number;
  private readonly notificationThrottleMs: number;

  private queue: Promise<void> = Promise.resolve();
  private sideEffectQueue: Promise<void> = Promise.resolve();
  private hydrated = false;
  private currentState: DesktopConflictState = INITIAL_DESKTOP_CONFLICT_STATE;
  private cachedHostOs: DesktopOsPlatform | null | undefined = undefined;
  private lastDeviceRefreshAt: number | null = null;
  private inFlightDeviceRefreshes = new Map<string, Promise<readonly CloudDevice[]>>();
  private heuristicGeneration = 0;
  private lastActiveAccountId: string | null = null;
  private pendingRemoteLookups = new Set<PendingRemoteLookup>();

  constructor(options: DesktopConflictManagerOptions) {
    this.getCloudState = options.getCloudState;
    this.listAccountDevices = options.listAccountDevices;
    this.refreshAccountDevices = options.refreshAccountDevices;
    this.detectHostOs = options.detectHostOs ?? detectHostDesktopPlatform;
    this.onBroadcast = options.onBroadcast;
    this.onProtectionChanged = options.onProtectionChanged;
    this.onExtensionStatusChanged = options.onExtensionStatusChanged;
    this.clockMs = options.clockMs ?? Date.now;
    this.heuristicWindowMs =
      options.heuristicWindowMs ?? HEURISTIC_DUPLICATE_WINDOW_MS;
    this.notificationThrottleMs =
      options.notificationThrottleMs ?? NOTIFICATION_THROTTLE_MS;
  }

  private runSerialized<T>(fn: () => Promise<T>): Promise<T> {
    const next = this.queue.then(fn, fn);
    this.queue = next.then(
      () => undefined,
      () => undefined,
    );
    return next;
  }

  /**
   * Executes post-commit protection callbacks and UI broadcasts OUTSIDE `this.queue`
   * so callbacks (e.g. priming OS clipboard signature under `withClipboardLock`) can
   * never invert lock order or deadlock `DesktopConflictManager` state transitions.
   */
  private runPostCommitSideEffects(outcome: CommitOutcome | null): Promise<void> {
    if (!outcome || (!outcome.protectionChanged && !outcome.stateChanged)) {
      return Promise.resolve();
    }
    const next = this.sideEffectQueue.then(
      () => this.executePostCommitSideEffects(outcome),
      () => this.executePostCommitSideEffects(outcome),
    );
    this.sideEffectQueue = next.then(
      () => undefined,
      () => undefined,
    );
    return next;
  }

  private async executePostCommitSideEffects(
    outcome: CommitOutcome,
  ): Promise<void> {
    if (this.onProtectionChanged && outcome.protectionChanged) {
      await Promise.resolve(
        this.onProtectionChanged({
          prev: outcome.prevState,
          next: outcome.state,
        }),
      ).catch((err) => {
        console.warn("[DesktopConflict] onProtectionChanged error:", err);
      });
    }

    if (outcome.stateChanged) {
      this.onBroadcast?.({
        type: "DESKTOP_CONFLICT_CHANGED",
        conflictState: outcome.state,
      });
      if (outcome.prevState.desktopConnected !== outcome.state.desktopConnected) {
        this.onBroadcast?.({
          type: "DESKTOP_STATUS_CHANGED",
          connected: outcome.state.desktopConnected,
        });
      }
    }
  }

  /**
   * Hydrates persisted state from `chrome.storage.session` + `chrome.storage.local`
   * after Service Worker startup / wakeup and refreshes action badge indicators.
   */
  async hydrate(): Promise<DesktopConflictState> {
    return this.runSerialized(async () => {
      const [sessionRec, prefs, cloud] = await Promise.all([
        this.loadSessionRecord(),
        this.loadPrefsRecord(),
        this.safeGetCloudState(),
      ]);
      const derived = this.computeDerived(sessionRec, prefs, cloud);
      this.currentState = derived;
      this.hydrated = true;
      await this.saveDerivedState(derived);
      await this.applyBadgeAndTitle(derived);
      return derived;
    });
  }

  async getState(): Promise<DesktopConflictState> {
    if (!this.hydrated) {
      return this.hydrate();
    }
    return this.runSerialized(async () => {
      const [sessionRec, prefs, cloud] = await Promise.all([
        this.loadSessionRecord(),
        this.loadPrefsRecord(),
        this.safeGetCloudState(),
      ]);
      const derived = this.computeDerived(sessionRec, prefs, cloud);
      this.currentState = derived;
      await this.saveDerivedState(derived);
      return derived;
    });
  }

  async isCapturePaused(): Promise<boolean> {
    if (!this.hydrated) {
      const state = await this.hydrate();
      return state.capturePaused;
    }
    return this.currentState.capturePaused;
  }

  async isUploadPaused(): Promise<boolean> {
    if (!this.hydrated) {
      const state = await this.hydrate();
      return state.uploadPaused;
    }
    return this.currentState.uploadPaused;
  }

  /** Builds the outbound `ExtensionStatusFrame` reflecting current extension cloud sync state. */
  async buildExtensionStatusFrame(): Promise<ExtensionStatusFrame> {
    const { session, settings } = await this.safeGetCloudState();
    const cloudSignedIn = isCloudSessionSignedIn(session);
    const cloudSyncEnabled = isCloudSyncEffectivelyEnabled(session, settings);
    const accountFingerprint = cloudSignedIn
      ? computeAccountFingerprint(session.accountId)
      : null;
    const extensionId =
      typeof chrome !== "undefined"
        ? normalizeChromeExtensionId(chrome.runtime?.id)
        : undefined;

    return {
      type: "extension_status",
      cloudSyncEnabled,
      cloudSignedIn,
      accountFingerprint,
      ...(extensionId ? { extensionId } : {}),
    };
  }

  /** Level 1: Native Messaging bridge pushed a `"running"` heartbeat. */
  async onNativeHostHeartbeat(
    heartbeat: NativeHostHeartbeat,
  ): Promise<DesktopConflictState> {
    const outcome = await this.runSerialized(async () => {
      // Invalidate any in-flight Level-2 heuristic device lookups and clear stale
      // heuristic capture caches whenever Level-1 native desktop takes over.
      this.heuristicGeneration += 1;
      await this.clearRecentCaptureCaches();

      const [sessionRec, prefs, cloud] = await Promise.all([
        this.loadSessionRecord(),
        this.loadPrefsRecord(),
        this.safeGetCloudState(),
      ]);
      const nextSession: PersistedDesktopConflictSession = {
        ...sessionRec,
        desktopConnected: true,
        nativeHost: heartbeat,
        // Level 1 supersedes any earlier Level 2 heuristic guess.
        heuristicMatch: null,
        updatedAt: this.clockMs(),
      };
      return this.commitTransition(sessionRec, nextSession, prefs, cloud, {
        allowNotification: true,
      });
    });
    await this.runPostCommitSideEffects(outcome);
    return outcome.state;
  }

  /** Level 1: Native Messaging bridge disconnected (desktop exited or host unavailable). */
  async onNativeHostDisconnected(): Promise<DesktopConflictState> {
    const outcome = await this.runSerialized(async () => {
      this.heuristicGeneration += 1;
      const [sessionRec, prefs, cloud] = await Promise.all([
        this.loadSessionRecord(),
        this.loadPrefsRecord(),
        this.safeGetCloudState(),
      ]);
      const nextSession: PersistedDesktopConflictSession = {
        ...sessionRec,
        desktopConnected: false,
        nativeHost: null,
        // Clear episode memory when desktop cleanly disconnects so the next
        // desktop launch notifies again.
        lastNotifiedEpisodeKey: sessionRec.heuristicMatch
          ? sessionRec.lastNotifiedEpisodeKey
          : null,
        updatedAt: this.clockMs(),
      };
      return this.commitTransition(sessionRec, nextSession, prefs, cloud, {
        allowNotification: false,
      });
    });
    await this.runPostCommitSideEffects(outcome);
    return outcome.state;
  }

  /**
   * Re-evaluates conflict state and outbound native host status whenever CloudSession
   * or CloudSyncSettings changes (sign-in, sign-out, account switch, plan upgrade, toggle).
   */
  async onCloudStateChanged(cloud?: {
    session: CloudSessionSnapshot;
    settings: CloudSyncSettings;
  }): Promise<DesktopConflictState> {
    const outcome = await this.runSerialized(async () => {
      const [sessionRec, prefs, resolvedCloud] = await Promise.all([
        this.loadSessionRecord(),
        this.loadPrefsRecord(),
        cloud ? Promise.resolve(cloud) : this.safeGetCloudState(),
      ]);

      const activeAccountId = isCloudSessionSignedIn(resolvedCloud.session)
        ? resolvedCloud.session.accountId
        : null;

      if (activeAccountId !== this.lastActiveAccountId) {
        this.heuristicGeneration += 1;
        this.lastActiveAccountId = activeAccountId;
      }

      let nextHeuristic = sessionRec.heuristicMatch;
      if (
        nextHeuristic &&
        (!activeAccountId ||
          nextHeuristic.accountId !== activeAccountId ||
          !isCloudSyncEffectivelyEnabled(
            resolvedCloud.session,
            resolvedCloud.settings,
          ))
      ) {
        nextHeuristic = null;
      }

      // Prune recent capture caches if user signed out or switched accounts.
      if (!activeAccountId) {
        await this.clearRecentCaptureCaches();
      } else {
        await this.pruneCaptureCachesForAccount(activeAccountId);
      }

      const nextSession: PersistedDesktopConflictSession = {
        ...sessionRec,
        heuristicMatch: nextHeuristic,
        ...(nextHeuristic === null && !sessionRec.desktopConnected
          ? { lastNotifiedEpisodeKey: null }
          : {}),
        updatedAt: this.clockMs(),
      };

      return this.commitTransition(
        sessionRec,
        nextSession,
        prefs,
        resolvedCloud,
        { allowNotification: true },
      );
    });

    await this.runPostCommitSideEffects(outcome);
    if (outcome.state.desktopConnected && this.onExtensionStatusChanged) {
      const frame = await this.buildExtensionStatusFrame();
      await Promise.resolve(this.onExtensionStatusChanged(frame)).catch(() => {});
    }
    return outcome.state;
  }

  /**
   * Level 2 (Order B + recording for Order A): called when `pollClipboard()` captures
   * a local paste. Records the capture timestamp BEFORE entering the serialized queue
   * so slow remote device lookups never skew the 5-second detection window.
   */
  async onLocalPasteCaptured(params: {
    accountId: string;
    hash: string;
    pasteType: number;
    pasteUuid: string;
    capturedAt?: number;
  }): Promise<DesktopConflictState> {
    const capturedAt = params.capturedAt ?? this.clockMs();
    const outcome = await this.runSerialized(async (): Promise<CommitOutcome | null> => {
      const [sessionRec, prefs, cloud] = await Promise.all([
        this.loadSessionRecord(),
        this.loadPrefsRecord(),
        this.safeGetCloudState(),
      ]);

      const now = this.clockMs();
      const accountId = params.accountId.trim();
      const hash = params.hash.trim();
      if (
        !accountId ||
        !hash ||
        !isCloudSyncEffectivelyEnabled(cloud.session, cloud.settings) ||
        cloud.session.accountId !== accountId
      ) {
        return null;
      }

      const locals = await this.loadRecentLocalCaptures(now);
      const nextLocals = [
        ...locals.filter((c) => c.pasteUuid !== params.pasteUuid),
        {
          accountId,
          hash,
          pasteType: params.pasteType,
          pasteUuid: params.pasteUuid,
          capturedAt,
        },
      ].slice(-MAX_RECENT_CAPTURES);
      await this.saveRecentLocalCaptures(nextLocals);

      if (sessionRec.desktopConnected) {
        return null;
      }

      const hostOs = await this.getHostOsPlatform();
      if (!hostOs) {
        return null;
      }

      const ignoredSet = new Set(
        (prefs.ignoredHeuristicDevices[accountId] ?? []).map((d) => d.deviceId),
      );
      const remotes = await this.loadRecentRemoteCaptures(now);
      const matchedRemote = [...remotes]
        .reverse()
        .find(
          (r) =>
            r.accountId === accountId &&
            r.platform === hostOs &&
            !ignoredSet.has(r.originDeviceId) &&
            r.hash === hash &&
            r.pasteType === params.pasteType &&
            r.pasteUuid !== params.pasteUuid &&
            Math.abs(capturedAt - r.examinedAt) <= this.heuristicWindowMs &&
            (r.originCreateTime <= 0 ||
              Math.abs(r.originCreateTime - capturedAt) <=
                HEURISTIC_ORIGIN_TIME_TOLERANCE_MS),
        );

      if (!matchedRemote) {
        return null;
      }

      const nextSession: PersistedDesktopConflictSession = {
        ...sessionRec,
        heuristicMatch: {
          accountId,
          originDeviceId: matchedRemote.originDeviceId,
          originDeviceName: matchedRemote.originDeviceName,
          platform: matchedRemote.platform,
          hash,
          pasteType: params.pasteType,
          detectedAt: now,
        },
        updatedAt: now,
      };
      return this.commitTransition(sessionRec, nextSession, prefs, cloud, {
        allowNotification: true,
      });
    });

    await this.runPostCommitSideEffects(outcome);
    return outcome ? outcome.state : this.currentState;
  }

  /**
   * Returns promises for any in-flight unknown-device remote lookups whose
   * `(accountId, hash, pasteType)` and 5-second window match `params`.
   */
  private collectMatchingPendingLookups(params: {
    accountId: string;
    hash: string;
    pasteType: number;
    pasteUuid: string;
    capturedAt: number;
  }): Promise<void>[] {
    const accountId = params.accountId.trim();
    const hash = params.hash.trim();
    if (!accountId || !hash) return [];

    const matches: Promise<void>[] = [];
    for (const entry of this.pendingRemoteLookups) {
      if (
        entry.generation === this.heuristicGeneration &&
        entry.accountId === accountId &&
        entry.hash === hash &&
        entry.pasteType === params.pasteType &&
        entry.pasteUuid !== params.pasteUuid &&
        Math.abs(params.capturedAt - entry.examinedAt) <=
          this.heuristicWindowMs &&
        (entry.originCreateTime <= 0 ||
          Math.abs(entry.originCreateTime - params.capturedAt) <=
            HEURISTIC_ORIGIN_TIME_TOLERANCE_MS)
      ) {
        matches.push(entry.settled);
      }
    }
    return matches;
  }

  /**
   * Returns `true` when at least one in-flight remote device lookup matches
   * this local capture's `(accountId, hash, pasteType)` within the heuristic window.
   */
  hasMatchingPendingRemoteLookup(params: {
    accountId: string;
    hash: string;
    pasteType: number;
    pasteUuid: string;
    capturedAt: number;
  }): boolean {
    return this.collectMatchingPendingLookups(params).length > 0;
  }

  /**
   * Awaits ONLY in-flight remote device lookups matching this exact local capture
   * so matching uploads wait for heuristic classification without delaying unrelated items.
   */
  async waitForMatchingPendingRemoteLookups(params: {
    accountId: string;
    hash: string;
    pasteType: number;
    pasteUuid: string;
    capturedAt: number;
  }): Promise<void> {
    const matches = this.collectMatchingPendingLookups(params);
    if (matches.length > 0) {
      await Promise.all(matches);
    }
  }

  /**
   * Level 2 (Order A + recording for Order B): invoked by `CloudListener.onRemoteItemExamined`
   * after decrypting a remote cloud item. Captures `examinedAt` and `heuristicGeneration`
   * upfront, tracks the pending candidate synchronously while resolving unknown devices
   * OUTSIDE `this.queue`, and discards stale results if Level-1 takeover/disconnect occurred.
   */
  async onRemoteItemExamined(params: {
    accountId: string;
    selfDeviceId: string;
    item: CloudItem;
    payload: CloudItemPayloadV1;
    examinedAt?: number;
  }): Promise<DesktopConflictState> {
    const examinedAt = params.examinedAt ?? this.clockMs();
    const expectedGeneration = this.heuristicGeneration;
    const accountId = params.accountId.trim();
    const originDeviceId = params.item.originDeviceId.trim();
    const hash = params.payload.hash.trim();

    if (
      !accountId ||
      !originDeviceId ||
      !hash ||
      originDeviceId === params.selfDeviceId
    ) {
      return this.currentState;
    }

    let resolvePending!: () => void;
    const settled = new Promise<void>((resolve) => {
      resolvePending = resolve;
    });
    const pendingEntry: PendingRemoteLookup = {
      accountId,
      hash,
      pasteType: params.payload.pasteType,
      pasteUuid: params.payload.pasteUuid,
      examinedAt,
      originCreateTime: params.payload.originCreateTime,
      generation: expectedGeneration,
      settled,
    };
    this.pendingRemoteLookups.add(pendingEntry);

    try {
      const hostOs = await this.getHostOsPlatform();
      if (!hostOs || this.heuristicGeneration !== expectedGeneration) {
        return this.currentState;
      }

      // Fast pre-flight check outside the serialized queue: avoid network traffic when
      // desktop is connected, cloud sync is off, or this origin device is already ignored.
      const [preSession, prePrefs, preCloud] = await Promise.all([
        this.loadSessionRecord(),
        this.loadPrefsRecord(),
        this.safeGetCloudState(),
      ]);
      if (
        this.heuristicGeneration !== expectedGeneration ||
        preSession.desktopConnected ||
        !isCloudSyncEffectivelyEnabled(preCloud.session, preCloud.settings) ||
        preCloud.session.accountId !== accountId
      ) {
        return this.currentState;
      }
      if (
        (prePrefs.ignoredHeuristicDevices[accountId] ?? []).some(
          (d) => d.deviceId === originDeviceId,
        )
      ) {
        return this.currentState;
      }

      // Resolve origin device metadata OUTSIDE `this.queue` so slow /v1/devices refreshes
      // never block `onLocalPasteCaptured` or `getState`.
      let device = await this.findDeviceById(accountId, originDeviceId);
      if (!device && this.refreshAccountDevices) {
        const preLocals = await this.loadRecentLocalCaptures(this.clockMs());
        const hasCandidateLocal = preLocals.some(
          (c) =>
            c.accountId === accountId &&
            c.hash === hash &&
            c.pasteType === params.payload.pasteType &&
            c.pasteUuid !== params.payload.pasteUuid &&
            Math.abs(examinedAt - c.capturedAt) <= this.heuristicWindowMs,
        );
        if (
          hasCandidateLocal ||
          this.lastDeviceRefreshAt === null ||
          this.clockMs() - this.lastDeviceRefreshAt >= 30_000
        ) {
          const refreshed = await this.refreshDevicesCoalesced(accountId);
          device = refreshed.find((d) => d.deviceId === originDeviceId) ?? null;
        }
      }

      const devicePlatform = toDesktopOsPlatform(device?.platform);
      if (
        this.heuristicGeneration !== expectedGeneration ||
        !device ||
        devicePlatform !== hostOs
      ) {
        return this.currentState;
      }

      const resolvedDeviceName = device.name || null;
      const outcome = await this.runSerialized(async (): Promise<CommitOutcome | null> => {
        if (this.heuristicGeneration !== expectedGeneration) {
          return null;
        }
        // Re-validate live session/account/preferences/connection inside the critical section.
        const [sessionRec, prefs, cloud] = await Promise.all([
          this.loadSessionRecord(),
          this.loadPrefsRecord(),
          this.safeGetCloudState(),
        ]);

        const now = this.clockMs();
        if (
          this.heuristicGeneration !== expectedGeneration ||
          sessionRec.desktopConnected ||
          !isCloudSyncEffectivelyEnabled(cloud.session, cloud.settings) ||
          cloud.session.accountId !== accountId
        ) {
          return null;
        }

        const ignoredSet = new Set(
          (prefs.ignoredHeuristicDevices[accountId] ?? []).map((d) => d.deviceId),
        );
        if (ignoredSet.has(originDeviceId)) {
          return null;
        }

        // Record for Order B using original `examinedAt` (in case local poll arrives slightly later).
        const remotes = await this.loadRecentRemoteCaptures(now);
        const nextRemotes = [
          ...remotes.filter((r) => r.pasteUuid !== params.payload.pasteUuid),
          {
            accountId,
            originDeviceId,
            originDeviceName: resolvedDeviceName,
            platform: devicePlatform,
            hash,
            pasteType: params.payload.pasteType,
            pasteUuid: params.payload.pasteUuid,
            originCreateTime: params.payload.originCreateTime,
            examinedAt,
          },
        ].slice(-MAX_RECENT_CAPTURES);
        await this.saveRecentRemoteCaptures(nextRemotes);

        const locals = await this.loadRecentLocalCaptures(now);
        const matchedLocal = [...locals]
          .reverse()
          .find(
            (c) =>
              c.accountId === accountId &&
              c.hash === hash &&
              c.pasteType === params.payload.pasteType &&
              c.pasteUuid !== params.payload.pasteUuid &&
              Math.abs(examinedAt - c.capturedAt) <= this.heuristicWindowMs &&
              (params.payload.originCreateTime <= 0 ||
                Math.abs(params.payload.originCreateTime - c.capturedAt) <=
                  HEURISTIC_ORIGIN_TIME_TOLERANCE_MS),
          );

        if (!matchedLocal) {
          return null;
        }

        const nextSession: PersistedDesktopConflictSession = {
          ...sessionRec,
          heuristicMatch: {
            accountId,
            originDeviceId,
            originDeviceName: resolvedDeviceName,
            platform: devicePlatform,
            hash,
            pasteType: params.payload.pasteType,
            detectedAt: now,
          },
          updatedAt: now,
        };
        return this.commitTransition(sessionRec, nextSession, prefs, cloud, {
          allowNotification: true,
        });
      });

      await this.runPostCommitSideEffects(outcome);
      return outcome ? outcome.state : this.currentState;
    } finally {
      this.pendingRemoteLookups.delete(pendingEntry);
      resolvePending();
    }
  }

  /** Updates the explicit user override ("still continue syncing in extension"). */
  async setAllowSyncDespiteConflict(
    allow: boolean,
  ): Promise<DesktopConflictState> {
    const outcome = await this.runSerialized(async () => {
      const [sessionRec, prefs, cloud] = await Promise.all([
        this.loadSessionRecord(),
        this.loadPrefsRecord(),
        this.safeGetCloudState(),
      ]);
      const now = this.clockMs();
      const nextPrefs: PersistedDesktopConflictPrefs = {
        ...prefs,
        allowSyncDespiteConflict: allow,
        allowSyncConfirmedAt: allow ? now : null,
      };
      await this.savePrefsRecord(nextPrefs);
      // Clear any stale OS notification whose copy reflected the previous pause state.
      await this.clearNotification();
      const nextSession: PersistedDesktopConflictSession = {
        ...sessionRec,
        updatedAt: now,
      };
      return this.commitTransition(sessionRec, nextSession, nextPrefs, cloud, {
        allowNotification: false,
      });
    });
    await this.runPostCommitSideEffects(outcome);
    return outcome.state;
  }

  /**
   * Whitelists `deviceId` as "another computer running the same OS" for the active
   * cloud account and clears any heuristic conflict triggered by that device.
   */
  async ignoreHeuristicDevice(
    deviceId: string,
    metadata?: { deviceName?: string | null; platform?: DesktopOsPlatform },
  ): Promise<DesktopConflictState> {
    const outcome = await this.runSerialized(async (): Promise<CommitOutcome | null> => {
      const trimmedId = deviceId.trim();
      const [sessionRec, prefs, cloud] = await Promise.all([
        this.loadSessionRecord(),
        this.loadPrefsRecord(),
        this.safeGetCloudState(),
      ]);
      const accountId =
        sessionRec.heuristicMatch?.accountId ?? cloud.session.accountId;
      if (!trimmedId || !accountId) {
        return null;
      }

      const now = this.clockMs();
      const existing = prefs.ignoredHeuristicDevices[accountId] ?? [];
      const alreadyIgnored = existing.some((d) => d.deviceId === trimmedId);
      const matched =
        sessionRec.heuristicMatch?.originDeviceId === trimmedId
          ? sessionRec.heuristicMatch
          : null;
      const hostOs = (await this.getHostOsPlatform()) ?? "macos";

      const nextList: IgnoredHeuristicDevice[] = alreadyIgnored
        ? existing
        : [
            ...existing,
            {
              deviceId: trimmedId,
              deviceName:
                metadata?.deviceName ?? matched?.originDeviceName ?? null,
              platform: metadata?.platform ?? matched?.platform ?? hostOs,
              ignoredAt: now,
            },
          ];

      const nextPrefs: PersistedDesktopConflictPrefs = {
        ...prefs,
        ignoredHeuristicDevices: {
          ...prefs.ignoredHeuristicDevices,
          [accountId]: nextList,
        },
      };
      await this.savePrefsRecord(nextPrefs);

      const clearedHeuristic =
        sessionRec.heuristicMatch?.originDeviceId === trimmedId
          ? null
          : sessionRec.heuristicMatch;
      const nextSession: PersistedDesktopConflictSession = {
        ...sessionRec,
        heuristicMatch: clearedHeuristic,
        ...(clearedHeuristic === null && !sessionRec.desktopConnected
          ? { lastNotifiedEpisodeKey: null }
          : {}),
        updatedAt: now,
      };
      return this.commitTransition(sessionRec, nextSession, nextPrefs, cloud, {
        allowNotification: false,
      });
    });
    await this.runPostCommitSideEffects(outcome);
    return outcome ? outcome.state : this.currentState;
  }

  /** Removes a previously ignored device from the active account's whitelist. */
  async unignoreHeuristicDevice(deviceId: string): Promise<DesktopConflictState> {
    const outcome = await this.runSerialized(async (): Promise<CommitOutcome | null> => {
      const trimmedId = deviceId.trim();
      const [sessionRec, prefs, cloud] = await Promise.all([
        this.loadSessionRecord(),
        this.loadPrefsRecord(),
        this.safeGetCloudState(),
      ]);
      const accountId = cloud.session.accountId;
      if (!trimmedId || !accountId) {
        return null;
      }
      const existing = prefs.ignoredHeuristicDevices[accountId] ?? [];
      const filtered = existing.filter((d) => d.deviceId !== trimmedId);
      const nextIgnored = { ...prefs.ignoredHeuristicDevices };
      if (filtered.length > 0) {
        nextIgnored[accountId] = filtered;
      } else {
        delete nextIgnored[accountId];
      }
      const nextPrefs: PersistedDesktopConflictPrefs = {
        ...prefs,
        ignoredHeuristicDevices: nextIgnored,
      };
      await this.savePrefsRecord(nextPrefs);
      const nextSession: PersistedDesktopConflictSession = {
        ...sessionRec,
        updatedAt: this.clockMs(),
      };
      return this.commitTransition(sessionRec, nextSession, nextPrefs, cloud, {
        allowNotification: false,
      });
    });
    await this.runPostCommitSideEffects(outcome);
    return outcome ? outcome.state : this.currentState;
  }

  /**
   * Clears an active heuristic duplicate alert (e.g. after the user closes a portable
   * desktop app) so the extension resumes normal sync and will re-alert only if another
   * duplicate occurs.
   */
  async dismissHeuristicConflict(): Promise<DesktopConflictState> {
    const outcome = await this.runSerialized(async () => {
      this.heuristicGeneration += 1;
      const [sessionRec, prefs, cloud] = await Promise.all([
        this.loadSessionRecord(),
        this.loadPrefsRecord(),
        this.safeGetCloudState(),
      ]);
      const nextSession: PersistedDesktopConflictSession = {
        ...sessionRec,
        heuristicMatch: null,
        ...(!sessionRec.desktopConnected
          ? { lastNotifiedEpisodeKey: null }
          : {}),
        updatedAt: this.clockMs(),
      };
      return this.commitTransition(sessionRec, nextSession, prefs, cloud, {
        allowNotification: false,
      });
    });
    await this.runPostCommitSideEffects(outcome);
    return outcome.state;
  }

  /** Refreshes localized action badge & tooltip (e.g. after UI language changes). */
  async refreshUiIndicators(): Promise<void> {
    await this.runSerialized(async () => {
      const [sessionRec, prefs, cloud] = await Promise.all([
        this.loadSessionRecord(),
        this.loadPrefsRecord(),
        this.safeGetCloudState(),
      ]);
      const derived = this.computeDerived(sessionRec, prefs, cloud);
      this.currentState = derived;
      this.hydrated = true;
      await this.applyBadgeAndTitle(derived);
    });
  }

  // ─── Internal helpers ─────────────────────────────────────────────────

  private computeDerived(
    sessionRec: PersistedDesktopConflictSession,
    prefs: PersistedDesktopConflictPrefs,
    cloud: { session: CloudSessionSnapshot; settings: CloudSyncSettings },
  ): DesktopConflictState {
    const extensionCloudSignedIn = isCloudSessionSignedIn(cloud.session);
    const extensionCloudSyncEnabled = isCloudSyncEffectivelyEnabled(
      cloud.session,
      cloud.settings,
    );
    const accountId = extensionCloudSignedIn ? cloud.session.accountId : null;
    const ignored = accountId
      ? (prefs.ignoredHeuristicDevices[accountId] ?? [])
      : [];

    return deriveDesktopConflictState({
      desktopConnected: sessionRec.desktopConnected,
      nativeHost: sessionRec.nativeHost,
      heuristicMatch: sessionRec.heuristicMatch,
      extensionCloudSignedIn,
      extensionCloudSyncEnabled,
      extensionAccountId: accountId,
      allowSyncDespiteConflict: prefs.allowSyncDespiteConflict,
      ignoredHeuristicDevices: ignored,
      updatedAt: sessionRec.updatedAt || this.clockMs(),
    });
  }

  private async commitTransition(
    prevSessionRec: PersistedDesktopConflictSession,
    nextSessionRec: PersistedDesktopConflictSession,
    prefs: PersistedDesktopConflictPrefs,
    cloud: { session: CloudSessionSnapshot; settings: CloudSyncSettings },
    options: { allowNotification: boolean },
  ): Promise<CommitOutcome> {
    const prevState = this.hydrated
      ? this.currentState
      : this.computeDerived(prevSessionRec, prefs, cloud);
    const nextState = this.computeDerived(nextSessionRec, prefs, cloud);

    let sessionToPersist = nextSessionRec;
    const episodeKey = conflictEpisodeKey(nextState);
    const now = this.clockMs();

    if (nextState.kind === "none") {
      await this.clearNotification();
    } else if (options.allowNotification && episodeKey) {
      const isEscalation =
        prevSessionRec.lastNotifiedEpisodeKey === "native:local" &&
        episodeKey === "native:cloud_duplicate_risk";
      const isNewEpisode = episodeKey !== prevSessionRec.lastNotifiedEpisodeKey;
      const throttleElapsed =
        prevSessionRec.lastNotifiedAt === 0 ||
        now - prevSessionRec.lastNotifiedAt >= this.notificationThrottleMs;

      if (isNewEpisode && (throttleElapsed || isEscalation)) {
        const sent = await this.sendConflictNotification(nextState);
        if (sent) {
          sessionToPersist = {
            ...nextSessionRec,
            lastNotifiedEpisodeKey: episodeKey,
            lastNotifiedAt: now,
          };
        }
      }
    }

    await this.saveSessionRecord(sessionToPersist);
    await this.saveDerivedState(nextState);
    this.currentState = nextState;
    this.hydrated = true;

    await this.applyBadgeAndTitle(nextState);

    const stateChanged = !conflictStatesEqual(prevState, nextState);
    const protectionChanged =
      prevState.capturePaused !== nextState.capturePaused ||
      prevState.uploadPaused !== nextState.uploadPaused ||
      prevState.desktopConnected !== nextState.desktopConnected;

    return {
      state: nextState,
      prevState,
      stateChanged,
      protectionChanged,
    };
  }

  private async applyBadgeAndTitle(state: DesktopConflictState): Promise<void> {
    if (typeof chrome === "undefined" || !chrome.action) return;
    const t = await buildTranslatorFromStorage().catch(() => (k: string) => k);

    try {
      if (state.kind === "none") {
        await chrome.action.setBadgeText?.({ text: "" });
        await chrome.action.setTitle?.({
          title: t("open_crosspaste_title"),
        });
        return;
      }

      const isHighRisk =
        state.kind === "desktop_cloud_duplicate_risk" ||
        state.kind === "heuristic_duplicate_detected";
      await chrome.action.setBadgeText?.({ text: "!" });
      await chrome.action.setBadgeBackgroundColor?.({
        color: isHighRisk ? BADGE_COLOR_CRITICAL : BADGE_COLOR_WARNING,
      });
      await chrome.action.setBadgeTextColor?.({ color: BADGE_TEXT_COLOR });

      let title: string;
      if (state.allowSyncDespiteConflict) {
        title = t("desktop_conflict_tooltip_override");
      } else if (state.kind === "desktop_cloud_duplicate_risk") {
        title = t("desktop_conflict_tooltip_cloud_risk");
      } else if (state.kind === "heuristic_duplicate_detected") {
        title = t("desktop_conflict_tooltip_heuristic");
      } else {
        title = t("desktop_conflict_tooltip_local");
      }
      await chrome.action.setTitle?.({ title });
    } catch {
      // Ignore action API errors in headless/stubbed test environments.
    }
  }

  private async sendConflictNotification(
    state: DesktopConflictState,
  ): Promise<boolean> {
    if (
      typeof chrome === "undefined" ||
      typeof chrome.notifications?.create !== "function"
    ) {
      return false;
    }

    const t = await buildTranslatorFromStorage().catch(() => (k: string) => k);
    const iconUrl =
      typeof chrome.runtime?.getURL === "function"
        ? chrome.runtime.getURL(DESKTOP_CONFLICT_NOTIFICATION_ICON_PATH)
        : DESKTOP_CONFLICT_NOTIFICATION_ICON_PATH;

    let title: string;
    let message: string;
    const isPaused = state.capturePaused && state.uploadPaused;
    if (state.kind === "desktop_cloud_duplicate_risk") {
      title = isPaused
        ? t("desktop_conflict_notif_cloud_title")
        : t("desktop_conflict_notif_override_title");
      message = isPaused
        ? t("desktop_conflict_notif_cloud_body")
        : t("desktop_conflict_notif_override_body");
    } else if (state.kind === "heuristic_duplicate_detected") {
      const deviceName =
        state.heuristicMatch?.originDeviceName || "CrossPaste Desktop";
      title = isPaused
        ? t("desktop_conflict_notif_heuristic_title")
        : t("desktop_conflict_notif_heuristic_override_title");
      message = isPaused
        ? t("desktop_conflict_notif_heuristic_body", deviceName)
        : t("desktop_conflict_notif_heuristic_override_body", deviceName);
    } else {
      title = isPaused
        ? t("desktop_conflict_notif_local_title")
        : t("desktop_conflict_notif_local_override_title");
      message = isPaused
        ? t("desktop_conflict_notif_local_body")
        : t("desktop_conflict_notif_local_override_body");
    }

    try {
      await chrome.notifications.create(DESKTOP_CONFLICT_NOTIFICATION_ID, {
        type: "basic",
        iconUrl,
        title,
        message,
        priority: state.kind === "desktop_running_local" ? 1 : 2,
      });
      return true;
    } catch (err) {
      console.warn("[DesktopConflict] chrome.notifications.create failed:", err);
      return false;
    }
  }

  private async clearNotification(): Promise<void> {
    if (
      typeof chrome === "undefined" ||
      typeof chrome.notifications?.clear !== "function"
    ) {
      return;
    }
    try {
      await chrome.notifications.clear(DESKTOP_CONFLICT_NOTIFICATION_ID);
    } catch {
      // Ignore clear errors.
    }
  }

  private async safeGetCloudState(): Promise<{
    session: CloudSessionSnapshot;
    settings: CloudSyncSettings;
  }> {
    try {
      return await this.getCloudState();
    } catch {
      return {
        session: {
          status: "LoggedOut",
          accountId: null,
          deviceId: null,
          email: null,
          entitlement: {
            plan: "none",
            entitlementEndsAt: null,
            entitlementResolved: false,
            quota: { storageBytes: 0, maxItemBytes: 0, retentionDays: 0 },
            usedBytes: 0,
          },
          canDeleteAccount: false,
          lastCheckedAt: null,
          revokedReason: null,
          revokedAt: null,
          resendCooldownUntil: null,
          resendCooldownEmail: null,
        },
        settings: { ...DEFAULT_CLOUD_SYNC_SETTINGS },
      };
    }
  }

  private async getHostOsPlatform(): Promise<DesktopOsPlatform | null> {
    if (this.cachedHostOs !== undefined) {
      return this.cachedHostOs;
    }
    this.cachedHostOs = await this.detectHostOs().catch(() => null);
    return this.cachedHostOs;
  }

  private async findDeviceById(
    accountId: string,
    deviceId: string,
  ): Promise<CloudDevice | null> {
    const devices = await this.listAccountDevices(accountId).catch(
      () => [] as readonly CloudDevice[],
    );
    return devices.find((d) => d.deviceId === deviceId) ?? null;
  }

  private async refreshDevicesCoalesced(
    accountId: string,
  ): Promise<readonly CloudDevice[]> {
    if (!this.refreshAccountDevices) return [];
    const existing = this.inFlightDeviceRefreshes.get(accountId);
    if (existing) {
      return existing;
    }
    this.lastDeviceRefreshAt = this.clockMs();
    const promise = this.refreshAccountDevices(accountId)
      .catch(() => [] as readonly CloudDevice[])
      .finally(() => {
        this.inFlightDeviceRefreshes.delete(accountId);
      });
    this.inFlightDeviceRefreshes.set(accountId, promise);
    return promise;
  }

  private async loadSessionRecord(): Promise<PersistedDesktopConflictSession> {
    try {
      const stored = await chrome.storage.session.get(
        STORAGE_KEY_DESKTOP_CONFLICT_SESSION,
      );
      return parseSessionRecord(stored[STORAGE_KEY_DESKTOP_CONFLICT_SESSION]);
    } catch {
      return defaultSessionState();
    }
  }

  private async saveSessionRecord(
    rec: PersistedDesktopConflictSession,
  ): Promise<void> {
    try {
      await chrome.storage.session.set({
        [STORAGE_KEY_DESKTOP_CONFLICT_SESSION]: rec,
      });
    } catch {
      // Ignore transient storage error.
    }
  }

  private async saveDerivedState(state: DesktopConflictState): Promise<void> {
    try {
      await chrome.storage.session.set({
        [STORAGE_KEY_DESKTOP_CONFLICT_STATE]: state,
      });
    } catch {
      // Ignore transient storage error.
    }
  }

  private async loadPrefsRecord(): Promise<PersistedDesktopConflictPrefs> {
    try {
      const stored = await chrome.storage.local.get(
        STORAGE_KEY_DESKTOP_CONFLICT_PREFS,
      );
      return parsePrefsRecord(stored[STORAGE_KEY_DESKTOP_CONFLICT_PREFS]);
    } catch {
      return defaultPrefsState();
    }
  }

  private async savePrefsRecord(
    prefs: PersistedDesktopConflictPrefs,
  ): Promise<void> {
    await chrome.storage.local.set({
      [STORAGE_KEY_DESKTOP_CONFLICT_PREFS]: prefs,
    });
  }

  private async loadRecentLocalCaptures(
    nowMs: number,
  ): Promise<RecentLocalCloudCapture[]> {
    try {
      const stored = await chrome.storage.session.get(
        STORAGE_KEY_RECENT_LOCAL_CAPTURES,
      );
      const raw = stored[STORAGE_KEY_RECENT_LOCAL_CAPTURES];
      if (!Array.isArray(raw)) return [];
      const cutoff = nowMs - RECENT_CAPTURE_RETENTION_MS;
      return (raw as RecentLocalCloudCapture[]).filter(
        (c) =>
          c &&
          typeof c.accountId === "string" &&
          typeof c.hash === "string" &&
          typeof c.pasteType === "number" &&
          typeof c.pasteUuid === "string" &&
          typeof c.capturedAt === "number" &&
          c.capturedAt >= cutoff,
      );
    } catch {
      return [];
    }
  }

  private async saveRecentLocalCaptures(
    entries: readonly RecentLocalCloudCapture[],
  ): Promise<void> {
    try {
      await chrome.storage.session.set({
        [STORAGE_KEY_RECENT_LOCAL_CAPTURES]: entries,
      });
    } catch {
      // Ignore transient storage error.
    }
  }

  private async loadRecentRemoteCaptures(
    nowMs: number,
  ): Promise<RecentDesktopRemoteCapture[]> {
    try {
      const stored = await chrome.storage.session.get(
        STORAGE_KEY_RECENT_REMOTE_CAPTURES,
      );
      const raw = stored[STORAGE_KEY_RECENT_REMOTE_CAPTURES];
      if (!Array.isArray(raw)) return [];
      const cutoff = nowMs - RECENT_CAPTURE_RETENTION_MS;
      return (raw as RecentDesktopRemoteCapture[]).filter(
        (r) =>
          r &&
          typeof r.accountId === "string" &&
          typeof r.originDeviceId === "string" &&
          typeof r.hash === "string" &&
          typeof r.pasteType === "number" &&
          typeof r.pasteUuid === "string" &&
          typeof r.examinedAt === "number" &&
          r.examinedAt >= cutoff,
      );
    } catch {
      return [];
    }
  }

  private async saveRecentRemoteCaptures(
    entries: readonly RecentDesktopRemoteCapture[],
  ): Promise<void> {
    try {
      await chrome.storage.session.set({
        [STORAGE_KEY_RECENT_REMOTE_CAPTURES]: entries,
      });
    } catch {
      // Ignore transient storage error.
    }
  }

  private async clearRecentCaptureCaches(): Promise<void> {
    try {
      await chrome.storage.session.remove([
        STORAGE_KEY_RECENT_LOCAL_CAPTURES,
        STORAGE_KEY_RECENT_REMOTE_CAPTURES,
      ]);
    } catch {
      // Ignore.
    }
  }

  private async pruneCaptureCachesForAccount(accountId: string): Promise<void> {
    const now = this.clockMs();
    const [locals, remotes] = await Promise.all([
      this.loadRecentLocalCaptures(now),
      this.loadRecentRemoteCaptures(now),
    ]);
    const filteredLocals = locals.filter((c) => c.accountId === accountId);
    const filteredRemotes = remotes.filter((r) => r.accountId === accountId);
    if (filteredLocals.length !== locals.length) {
      await this.saveRecentLocalCaptures(filteredLocals);
    }
    if (filteredRemotes.length !== remotes.length) {
      await this.saveRecentRemoteCaptures(filteredRemotes);
    }
  }
}
