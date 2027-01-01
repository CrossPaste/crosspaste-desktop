/**
 * Level-1 same-machine CrossPaste Desktop detector using Chrome Native Messaging
 * (`com.crosspaste.desktop`).
 *
 * Features:
 * - Parses structured heartbeats (`{ status: "running", cloudSignedIn, cloudSyncEnabled,
 *   accountFingerprint }`) as well as legacy `{ status: "running" }` fallback frames.
 * - Sends outbound `{ type: "extension_status", ... }` summaries back to the desktop host
 *   on connect and whenever extension cloud sync state changes.
 * - Combines durable `chrome.alarms` (`NATIVE_HOST_RECONNECT_ALARM`, 0.5 min MV3 minimum)
 *   for recovery across Service Worker eviction with short in-process reconnect probes
 *   (3s -> 5s -> 8s -> 10s) so launching or quitting the desktop app reflects within seconds.
 */

import {
  nativeHostHeartbeatEquals,
  parseNativeHostMessage,
  type ExtensionStatusFrame,
  type NativeHostHeartbeat,
} from "@/shared/conflict/desktop-conflict-types";

export const NATIVE_HOST_NAME = "com.crosspaste.desktop";
export const NATIVE_HOST_RECONNECT_ALARM = "native_host_reconnect";
export const NATIVE_HOST_RECONNECT_ALARM_PERIOD_MINUTES = 0.5;

const INITIAL_PROBE_TIMEOUT_MS = 1_500;
const FAST_RECONNECT_DELAYS_MS = [3_000, 5_000, 8_000, 10_000] as const;

export interface NativeHostCallbacks {
  readonly onHeartbeat: (heartbeat: NativeHostHeartbeat) => void | Promise<void>;
  readonly onDisconnected: (reason: string) => void | Promise<void>;
  readonly getExtensionStatus?: () =>
    | ExtensionStatusFrame
    | null
    | Promise<ExtensionStatusFrame | null>;
}

export interface NativeHostClientConfig {
  readonly hostName?: string;
  readonly initialProbeTimeoutMs?: number;
  readonly reconnectDelaysMs?: readonly number[];
  readonly alarmName?: string;
  readonly alarmPeriodMinutes?: number;
  readonly clockMs?: () => number;
}

export interface NativeHostProbeResult {
  readonly connected: boolean;
  readonly heartbeat: NativeHostHeartbeat | null;
}

function extensionStatusFramesEqual(
  a: ExtensionStatusFrame | null,
  b: ExtensionStatusFrame | null,
): boolean {
  if (a === b) return true;
  if (!a || !b) return false;
  return (
    a.type === b.type &&
    a.cloudSyncEnabled === b.cloudSyncEnabled &&
    a.cloudSignedIn === b.cloudSignedIn &&
    a.accountFingerprint === b.accountFingerprint &&
    a.extensionId === b.extensionId
  );
}

export class NativeHostClient {
  private readonly hostName: string;
  private readonly initialProbeTimeoutMs: number;
  private readonly reconnectDelaysMs: readonly number[];
  private readonly alarmName: string;
  private readonly alarmPeriodMinutes: number;
  private readonly clockMs: () => number;

  private port: chrome.runtime.Port | null = null;
  private reconnectTimer: ReturnType<typeof setTimeout> | null = null;
  private initialProbeTimer: ReturnType<typeof setTimeout> | null = null;
  private callbacks: NativeHostCallbacks | null = null;
  private desktopConnected = false;
  private lastHeartbeat: NativeHostHeartbeat | null = null;
  private lastSentStatus: ExtensionStatusFrame | null = null;
  private initialResolve: ((result: NativeHostProbeResult) => void) | null = null;
  private reconnectAttempt = 0;
  private lastConnectAttemptAt = 0;
  private stopped = false;

  constructor(config: NativeHostClientConfig = {}) {
    this.hostName = config.hostName ?? NATIVE_HOST_NAME;
    this.initialProbeTimeoutMs =
      config.initialProbeTimeoutMs ?? INITIAL_PROBE_TIMEOUT_MS;
    this.reconnectDelaysMs = config.reconnectDelaysMs ?? FAST_RECONNECT_DELAYS_MS;
    this.alarmName = config.alarmName ?? NATIVE_HOST_RECONNECT_ALARM;
    this.alarmPeriodMinutes =
      config.alarmPeriodMinutes ?? NATIVE_HOST_RECONNECT_ALARM_PERIOD_MINUTES;
    this.clockMs = config.clockMs ?? Date.now;
  }

  isConnected(): boolean {
    return this.desktopConnected;
  }

  getLastHeartbeat(): NativeHostHeartbeat | null {
    return this.lastHeartbeat;
  }

  /**
   * Starts native-host observation and awaits the first bounded probe (up to
   * `initialProbeTimeoutMs`) so cold startup knows whether the desktop app is live.
   */
  init(cbs: NativeHostCallbacks): Promise<NativeHostProbeResult> {
    this.callbacks = cbs;
    this.stopped = false;

    if (this.desktopConnected && this.port) {
      return Promise.resolve({
        connected: true,
        heartbeat: this.lastHeartbeat,
      });
    }

    return new Promise<NativeHostProbeResult>((resolve) => {
      this.initialResolve = resolve;
      this.initialProbeTimer = setTimeout(() => {
        this.settleInitialProbe({
          connected: this.desktopConnected,
          heartbeat: this.lastHeartbeat,
        });
      }, this.initialProbeTimeoutMs);
      this.attemptConnect();
    });
  }

  /**
   * Triggers an immediate reconnect attempt when not currently connected (e.g. on
   * `chrome.alarms` wakeup or Side Panel open). Safe no-op if a port is already open.
   */
  probeNow(options?: { force?: boolean }): void {
    if (this.stopped || this.callbacks === null || this.port !== null) {
      return;
    }
    const now = this.clockMs();
    if (!options?.force && now - this.lastConnectAttemptAt < 1_000) {
      return;
    }
    this.clearFastReconnectTimer();
    this.attemptConnect();
  }

  /**
   * Sends the extension's cloud-sync status summary to the connected native host bridge.
   * Deduplicates identical frames on the same port connection.
   */
  sendExtensionStatus(frame: ExtensionStatusFrame): boolean {
    if (!this.port || !this.desktopConnected) {
      return false;
    }
    if (extensionStatusFramesEqual(this.lastSentStatus, frame)) {
      return true;
    }
    try {
      this.port.postMessage(frame);
      this.lastSentStatus = frame;
      return true;
    } catch (err) {
      console.warn("[NativeMessaging] failed to post extension_status:", err);
      return false;
    }
  }

  /**
   * Requests the latest `ExtensionStatusFrame` from `callbacks.getExtensionStatus`
   * and pushes it if connected.
   */
  async pushLatestExtensionStatus(): Promise<boolean> {
    if (!this.port || !this.desktopConnected || !this.callbacks?.getExtensionStatus) {
      return false;
    }
    try {
      const frame = await this.callbacks.getExtensionStatus();
      if (!frame) return false;
      return this.sendExtensionStatus(frame);
    } catch {
      return false;
    }
  }

  /** Cleanly stops reconnect timers, alarms, and any active native port. */
  stop(): void {
    this.stopped = true;
    this.clearFastReconnectTimer();
    this.settleInitialProbe({ connected: false, heartbeat: null });
    void this.clearReconnectAlarm();
    const activePort = this.port;
    this.port = null;
    this.desktopConnected = false;
    this.lastHeartbeat = null;
    this.lastSentStatus = null;
    if (activePort) {
      try {
        activePort.disconnect();
      } catch {
        // Ignore disconnect errors on shutdown.
      }
    }
  }

  private settleInitialProbe(result: NativeHostProbeResult): void {
    if (this.initialProbeTimer !== null) {
      clearTimeout(this.initialProbeTimer);
      this.initialProbeTimer = null;
    }
    if (this.initialResolve) {
      const resolve = this.initialResolve;
      this.initialResolve = null;
      resolve(result);
    }
  }

  private clearFastReconnectTimer(): void {
    if (this.reconnectTimer !== null) {
      clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
  }

  private attemptConnect(): void {
    if (this.stopped || this.port !== null) {
      return;
    }
    if (
      typeof chrome === "undefined" ||
      typeof chrome.runtime?.connectNative !== "function"
    ) {
      this.settleInitialProbe({ connected: false, heartbeat: null });
      this.scheduleReconnect();
      return;
    }

    try {
      this.lastConnectAttemptAt = this.clockMs();
      const nextPort = chrome.runtime.connectNative(this.hostName);
      this.port = nextPort;
      this.lastSentStatus = null;

      nextPort.onMessage.addListener((rawMsg: unknown) => {
        if (this.stopped || this.port !== nextPort) {
          return;
        }
        const parsed = parseNativeHostMessage(rawMsg, this.clockMs());
        if (!parsed) {
          return;
        }

        const wasConnected = this.desktopConnected;
        const prevHeartbeat = this.lastHeartbeat;
        this.desktopConnected = true;
        this.lastHeartbeat = parsed;
        this.reconnectAttempt = 0;
        this.clearFastReconnectTimer();
        void this.clearReconnectAlarm();

        this.settleInitialProbe({ connected: true, heartbeat: parsed });

        if (!wasConnected || !nativeHostHeartbeatEquals(prevHeartbeat, parsed)) {
          void Promise.resolve(this.callbacks?.onHeartbeat(parsed)).catch((err) => {
            console.warn("[NativeMessaging] onHeartbeat handler error:", err);
          });
        }
        if (!wasConnected) {
          void this.pushLatestExtensionStatus();
        }
      });

      nextPort.onDisconnect.addListener(() => {
        // Reading lastError marks it as checked, silencing Chrome's
        // "Unchecked runtime.lastError" console noise on every reconnect.
        const reason =
          chrome.runtime.lastError?.message ?? "host closed the connection";
        if (this.port !== nextPort) {
          return;
        }
        console.log(`[NativeMessaging] disconnected: ${reason}`);
        this.port = null;
        this.lastSentStatus = null;
        const hadInitialWaiter = this.initialResolve !== null;
        const wasConnected = this.desktopConnected;
        this.desktopConnected = false;
        this.lastHeartbeat = null;

        if (hadInitialWaiter) {
          this.settleInitialProbe({ connected: false, heartbeat: null });
        }
        if (wasConnected || !hadInitialWaiter) {
          // Always notify on real disconnect (and when a subsequent reconnect fails
          // while stale state might still need reconciliation).
          if (wasConnected) {
            void Promise.resolve(this.callbacks?.onDisconnected(reason)).catch((err) => {
              console.warn("[NativeMessaging] onDisconnected handler error:", err);
            });
          }
        }
        this.scheduleReconnect();
      });
    } catch (err) {
      console.log("[NativeMessaging] connectNative failed:", err);
      this.port = null;
      this.desktopConnected = false;
      this.lastHeartbeat = null;
      this.lastSentStatus = null;
      this.settleInitialProbe({ connected: false, heartbeat: null });
      this.scheduleReconnect();
    }
  }

  private scheduleReconnect(): void {
    if (this.stopped) return;
    void this.ensureReconnectAlarm();

    this.clearFastReconnectTimer();
    const idx = Math.min(this.reconnectAttempt, this.reconnectDelaysMs.length - 1);
    const delay = this.reconnectDelaysMs[idx] ?? 10_000;
    this.reconnectAttempt += 1;

    this.reconnectTimer = setTimeout(() => {
      this.reconnectTimer = null;
      this.attemptConnect();
    }, delay);
  }

  private async ensureReconnectAlarm(): Promise<void> {
    if (typeof chrome === "undefined" || !chrome.alarms?.create) return;
    try {
      const existing = await chrome.alarms.get(this.alarmName);
      if (!existing) {
        await chrome.alarms.create(this.alarmName, {
          periodInMinutes: this.alarmPeriodMinutes,
        });
      }
    } catch {
      // Ignore in test environments without alarms stub.
    }
  }

  private async clearReconnectAlarm(): Promise<void> {
    if (typeof chrome === "undefined" || !chrome.alarms?.clear) return;
    try {
      await chrome.alarms.clear(this.alarmName);
    } catch {
      // Ignore in test environments without alarms stub.
    }
  }
}

// ─── Default Service Worker Singleton ───────────────────────────────────

const defaultClient = new NativeHostClient();

export function isDesktopConnected(): boolean {
  return defaultClient.isConnected();
}

export function getLastNativeHostHeartbeat(): NativeHostHeartbeat | null {
  return defaultClient.getLastHeartbeat();
}

export function initNativeHost(
  cbs: NativeHostCallbacks,
): Promise<NativeHostProbeResult> {
  return defaultClient.init(cbs);
}

export function probeNativeHostNow(): void {
  defaultClient.probeNow();
}

export function sendExtensionStatusToNativeHost(
  frame: ExtensionStatusFrame,
): boolean {
  return defaultClient.sendExtensionStatus(frame);
}

export function pushLatestExtensionStatusToNativeHost(): Promise<boolean> {
  return defaultClient.pushLatestExtensionStatus();
}

export function stopNativeHost(): void {
  defaultClient.stop();
}
