/**
 * MV3 keepalive WebSocket client (`CloudLink`) for CrossPaste Cloud `/v1/sync/ws`.
 *
 * Connects to `wss://api.crosspastecloud.com/v1/sync/ws?token=<jwt>` and:
 * - Parses `seq`, `device`, `plan`, `presence` (snapshot & delta), and `ping`/`pong` frames.
 * - Sends `{"type":"ping"}` every ~25s to both detect half-open connections and reset the
 *   Chrome 116+ MV3 Service Worker 30s idle timer while connected.
 * - Supports `ensureConnected()` triggered by the 1-minute `chrome.alarms` watchdog to
 *   seamlessly recover after Service Worker termination or network/sleep transitions.
 * - On handshake failure (including HTTP 401 with expired JWT), performs one single-flight
 *   `device-token` renewal via `CloudSession.forceRefreshAccessToken()` before reconnecting;
 *   on `4001` / `device_revoked` / `device_unknown`, stops immediately and ensures logout.
 */

import { CLOUD_API_BASE_URL } from "./auth-client";
import type { CloudSession } from "./cloud-session";
import { buildSyncWebSocketBaseUrl } from "./sync-client";
import { normalizeCloudPlan, type CloudPlan } from "./types";

export const PING_FRAME = '{"type":"ping"}';
export const PONG_FRAME = '{"type":"pong"}';

export const WS_CLOSE_NORMAL = 1000;
export const WS_CLOSE_GOING_AWAY = 1001;
export const WS_CLOSE_POLICY_VIOLATION = 1008;
/** Browser-legal client close code (RFC 6455 / WHATWG allows only 1000 or 3000..4999). */
export const WS_CLOSE_CLIENT_HEARTBEAT_TIMEOUT = 4000;
export const WS_CLOSE_DEVICE_REVOKED = 4001;
export const WS_CLOSE_UNAUTHORIZED = 4401;

export type CloudLinkState = "disconnected" | "connecting" | "connected";

export type CloudDeviceEventKind =
  | "added"
  | "revoked"
  | "renamed"
  | "online"
  | "offline"
  | "unknown";

export type CloudLinkEvent =
  | {
      readonly type: "seq";
      readonly accountId: string;
      readonly seq: number;
    }
  | {
      readonly type: "device";
      readonly accountId: string;
      readonly event: CloudDeviceEventKind;
      readonly deviceId: string;
      readonly appInstanceId?: string;
      readonly name?: string;
      readonly platform?: string;
      readonly online?: boolean;
      readonly lastSeenAt?: number | null;
    }
  | {
      readonly type: "presence_snapshot";
      readonly accountId: string;
      readonly onlineDeviceIds: readonly string[];
      readonly onlineAppInstanceIds: readonly string[];
    }
  | {
      readonly type: "presence_delta";
      readonly accountId: string;
      readonly deviceId?: string;
      readonly appInstanceId?: string;
      readonly online: boolean;
      readonly lastSeenAt?: number | null;
    }
  | {
      readonly type: "plan";
      readonly accountId: string;
      readonly plan: CloudPlan;
      readonly rawPlan: string | null;
    };

export type ParsedCloudLinkFrame =
  | { readonly kind: "ping" }
  | { readonly kind: "pong" }
  | { readonly kind: "event"; readonly event: CloudLinkEvent }
  | { readonly kind: "ignored"; readonly reason: string };

/** Minimal WebSocket interface compatible with browser `WebSocket` and deterministic test fakes. */
export interface CloudWebSocketLike {
  readonly readyState: number;
  onopen: ((event: unknown) => void) | null;
  onmessage: ((event: { data: unknown }) => void) | null;
  onerror: ((event: unknown) => void) | null;
  onclose: ((event: { code: number; reason: string; wasClean?: boolean }) => void) | null;
  send(data: string): void;
  close(code?: number, reason?: string): void;
}

export const WS_READY_CONNECTING = 0;
export const WS_READY_OPEN = 1;

export interface CloudLinkConfig {
  readonly pingIntervalMs: number;
  readonly pongTimeoutMs: number;
  readonly initialBackoffMs: number;
  readonly maxBackoffMs: number;
  readonly backoffMultiplier: number;
  readonly jitterFraction: number;
  readonly minStableConnectionMs: number;
}

export const DEFAULT_CLOUD_LINK_CONFIG: CloudLinkConfig = Object.freeze({
  pingIntervalMs: 25_000,
  pongTimeoutMs: 10_000,
  initialBackoffMs: 1_000,
  maxBackoffMs: 60_000,
  backoffMultiplier: 2.0,
  jitterFraction: 0.2,
  minStableConnectionMs: 5_000,
});

export interface CloudLinkOptions {
  readonly session: CloudSession;
  readonly baseUrl?: string;
  readonly config?: Partial<CloudLinkConfig>;
  readonly webSocketFactory?: (url: string) => CloudWebSocketLike;
  readonly clockMs?: () => number;
  readonly jitterFn?: () => number;
  readonly onStateChange?: (state: CloudLinkState, accountId: string | null) => void;
  readonly onEvent?: (event: CloudLinkEvent) => void | Promise<void>;
}

// ─── Frame Parser (exact parity with `cloud_link.rs` & `AccountHub.ts`) ─

function parseDeviceEventKind(raw: unknown): CloudDeviceEventKind {
  if (typeof raw !== "string") return "unknown";
  switch (raw.trim().toLowerCase()) {
    case "added":
      return "added";
    case "revoked":
      return "revoked";
    case "renamed":
      return "renamed";
    case "online":
      return "online";
    case "offline":
      return "offline";
    default:
      return "unknown";
  }
}

function nonBlankString(raw: unknown): string | undefined {
  if (typeof raw !== "string") return undefined;
  const trimmed = raw.trim();
  return trimmed.length > 0 ? trimmed : undefined;
}

function safeInt(raw: unknown): number | undefined {
  return typeof raw === "number" && Number.isSafeInteger(raw) ? raw : undefined;
}

export function parseCloudLinkServerFrame(
  accountId: string,
  rawText: string,
): ParsedCloudLinkFrame {
  let parsed: unknown;
  try {
    parsed = JSON.parse(rawText);
  } catch {
    return { kind: "ignored", reason: "malformed_json" };
  }
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    return { kind: "ignored", reason: "malformed_json" };
  }
  const root = parsed as Record<string, unknown>;
  const frameType =
    typeof root.type === "string" ? root.type.trim().toLowerCase() : "";
  if (!frameType) {
    return { kind: "ignored", reason: "missing_type" };
  }

  switch (frameType) {
    case "pong":
      return { kind: "pong" };
    case "ping":
      return { kind: "ping" };
    case "seq": {
      const seq = safeInt(root.seq);
      if (seq === undefined) return { kind: "ignored", reason: "missing_seq" };
      if (seq < 0) return { kind: "ignored", reason: "negative_seq" };
      return { kind: "event", event: { type: "seq", accountId, seq } };
    }
    case "plan": {
      const rawPlan = typeof root.plan === "string" ? root.plan : null;
      return {
        kind: "event",
        event: {
          type: "plan",
          accountId,
          plan: normalizeCloudPlan(rawPlan),
          rawPlan,
        },
      };
    }
    case "device": {
      const deviceId = nonBlankString(root.deviceId);
      if (!deviceId) return { kind: "ignored", reason: "missing_device_id" };
      return {
        kind: "event",
        event: {
          type: "device",
          accountId,
          event: parseDeviceEventKind(root.event),
          deviceId,
          ...(nonBlankString(root.appInstanceId)
            ? { appInstanceId: nonBlankString(root.appInstanceId) }
            : {}),
          ...(nonBlankString(root.name)
            ? { name: nonBlankString(root.name) }
            : {}),
          ...(nonBlankString(root.platform)
            ? { platform: nonBlankString(root.platform) }
            : {}),
          ...(typeof root.online === "boolean" ? { online: root.online } : {}),
          ...(safeInt(root.lastSeenAt) !== undefined
            ? { lastSeenAt: safeInt(root.lastSeenAt)! }
            : {}),
        },
      };
    }
    case "presence": {
      const deviceId = nonBlankString(root.deviceId);
      const appInstanceId = nonBlankString(root.appInstanceId);
      if (typeof root.online === "boolean" && (deviceId || appInstanceId)) {
        return {
          kind: "event",
          event: {
            type: "presence_delta",
            accountId,
            ...(deviceId ? { deviceId } : {}),
            ...(appInstanceId ? { appInstanceId } : {}),
            online: root.online,
            ...(safeInt(root.lastSeenAt) !== undefined
              ? { lastSeenAt: safeInt(root.lastSeenAt)! }
              : {}),
          },
        };
      }

      const onlineDeviceIds = new Set<string>();
      const onlineAppInstanceIds = new Set<string>();
      let hasSnapshotKey = false;

      if (Array.isArray(root.onlineDeviceIds)) {
        hasSnapshotKey = true;
        for (const item of root.onlineDeviceIds) {
          const id = nonBlankString(item);
          if (id) onlineDeviceIds.add(id);
        }
      }
      if (Array.isArray(root.onlineAppInstanceIds)) {
        hasSnapshotKey = true;
        for (const item of root.onlineAppInstanceIds) {
          const id = nonBlankString(item);
          if (id) onlineAppInstanceIds.add(id);
        }
      }
      if (Array.isArray(root.devices)) {
        hasSnapshotKey = true;
        for (const entry of root.devices) {
          if (!entry || typeof entry !== "object" || Array.isArray(entry)) {
            continue;
          }
          const obj = entry as Record<string, unknown>;
          if (obj.online === false) continue;
          const devId = nonBlankString(obj.deviceId);
          const appId = nonBlankString(obj.appInstanceId);
          if (devId) onlineDeviceIds.add(devId);
          if (appId) onlineAppInstanceIds.add(appId);
        }
      }

      if (hasSnapshotKey) {
        return {
          kind: "event",
          event: {
            type: "presence_snapshot",
            accountId,
            onlineDeviceIds: [...onlineDeviceIds],
            onlineAppInstanceIds: [...onlineAppInstanceIds],
          },
        };
      }
      return { kind: "ignored", reason: "invalid_presence" };
    }
    default:
      return { kind: "ignored", reason: "unknown_type" };
  }
}

function isAuthRevocationClose(code: number, reason: string): boolean {
  if (
    code === WS_CLOSE_DEVICE_REVOKED ||
    code === WS_CLOSE_UNAUTHORIZED ||
    code === WS_CLOSE_POLICY_VIOLATION
  ) {
    return true;
  }
  const lower = reason.trim().toLowerCase();
  return (
    lower.includes("device_revoked") ||
    lower.includes("account_deleted") ||
    lower.includes("unauthorized")
  );
}

// ─── CloudLink Implementation ───────────────────────────────────────────

export class CloudLink {
  private readonly session: CloudSession;
  private readonly wsBaseUrl: string;
  private readonly config: CloudLinkConfig;
  private readonly webSocketFactory: (url: string) => CloudWebSocketLike;
  private readonly clockMs: () => number;
  private readonly jitterFn: () => number;
  private readonly onStateChange?: (
    state: CloudLinkState,
    accountId: string | null,
  ) => void;
  private readonly onEvent?: (event: CloudLinkEvent) => void | Promise<void>;

  private state: CloudLinkState = "disconnected";
  private activeAccountId: string | null = null;
  private generation = 0;
  private socket: CloudWebSocketLike | null = null;
  private backoffAttempt = 0;
  private handshakeRefreshUsed = false;
  private reconnectTimer: ReturnType<typeof setTimeout> | null = null;
  private pingTimer: ReturnType<typeof setInterval> | null = null;
  private pongTimer: ReturnType<typeof setTimeout> | null = null;
  private waitingForPong = false;

  constructor(options: CloudLinkOptions) {
    this.session = options.session;
    this.wsBaseUrl = buildSyncWebSocketBaseUrl(
      options.baseUrl ?? CLOUD_API_BASE_URL,
    );
    this.config = { ...DEFAULT_CLOUD_LINK_CONFIG, ...options.config };
    this.webSocketFactory =
      options.webSocketFactory ??
      ((url: string) => new WebSocket(url) as unknown as CloudWebSocketLike);
    this.clockMs = options.clockMs ?? Date.now;
    this.jitterFn = options.jitterFn ?? (() => Math.random() * 2 - 1);
    this.onStateChange = options.onStateChange;
    this.onEvent = options.onEvent;
  }

  getState(): CloudLinkState {
    return this.state;
  }

  getActiveAccountId(): string | null {
    return this.activeAccountId;
  }

  /**
   * Starts maintaining a live WebSocket for `accountId`. Idempotent when already
   * running for the same account.
   */
  start(accountId: string): void {
    const trimmed = accountId.trim();
    if (!trimmed) return;
    if (
      this.activeAccountId === trimmed &&
      (this.state === "connected" ||
        this.state === "connecting" ||
        this.reconnectTimer !== null)
    ) {
      return;
    }
    this.stop();
    this.activeAccountId = trimmed;
    this.backoffAttempt = 0;
    this.handshakeRefreshUsed = false;
    const gen = ++this.generation;
    void this.connectOnce(trimmed, gen, false);
  }

  /**
   * Watchdog entrypoint called by `chrome.alarms` every minute (or on network wake):
   * reconnects immediately if disconnected or stalled.
   */
  ensureConnected(accountId: string): void {
    const trimmed = accountId.trim();
    if (!trimmed) return;
    if (
      this.activeAccountId === trimmed &&
      this.state === "connected" &&
      this.socket &&
      this.socket.readyState === WS_READY_OPEN
    ) {
      // Send a proactive keepalive probe if not already awaiting pong.
      if (!this.waitingForPong) {
        this.sendPing(this.socket, this.generation);
      }
      return;
    }
    if (
      this.activeAccountId === trimmed &&
      this.state === "connecting" &&
      this.socket &&
      this.socket.readyState === WS_READY_CONNECTING
    ) {
      return;
    }
    this.stop();
    this.activeAccountId = trimmed;
    this.backoffAttempt = 0;
    this.handshakeRefreshUsed = false;
    const gen = ++this.generation;
    void this.connectOnce(trimmed, gen, false);
  }

  /** Wakes any pending reconnect backoff immediately. */
  reconnectNow(): void {
    const accountId = this.activeAccountId;
    if (!accountId) return;
    if (this.reconnectTimer !== null) {
      clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
      this.backoffAttempt = 0;
      this.handshakeRefreshUsed = false;
      const gen = ++this.generation;
      void this.connectOnce(accountId, gen, false);
      return;
    }
    if (this.state === "disconnected") {
      this.backoffAttempt = 0;
      this.handshakeRefreshUsed = false;
      const gen = ++this.generation;
      void this.connectOnce(accountId, gen, false);
    }
  }

  /** Gracefully stops the WebSocket loop and clears all timers. Idempotent. */
  stop(): void {
    this.generation += 1;
    this.activeAccountId = null;
    this.backoffAttempt = 0;
    this.handshakeRefreshUsed = false;
    this.clearTimers();
    const sock = this.socket;
    this.socket = null;
    if (sock) {
      sock.onopen = null;
      sock.onmessage = null;
      sock.onerror = null;
      sock.onclose = null;
      try {
        sock.close(WS_CLOSE_NORMAL, "client_closing");
      } catch {
        // Ignore already-closed socket errors.
      }
    }
    this.setState("disconnected", null);
  }

  computeBackoffDelayMs(attempt: number, retryAfterSeconds?: number | null): number {
    const normalized = Math.max(1, attempt);
    const initial = Math.max(1, this.config.initialBackoffMs);
    const maxDelay = Math.max(initial, this.config.maxBackoffMs);
    const mult = Math.max(1, this.config.backoffMultiplier);

    let base = initial;
    for (let i = 1; i < normalized; i++) {
      if (base >= maxDelay) break;
      base = Math.min(maxDelay, base * mult);
    }
    const clampedBase = Math.min(maxDelay, Math.max(initial, Math.round(base)));
    const jitterFrac = Math.min(1, Math.max(0, this.config.jitterFraction));
    const jitterRatio = Math.min(1, Math.max(-1, this.jitterFn())) * jitterFrac;
    const jittered = Math.min(
      maxDelay,
      Math.max(0, Math.round(clampedBase * (1 + jitterRatio))),
    );
    if (retryAfterSeconds && retryAfterSeconds > 0) {
      return Math.max(jittered, Math.min(300_000, retryAfterSeconds * 1000));
    }
    return jittered;
  }

  private setState(next: CloudLinkState, accountId: string | null): void {
    if (this.state === next && (next !== "connected" || this.activeAccountId === accountId)) {
      return;
    }
    this.state = next;
    this.onStateChange?.(next, accountId);
  }

  private clearTimers(): void {
    if (this.reconnectTimer !== null) {
      clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
    if (this.pingTimer !== null) {
      clearInterval(this.pingTimer);
      this.pingTimer = null;
    }
    if (this.pongTimer !== null) {
      clearTimeout(this.pongTimer);
      this.pongTimer = null;
    }
    this.waitingForPong = false;
  }

  private isCurrent(accountId: string, gen: number): boolean {
    return this.generation === gen && this.activeAccountId === accountId;
  }

  private async connectOnce(
    accountId: string,
    gen: number,
    forceTokenRefresh: boolean,
  ): Promise<void> {
    if (!this.isCurrent(accountId, gen)) return;

    const snapshot = await this.session.getSnapshot();
    if (!this.isCurrent(accountId, gen)) return;
    if (
      (snapshot.status !== "Ready" && snapshot.status !== "SignedInNoPlan") ||
      snapshot.accountId !== accountId
    ) {
      this.stop();
      return;
    }

    this.setState("connecting", accountId);

    const tokenRes = forceTokenRefresh
      ? await this.session.forceRefreshAccessToken()
      : await this.session.getValidAccessToken(false);
    if (!this.isCurrent(accountId, gen)) return;

    if (!tokenRes.ok) {
      this.setState("disconnected", accountId);
      if (tokenRes.kind === "signed_out") {
        console.warn(
          `[CloudLink] Stopping WebSocket loop after signed_out (${tokenRes.code})`,
        );
        this.stop();
        return;
      }
      const retryAfter =
        tokenRes.kind === "failed" ? tokenRes.failure.retryAfterSeconds : null;
      this.scheduleReconnect(accountId, gen, retryAfter);
      return;
    }

    const wsUrl = `${this.wsBaseUrl}?token=${encodeURIComponent(tokenRes.value.accessToken)}`;
    let sock: CloudWebSocketLike;
    try {
      sock = this.webSocketFactory(wsUrl);
    } catch {
      this.setState("disconnected", accountId);
      this.scheduleReconnect(accountId, gen, null);
      return;
    }

    this.socket = sock;
    let opened = false;
    let connectedAtMs = 0;
    let receivedActivity = false;
    let closedByHeartbeat = false;
    let handledClose = false;

    const startHeartbeat = () => {
      if (this.config.pingIntervalMs <= 0) return;
      this.pingTimer = setInterval(() => {
        if (!this.isCurrent(accountId, gen) || this.socket !== sock) return;
        this.sendPing(sock, gen, () => {
          closedByHeartbeat = true;
        });
      }, this.config.pingIntervalMs);
    };

    sock.onopen = () => {
      if (!this.isCurrent(accountId, gen) || this.socket !== sock) {
        try {
          sock.close(WS_CLOSE_NORMAL, "stale_socket");
        } catch {
          // ignore
        }
        return;
      }
      opened = true;
      connectedAtMs = this.clockMs();
      this.handshakeRefreshUsed = false;
      this.setState("connected", accountId);
      startHeartbeat();
    };

    sock.onmessage = (ev) => {
      if (!this.isCurrent(accountId, gen) || this.socket !== sock) return;
      if (typeof ev.data !== "string" || ev.data.length === 0) return;

      const parsed = parseCloudLinkServerFrame(accountId, ev.data);
      switch (parsed.kind) {
        case "pong":
          receivedActivity = true;
          this.clearPongWait();
          break;
        case "ping":
          receivedActivity = true;
          this.clearPongWait();
          try {
            sock.send(PONG_FRAME);
          } catch {
            // Socket error will trigger close/reconnect.
          }
          break;
        case "event":
          receivedActivity = true;
          this.clearPongWait();
          void this.handleServerEvent(accountId, gen, parsed.event);
          break;
        case "ignored":
          break;
      }
    };

    sock.onerror = () => {
      // Browser WebSockets always fire `onclose` after `onerror`; reconnect logic lives in `onclose`.
    };

    sock.onclose = (closeEv) => {
      if (handledClose) return;
      handledClose = true;
      if (this.socket === sock) {
        this.socket = null;
      }
      this.clearTimers();

      if (!this.isCurrent(accountId, gen)) return;
      this.setState("disconnected", accountId);

      const code = closeEv?.code ?? 1006;
      const reason = typeof closeEv?.reason === "string" ? closeEv.reason : "";

      if (
        opened &&
        !closedByHeartbeat &&
        this.clockMs() - connectedAtMs >= this.config.minStableConnectionMs
      ) {
        this.backoffAttempt = 0;
      } else if (opened && closedByHeartbeat && receivedActivity) {
        this.backoffAttempt = 0;
      }

      void this.handleCloseRecovery(accountId, gen, {
        opened,
        code,
        reason,
        alreadyForcedRefresh: forceTokenRefresh,
      });
    };
  }

  private sendPing(
    sock: CloudWebSocketLike,
    gen: number,
    onHeartbeatTimeout?: () => void,
  ): void {
    if (this.generation !== gen || this.socket !== sock) return;
    if (sock.readyState !== WS_READY_OPEN) return;

    this.clearPongWait();
    this.waitingForPong = true;
    try {
      sock.send(PING_FRAME);
    } catch {
      this.waitingForPong = false;
      onHeartbeatTimeout?.();
      try {
        sock.close(WS_CLOSE_CLIENT_HEARTBEAT_TIMEOUT, "ping_send_failed");
      } catch {
        // ignore
      }
      return;
    }

    const pongTimeoutMs = Math.max(1, this.config.pongTimeoutMs);
    this.pongTimer = setTimeout(() => {
      if (this.generation !== gen || this.socket !== sock || !this.waitingForPong) {
        return;
      }
      this.waitingForPong = false;
      onHeartbeatTimeout?.();
      console.warn(
        `[CloudLink] Heartbeat pong timed out after ${pongTimeoutMs}ms; reconnecting`,
      );
      try {
        sock.close(WS_CLOSE_CLIENT_HEARTBEAT_TIMEOUT, "heartbeat_timeout");
      } catch {
        // ignore
      }
    }, pongTimeoutMs);
  }

  private clearPongWait(): void {
    this.waitingForPong = false;
    if (this.pongTimer !== null) {
      clearTimeout(this.pongTimer);
      this.pongTimer = null;
    }
  }

  private async handleServerEvent(
    accountId: string,
    gen: number,
    event: CloudLinkEvent,
  ): Promise<void> {
    if (!this.isCurrent(accountId, gen)) return;

    if (event.type === "plan") {
      const refreshRes = await this.session.handleExternalPlanChanged(
        event.rawPlan ?? event.plan,
      );
      if (!this.isCurrent(accountId, gen)) return;
      if (!refreshRes.ok && refreshRes.kind === "signed_out") {
        this.stop();
        return;
      }
      await this.session.refreshAccount().catch(() => {});
    } else if (event.type === "device" && event.event === "revoked") {
      const snapshot = await this.session.getSnapshot();
      if (snapshot.deviceId === event.deviceId) {
        const refreshRes = await this.session.forceRefreshAccessToken();
        if (!refreshRes.ok && refreshRes.kind === "signed_out") {
          this.stop();
          return;
        }
      }
    }

    if (!this.isCurrent(accountId, gen)) return;
    try {
      await this.onEvent?.(event);
    } catch (err) {
      console.error("[CloudLink] onEvent handler error:", err);
    }
  }

  private async handleCloseRecovery(
    accountId: string,
    gen: number,
    info: {
      opened: boolean;
      code: number;
      reason: string;
      alreadyForcedRefresh: boolean;
    },
  ): Promise<void> {
    if (!this.isCurrent(accountId, gen)) return;

    // 1. Explicit revocation / auth close (4001 / 4401 / 1008): verify with device-token.
    if (isAuthRevocationClose(info.code, info.reason)) {
      const refresh = await this.session.forceRefreshAccessToken();
      if (!this.isCurrent(accountId, gen)) return;
      if (!refresh.ok && refresh.kind === "signed_out") {
        console.warn(
          `[CloudLink] Device revocation confirmed (${refresh.code}); stopping WebSocket`,
        );
        this.stop();
        return;
      }
      if (
        info.code === WS_CLOSE_DEVICE_REVOKED &&
        (info.reason === "device_revoked" || info.reason === "account_deleted")
      ) {
        await this.session.handleExternalDeviceRevoked(info.reason);
        this.stop();
        return;
      }
    }

    // 2. Handshake failure before `open` (e.g. HTTP 401 from expired JWT):
    //    force at most ONE single-flight device-token renewal and immediate retry per
    //    disconnect cycle; subsequent handshake failures fall through to exponential backoff.
    if (!info.opened && !info.alreadyForcedRefresh && !this.handshakeRefreshUsed) {
      this.handshakeRefreshUsed = true;
      const refresh = await this.session.forceRefreshAccessToken();
      if (!this.isCurrent(accountId, gen)) return;
      if (!refresh.ok && refresh.kind === "signed_out") {
        console.warn(
          `[CloudLink] Stopping after handshake auth rejection (${refresh.code})`,
        );
        this.stop();
        return;
      }
      if (refresh.ok) {
        void this.connectOnce(accountId, gen, false);
        return;
      }
      const retryAfter =
        refresh.kind === "failed" ? refresh.failure.retryAfterSeconds : null;
      this.scheduleReconnect(accountId, gen, retryAfter);
      return;
    }

    // 3. Standard reconnect with capped exponential backoff + jitter.
    this.scheduleReconnect(accountId, gen, null);
  }

  private scheduleReconnect(
    accountId: string,
    gen: number,
    retryAfterSeconds: number | null,
  ): void {
    if (!this.isCurrent(accountId, gen)) return;
    this.backoffAttempt += 1;
    const delayMs = this.computeBackoffDelayMs(
      this.backoffAttempt,
      retryAfterSeconds,
    );
    if (this.reconnectTimer !== null) {
      clearTimeout(this.reconnectTimer);
    }
    this.reconnectTimer = setTimeout(() => {
      this.reconnectTimer = null;
      if (!this.isCurrent(accountId, gen)) return;
      void this.connectOnce(accountId, gen, false);
    }, delayMs);
  }
}
