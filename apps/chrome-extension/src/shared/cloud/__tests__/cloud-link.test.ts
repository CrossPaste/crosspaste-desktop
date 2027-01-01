import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  CloudDeviceIdentityProvider,
  CloudDeviceKey,
  CloudLink,
  CloudSession,
  InMemoryCloudContentKeyStore,
  InMemoryCloudSessionStore,
  InMemoryDeviceKeyStore,
  PING_FRAME,
  PONG_FRAME,
  WS_CLOSE_CLIENT_HEARTBEAT_TIMEOUT,
  WS_CLOSE_DEVICE_REVOKED,
  WS_READY_CONNECTING,
  WS_READY_OPEN,
  cloudOk,
  cloudSignedOut,
  parseCloudLinkServerFrame,
  type CloudAuthClient,
  type CloudLinkEvent,
  type CloudLinkState,
  type CloudWebSocketLike,
} from "../index";

class FakeWebSocket implements CloudWebSocketLike {
  readyState = WS_READY_CONNECTING;
  readonly url: string;
  readonly sent: string[] = [];
  closedWith: { code?: number; reason?: string } | null = null;
  onopen: ((event: unknown) => void) | null = null;
  onmessage: ((event: { data: unknown }) => void) | null = null;
  onerror: ((event: unknown) => void) | null = null;
  onclose: ((event: { code: number; reason: string; wasClean?: boolean }) => void) | null = null;

  constructor(url: string) {
    this.url = url;
  }

  send(data: string): void {
    this.sent.push(data);
  }

  close(code?: number, reason?: string): void {
    // Enforce WHATWG WebSocket client close code validation (matching real Chromium).
    if (code !== undefined && code !== 1000 && (code < 3000 || code > 4999)) {
      throw new DOMException(
        `Invalid WebSocket client close code: ${code}`,
        "InvalidAccessError",
      );
    }
    this.closedWith = { code, reason };
    this.readyState = 3;
    this.onclose?.({ code: code ?? 1000, reason: reason ?? "", wasClean: true });
  }

  simulateOpen(): void {
    this.readyState = WS_READY_OPEN;
    this.onopen?.({});
  }

  simulateMessage(data: unknown): void {
    this.onmessage?.({ data: typeof data === "string" ? data : JSON.stringify(data) });
  }

  simulateClose(code: number, reason = "", wasClean = false): void {
    this.readyState = 3;
    this.onclose?.({ code, reason, wasClean });
  }
}

async function createReadySession(overrides?: {
  deviceToken?: CloudAuthClient["deviceToken"];
  getAccount?: CloudAuthClient["getAccount"];
}) {
  const key = await CloudDeviceKey.generate(false);
  const keyStore = new InMemoryDeviceKeyStore(key);
  const identityProvider = new CloudDeviceIdentityProvider({
    keyStore,
    getAppInstanceId: async () => "ext-inst-1",
    getDeviceName: async () => "Chrome on macOS",
  });
  let tokenCounter = 1;
  const authClient: CloudAuthClient = {
    baseUrl: "https://api.crosspastecloud.com",
    startEmailCode: vi.fn(),
    verifyEmailCode: vi.fn(),
    deviceToken:
      overrides?.deviceToken ??
      vi.fn(async () =>
        cloudOk({
          accessToken: `jwt-fresh-${++tokenCounter}`,
          expiresIn: 3600,
          plan: "cloud_monthly" as const,
          quota: { storageBytes: 5_000_000_000, maxItemBytes: 104_857_600, retentionDays: 30 },
        }),
      ),
    getAccount:
      overrides?.getAccount ??
      vi.fn(async () =>
        cloudOk({
          accountId: "acc-1",
          identities: [{ provider: "email", subject: "user@example.com" }],
          plan: "cloud_yearly" as const,
          entitlementEndsAt: 2_000_000_000,
          entitlements: ["cloud"],
          quota: { storageBytes: 5_000_000_000, maxItemBytes: 104_857_600, retentionDays: 30 },
          usedBytes: 1234,
          createdAt: 1_700_000_000,
          canDeleteAccount: true,
        }),
      ),
    getContentKey: vi.fn(),
    getDevices: vi.fn(),
    removeDevice: vi.fn(),
  };

  const nowSecs = Math.floor(Date.now() / 1000);
  const sessionStore = new InMemoryCloudSessionStore(
    {
      schemaVersion: 1,
      status: "Ready",
      sessionEpoch: 1,
      accountId: "acc-1",
      deviceId: "dev-ext-1",
      keyFingerprint: key.fingerprint(),
      email: "user@example.com",
      entitlement: {
        plan: "cloud_monthly",
        entitlementEndsAt: null,
        entitlementResolved: true,
        quota: { storageBytes: 5_000_000_000, maxItemBytes: 104_857_600, retentionDays: 30 },
        usedBytes: 0,
      },
      canDeleteAccount: true,
      lastCheckedAt: Date.now(),
      revokedReason: null,
      revokedAt: null,
      resendCooldownUntil: null,
      resendCooldownEmail: null,
      clockOffsetSeconds: 0,
      pendingContentKeyDeletes: [],
      unconfirmedCommit: false,
    },
    {
      schemaVersion: 1,
      sessionEpoch: 1,
      accountId: "acc-1",
      deviceId: "dev-ext-1",
      accessToken: "jwt-initial-1",
      issuedAtSecs: nowSecs,
      expiresAtSecs: nowSecs + 3600,
    },
  );

  const session = new CloudSession({
    client: authClient,
    identityProvider,
    sessionStore,
    contentKeyStore: new InMemoryCloudContentKeyStore(),
  });

  return { session, authClient };
}

async function flushAsyncWork(rounds = 8): Promise<void> {
  for (let i = 0; i < rounds; i++) {
    await new Promise((r) => queueMicrotask(() => r(undefined)));
  }
}

describe("CloudLink MV3 WebSocket lifecycle, heartbeats, 401 refresh, and revocation", () => {
  beforeEach(() => {
    vi.useFakeTimers({ shouldAdvanceTime: false });
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it("parses seq, device, plan, presence snapshot/delta, and ping/pong frames", () => {
    expect(parseCloudLinkServerFrame("acc-1", '{"type":"pong"}')).toEqual({ kind: "pong" });
    expect(parseCloudLinkServerFrame("acc-1", '{"type":"ping"}')).toEqual({ kind: "ping" });
    expect(parseCloudLinkServerFrame("acc-1", '{"type":"seq","seq":42}')).toEqual({
      kind: "event",
      event: { type: "seq", accountId: "acc-1", seq: 42 },
    });
    expect(
      parseCloudLinkServerFrame(
        "acc-1",
        '{"type":"presence","onlineDeviceIds":["d1","d2"],"onlineAppInstanceIds":["a1"]}',
      ),
    ).toEqual({
      kind: "event",
      event: {
        type: "presence_snapshot",
        accountId: "acc-1",
        onlineDeviceIds: ["d1", "d2"],
        onlineAppInstanceIds: ["a1"],
      },
    });
    expect(
      parseCloudLinkServerFrame(
        "acc-1",
        '{"type":"presence","deviceId":"d1","appInstanceId":"a1","online":false,"lastSeenAt":1700000000}',
      ),
    ).toEqual({
      kind: "event",
      event: {
        type: "presence_delta",
        accountId: "acc-1",
        deviceId: "d1",
        appInstanceId: "a1",
        online: false,
        lastSeenAt: 1700000000,
      },
    });
  });

  it("connects with ?token=<jwt>, runs ~25s keepalive ping/pong, handles plan/seq/presence, and reconnects on pong timeout", async () => {
    const { session, authClient } = await createReadySession();
    const sockets: FakeWebSocket[] = [];
    const events: CloudLinkEvent[] = [];
    const states: CloudLinkState[] = [];

    const link = new CloudLink({
      session,
      config: { pingIntervalMs: 25_000, pongTimeoutMs: 5_000, initialBackoffMs: 1_000 },
      jitterFn: () => 0,
      webSocketFactory: (url) => {
        const ws = new FakeWebSocket(url);
        sockets.push(ws);
        return ws;
      },
      onStateChange: (s) => states.push(s),
      onEvent: (e) => {
        events.push(e);
      },
    });

    link.start("acc-1");
    await vi.advanceTimersByTimeAsync(0);

    expect(sockets).toHaveLength(1);
    expect(sockets[0].url).toBe("wss://api.crosspastecloud.com/v1/sync/ws?token=jwt-initial-1");

    sockets[0].simulateOpen();
    expect(link.getState()).toBe("connected");

    // Server ping receives immediate pong.
    sockets[0].simulateMessage({ type: "ping" });
    expect(sockets[0].sent).toContain(PONG_FRAME);

    // Server seq & plan events dispatch; plan event forces JWT + account refresh.
    sockets[0].simulateMessage({ type: "seq", seq: 7 });
    sockets[0].simulateMessage({ type: "plan", plan: "cloud_yearly" });
    await vi.waitFor(() => {
      expect(events.some((e) => e.type === "seq" && e.seq === 7)).toBe(true);
      expect(events.some((e) => e.type === "plan" && e.plan === "cloud_yearly")).toBe(true);
      expect(authClient.deviceToken).toHaveBeenCalledTimes(1);
      expect(authClient.getAccount).toHaveBeenCalledTimes(1);
    });

    // 25s ping fires and gets pong -> socket stays healthy.
    await vi.advanceTimersByTimeAsync(25_000);
    expect(sockets[0].sent).toContain(PING_FRAME);
    sockets[0].simulateMessage({ type: "pong" });
    await vi.advanceTimersByTimeAsync(5_000);
    expect(link.getState()).toBe("connected");

    // Next 25s ping receives NO pong -> tears down with browser-legal close code 4000 and reconnects after 1s backoff.
    await vi.advanceTimersByTimeAsync(20_000);
    await vi.advanceTimersByTimeAsync(5_000);
    expect(sockets[0].closedWith?.code).toBe(WS_CLOSE_CLIENT_HEARTBEAT_TIMEOUT);
    expect(sockets[0].closedWith?.reason).toBe("heartbeat_timeout");
    expect(link.getState()).toBe("disconnected");

    await vi.advanceTimersByTimeAsync(1_000);
    await vi.waitFor(() => {
      expect(sockets).toHaveLength(2);
    });
    expect(sockets[1].url).toContain("token=jwt-fresh-");

    link.stop();
  });

  it("refreshes JWT via single-flight device-token on 401 handshake failure and stops permanently on 4001 device_revoked", async () => {
    const { session, authClient } = await createReadySession();
    const sockets: FakeWebSocket[] = [];

    const link = new CloudLink({
      session,
      jitterFn: () => 0,
      webSocketFactory: (url) => {
        const ws = new FakeWebSocket(url);
        sockets.push(ws);
        return ws;
      },
    });

    link.start("acc-1");
    await vi.advanceTimersByTimeAsync(0);
    expect(sockets).toHaveLength(1);
    expect(sockets[0].url).toContain("token=jwt-initial-1");

    // Simulate HTTP 401 handshake rejection (closes before `open`).
    sockets[0].simulateClose(1006, "", false);
    await flushAsyncWork();

    // Single-flight device-token refresh ran and immediately reconnected with fresh token.
    await vi.waitFor(() => {
      expect(authClient.deviceToken).toHaveBeenCalledTimes(1);
      expect(sockets).toHaveLength(2);
    });
    expect(sockets[1].url).toContain("token=jwt-fresh-2");
    sockets[1].simulateOpen();
    expect(link.getState()).toBe("connected");

    // Now simulate server kicking this revoked device with close code 4001.
    vi.mocked(authClient.deviceToken).mockResolvedValueOnce(
      cloudSignedOut("device_revoked"),
    );
    sockets[1].simulateClose(WS_CLOSE_DEVICE_REVOKED, "device_revoked", true);
    await vi.waitFor(async () => {
      expect(link.getState()).toBe("disconnected");
      expect((await session.getSnapshot()).status).toBe("Revoked");
    });

    // Advancing timers must NOT open any further sockets.
    await vi.advanceTimersByTimeAsync(120_000);
    expect(sockets).toHaveLength(2);
  });

  it("limits handshake token refresh to one immediate retry per disconnect cycle and backs off on consecutive failures", async () => {
    const { session, authClient } = await createReadySession();
    const sockets: FakeWebSocket[] = [];

    const link = new CloudLink({
      session,
      config: { initialBackoffMs: 1_000, maxBackoffMs: 10_000 },
      jitterFn: () => 0,
      webSocketFactory: (url) => {
        const ws = new FakeWebSocket(url);
        sockets.push(ws);
        return ws;
      },
    });

    link.start("acc-1");
    await vi.advanceTimersByTimeAsync(0);
    expect(sockets).toHaveLength(1);

    // 1st handshake failure -> triggers exactly one forced device-token refresh + immediate retry.
    sockets[0].simulateClose(1006, "", false);
    await flushAsyncWork();
    await vi.waitFor(() => {
      expect(authClient.deviceToken).toHaveBeenCalledTimes(1);
      expect(sockets).toHaveLength(2);
    });

    // 2nd consecutive handshake failure (never opened) -> MUST NOT refresh again or reconnect immediately.
    sockets[1].simulateClose(1006, "", false);
    await flushAsyncWork();
    expect(authClient.deviceToken).toHaveBeenCalledTimes(1);
    expect(sockets).toHaveLength(2);

    // Still waiting during initial 1000ms backoff window.
    await vi.advanceTimersByTimeAsync(900);
    expect(sockets).toHaveLength(2);
    expect(authClient.deviceToken).toHaveBeenCalledTimes(1);

    // After 1000ms backoff expires -> 3rd socket opens using cached fresh token; if it also fails,
    // next delay doubles to 2000ms with zero additional token refresh loop.
    await vi.advanceTimersByTimeAsync(150);
    await vi.waitFor(() => {
      expect(sockets).toHaveLength(3);
    });
    expect(authClient.deviceToken).toHaveBeenCalledTimes(1);

    sockets[2].simulateClose(1006, "", false);
    await flushAsyncWork();
    await vi.advanceTimersByTimeAsync(1_500);
    expect(sockets).toHaveLength(3);
    await vi.advanceTimersByTimeAsync(600);
    await vi.waitFor(() => {
      expect(sockets).toHaveLength(4);
    });
    expect(authClient.deviceToken).toHaveBeenCalledTimes(1);

    link.stop();
  });
});
