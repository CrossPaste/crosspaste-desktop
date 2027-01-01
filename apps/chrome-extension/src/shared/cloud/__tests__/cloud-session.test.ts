import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  CONTENT_KEY_STORAGE_PREFIX,
  ChromeStorageCloudContentKeyStore,
  ChromeStorageCloudSessionStore,
  ChromeStorageDeviceKeyStore,
  CloudDeviceIdentityProvider,
  CloudDeviceKey,
  CloudFailureCode,
  CloudSession,
  EXTENSION_CLOUD_PLATFORM,
  HttpCloudAuthClient,
  InMemoryDeviceKeyStore,
  STORAGE_KEY_CLOUD_SESSION_STATE,
  STORAGE_KEY_CLOUD_SESSION_TOKEN,
  base64Decode,
  base64UrlDecode,
  contentKeyStorageKey,
  derSignatureToRaw,
  deviceProofMessage,
  isValidEmail,
  isValidEmailCode,
  normalizeEmail,
  sanitizeEmailCode,
  utf8Encode,
  type CloudSessionSnapshot,
} from "../index";

function installChromeStorageMock(initial: Record<string, unknown> = {}) {
  const backing: Record<string, unknown> = { ...initial };
  vi.stubGlobal("chrome", {
    storage: {
      local: {
        get: vi.fn(async (keys?: string | string[] | null) => {
          if (keys == null) return { ...backing };
          const list = typeof keys === "string" ? [keys] : keys;
          const out: Record<string, unknown> = {};
          for (const k of list) {
            if (k in backing) out[k] = structuredClone(backing[k]);
          }
          return out;
        }),
        set: vi.fn(async (items: Record<string, unknown>) => {
          for (const [k, v] of Object.entries(items)) {
            backing[k] = structuredClone(v);
          }
        }),
        remove: vi.fn(async (keys: string | string[]) => {
          for (const k of Array.isArray(keys) ? keys : [keys]) {
            delete backing[k];
          }
        }),
      },
    },
    runtime: {
      getPlatformInfo: vi.fn(async () => ({ os: "mac", arch: "arm64" })),
    },
  });
  return { backing };
}

function jsonResponse(
  status: number,
  body: unknown,
  headers: Record<string, string> = {},
): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "Content-Type": "application/json", ...headers },
  });
}

const TEST_CONTENT_KEY_B64 = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";
const TEST_QUOTA = {
  storageBytes: 5_368_709_120,
  maxItemBytes: 104_857_600,
  retentionDays: 30,
};

async function verifyDeviceTokenProof(
  spkiBase64: string,
  body: { deviceId: string; timestamp: number; nonce: string; signature: string },
): Promise<boolean> {
  const key = await crypto.subtle.importKey(
    "spki",
    base64Decode(spkiBase64),
    { name: "ECDSA", namedCurve: "P-256" },
    false,
    ["verify"],
  );
  const raw = derSignatureToRaw(base64UrlDecode(body.signature));
  const msg = deviceProofMessage(body.deviceId, body.timestamp, body.nonce);
  return crypto.subtle.verify(
    { name: "ECDSA", hash: "SHA-256" },
    key,
    raw,
    utf8Encode(msg),
  );
}

describe("email validation and code sanitization rules", () => {
  it("normalizes emails and sanitizes ASCII and localized Unicode digits", () => {
    expect(normalizeEmail("  Alice@Example.COM \n")).toBe("alice@example.com");
    expect(isValidEmail("a@b.c")).toBe(true);
    expect(isValidEmail("a@.c")).toBe(false);
    expect(isValidEmail("a@b.")).toBe(false);
    expect(isValidEmail("not-an-email")).toBe(false);

    expect(sanitizeEmailCode("001234")).toBe("001234");
    expect(sanitizeEmailCode("01-23 45")).toBe("012345");
    expect(sanitizeEmailCode("۰۱۲۳۴۵")).toBe("012345"); // Persian
    expect(sanitizeEmailCode("٠٩٨٧٦٥")).toBe("098765"); // Arabic-Indic
    expect(sanitizeEmailCode("code: ００７-４２０!")).toBe("007420"); // Fullwidth
    expect(isValidEmailCode("007420")).toBe(true);
    expect(isValidEmailCode("00742")).toBe(false);
  });
});

describe("CloudSession MV3 email login, token renewal, clock skew, and revocation", () => {
  beforeEach(() => {
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
  });

  it("runs email login flow with cooldown, 429 mapping, content-key storage, and zero secret leaks", async () => {
    const { backing } = installChromeStorageMock({
      local_app_instance_id: "ext-inst-1",
    });

    let nowMs = 1_766_716_800_000;
    const snapshots: CloudSessionSnapshot[] = [];
    const seenRequests: Array<{ url: string; method: string; body?: unknown; auth?: string | null }> = [];
    const logLines: string[] = [];
    vi.spyOn(console, "log").mockImplementation((...args) => {
      logLines.push(args.map(String).join(" "));
    });
    vi.spyOn(console, "warn").mockImplementation((...args) => {
      logLines.push(args.map(String).join(" "));
    });
    vi.spyOn(console, "error").mockImplementation((...args) => {
      logLines.push(args.map(String).join(" "));
    });

    let startAttempt = 0;
    const SECRET_JWT = "eyJhbGciOiJFUzI1NiJ9.super-secret-jwt-payload.sig";
    const SECRET_CODE = "042918";

    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      const method = init?.method ?? "GET";
      const headers = new Headers(init?.headers);
      const parsedBody =
        typeof init?.body === "string" ? JSON.parse(init.body) : undefined;
      seenRequests.push({
        url,
        method,
        body: parsedBody,
        auth: headers.get("authorization"),
      });

      if (url.endsWith("/v1/auth/code/start")) {
        startAttempt += 1;
        if (startAttempt === 1) {
          return jsonResponse(
            429,
            { error: { code: "rate_limited", message: "too fast" } },
            { "Retry-After": "45" },
          );
        }
        return jsonResponse(200, {
          challengeId: "chg-001",
          retryAfterSeconds: 60,
          expiresInSeconds: 600,
        });
      }

      if (url.endsWith("/v1/auth/code/verify")) {
        return jsonResponse(200, {
          accountId: "acc-1",
          deviceId: "dev-ext-1",
          isNewAccount: false,
          token: {
            accessToken: SECRET_JWT,
            expiresIn: 3600,
            plan: "none",
            quota: TEST_QUOTA,
          },
        });
      }

      if (url.endsWith("/v1/account/content-key")) {
        expect(headers.get("authorization")).toBe(`Bearer ${SECRET_JWT}`);
        return jsonResponse(200, {
          keyId: "ck_01",
          algorithm: "AES-256-GCM",
          key: TEST_CONTENT_KEY_B64,
          createdAt: 1_766_716_000,
        });
      }

      if (url.endsWith("/v1/account")) {
        expect(headers.get("authorization")).toBe(`Bearer ${SECRET_JWT}`);
        return jsonResponse(200, {
          accountId: "acc-1",
          identities: [{ provider: "email", subject: "user@example.com" }],
          plan: "cloud_monthly",
          entitlementEndsAt: 1_769_308_800,
          entitlements: [],
          quota: TEST_QUOTA,
          usedBytes: 12345,
          createdAt: 1_766_000_000,
          canDeleteAccount: true,
        });
      }

      return jsonResponse(404, { error: { code: "not_found", message: "nope" } });
    });

    const keyStore = new ChromeStorageDeviceKeyStore();
    const sessionStore = new ChromeStorageCloudSessionStore();
    const contentKeyStore = new ChromeStorageCloudContentKeyStore();
    const client = new HttpCloudAuthClient({
      fetchImpl: fetchMock as unknown as typeof fetch,
      nowMs: () => nowMs,
    });
    const session = new CloudSession({
      client,
      identityProvider: new CloudDeviceIdentityProvider({ keyStore }),
      sessionStore,
      contentKeyStore,
      clockMs: () => nowMs,
      onSnapshotChanged: (snap) => snapshots.push(snap),
    });

    // Initial state is LoggedOut.
    expect((await session.getSnapshot()).status).toBe("LoggedOut");

    // 1. Server 429 maps Retry-After and persists cooldown.
    const rateLimited = await session.startEmailCode("  USER@Example.com ");
    expect(rateLimited.ok).toBe(false);
    if (!rateLimited.ok && rateLimited.kind === "failed") {
      expect(rateLimited.failure.status).toBe(429);
      expect(rateLimited.failure.code).toBe(CloudFailureCode.RATE_LIMITED);
      expect(rateLimited.failure.retryAfterSeconds).toBe(45);
    }
    expect(seenRequests[0].body).toEqual({ email: "user@example.com" });

    // Immediate retry within cooldown is blocked locally without network call.
    const blockedLocally = await session.startEmailCode("user@example.com");
    expect(blockedLocally.ok).toBe(false);
    expect(fetchMock).toHaveBeenCalledTimes(1);

    // Advance past 45s cooldown -> start succeeds and sets 60s resend cooldown.
    nowMs += 46_000;
    const started = await session.startEmailCode("User@Example.COM");
    expect(started.ok).toBe(true);
    if (started.ok) {
      expect(started.value.challengeId).toBe("chg-001");
      expect(started.value.retryAfterSeconds).toBe(60);
    }

    // 2. Verify code registers device with platform = "extension", fetches content key,
    //    hydrates account, and transitions LoggedOut -> SignedInNoPlan -> Ready.
    const verified = await session.verifyEmailCode(
      "USER@Example.COM",
      "chg-001",
      `042-918`,
    );
    expect(verified.ok).toBe(true);
    if (verified.ok) {
      expect(verified.value.status).toBe("Ready");
      expect(verified.value.accountId).toBe("acc-1");
      expect(verified.value.deviceId).toBe("dev-ext-1");
      expect(verified.value.email).toBe("user@example.com");
      expect(verified.value.entitlement.plan).toBe("cloud_monthly");
      expect(verified.value.entitlement.usedBytes).toBe(12345);
      expect(verified.value.entitlement.entitlementEndsAt).toBe(1_769_308_800);
      expect(verified.value.canDeleteAccount).toBe(true);
    }

    // Verify wire request had fixed platform = "extension" and 91B SPKI public key.
    const verifyReq = seenRequests.find((r) => r.url.endsWith("/v1/auth/code/verify"))!;
    const verifyBody = verifyReq.body as {
      challengeId: string;
      code: string;
      device: { platform: string; signPublicKey: string; appInstanceId: string };
    };
    expect(verifyBody.code).toBe(SECRET_CODE);
    expect(verifyBody.device.platform).toBe(EXTENSION_CLOUD_PLATFORM);
    expect(verifyBody.device.appInstanceId).toBe("ext-inst-1");
    expect(base64Decode(verifyBody.device.signPublicKey).byteLength).toBe(91);

    // Content key was persisted under isolated account-hashed storage key.
    const ckKey = contentKeyStorageKey("acc-1");
    expect(backing[ckKey]).toBeDefined();
    expect(backing[STORAGE_KEY_CLOUD_SESSION_STATE]).toBeDefined();

    // Verify SW restart restores persisted state & content key immediately without re-login.
    const restartedSession = new CloudSession({
      client,
      identityProvider: new CloudDeviceIdentityProvider({
        keyStore: new ChromeStorageDeviceKeyStore(),
      }),
      sessionStore: new ChromeStorageCloudSessionStore(),
      contentKeyStore: new ChromeStorageCloudContentKeyStore(),
      clockMs: () => nowMs,
    });
    const restored = await restartedSession.restoreOnWakeup();
    expect(restored.status).toBe("Ready");
    expect(restored.accountId).toBe("acc-1");
    expect(restored.entitlement.plan).toBe("cloud_monthly");

    const loadedKey = await restartedSession.getContentKey("ck_01");
    expect(loadedKey.ok).toBe(true);
    if (loadedKey.ok) {
      expect(loadedKey.value.keyId).toBe("ck_01");
      expect(loadedKey.value.keyBytes.byteLength).toBe(32);
    }

    // Audit: neither snapshots nor console logs ever expose JWT, OTP code, or content key.
    const serializedSnapshots = JSON.stringify(snapshots);
    const serializedLogs = logLines.join("\n");
    for (const secret of [SECRET_JWT, SECRET_CODE, TEST_CONTENT_KEY_B64]) {
      expect(serializedSnapshots).not.toContain(secret);
      expect(serializedLogs).not.toContain(secret);
    }
  });

  it("coalesces concurrent token refreshes into a single device-token request and heals clock_skew once", async () => {
    installChromeStorageMock({ local_app_instance_id: "ext-inst-2" });

    // Local clock is +900s ahead of server time (outside ±300s skew limit).
    const SERVER_TIME_SECS = 1_766_720_000;
    let nowMs = (SERVER_TIME_SECS + 900) * 1000;

    const deviceKey = await CloudDeviceKey.generate(false);
    const keyStore = new InMemoryDeviceKeyStore(deviceKey);
    const sessionStore = new ChromeStorageCloudSessionStore();
    const contentKeyStore = new ChromeStorageCloudContentKeyStore();

    let deviceTokenCalls = 0;
    const observedNonces: string[] = [];
    const observedTimestamps: number[] = [];

    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      const body = typeof init?.body === "string" ? JSON.parse(init.body) : undefined;

      if (url.endsWith("/v1/auth/code/verify")) {
        return jsonResponse(200, {
          accountId: "acc-skew",
          deviceId: "dev-skew",
          isNewAccount: false,
          token: {
            accessToken: "jwt-initial",
            expiresIn: 60, // Inside 120s proactive refresh lead -> triggers refresh immediately.
            plan: "cloud_yearly",
            quota: TEST_QUOTA,
          },
        });
      }
      if (url.endsWith("/v1/account/content-key")) {
        return jsonResponse(200, {
          keyId: "ck_skew",
          algorithm: "AES-256-GCM",
          key: TEST_CONTENT_KEY_B64,
          createdAt: SERVER_TIME_SECS,
        });
      }
      if (url.endsWith("/v1/account")) {
        return jsonResponse(200, {
          accountId: "acc-skew",
          identities: [{ provider: "email", subject: "skew@example.com" }],
          plan: "cloud_yearly",
          entitlementEndsAt: SERVER_TIME_SECS + 86400,
          entitlements: [],
          quota: TEST_QUOTA,
          usedBytes: 0,
          createdAt: SERVER_TIME_SECS - 100,
          canDeleteAccount: true,
        });
      }
      if (url.endsWith("/v1/auth/device-token")) {
        deviceTokenCalls += 1;
        observedNonces.push(body.nonce);
        observedTimestamps.push(body.timestamp);

        // First call fails clock_skew; server returns authoritative serverTime.
        if (Math.abs(body.timestamp - SERVER_TIME_SECS) > 300) {
          return jsonResponse(401, {
            error: {
              code: "clock_skew",
              message: "timestamp outside the allowed skew",
              serverTime: SERVER_TIME_SECS,
            },
          });
        }

        // Verify DER signature matches server semantics.
        const valid = await verifyDeviceTokenProof(
          deviceKey.publicKeyBase64(),
          body,
        );
        expect(valid).toBe(true);

        return jsonResponse(200, {
          accessToken: "jwt-refreshed-after-skew",
          expiresIn: 3600,
          plan: "cloud_yearly",
          quota: TEST_QUOTA,
        });
      }
      return jsonResponse(404, { error: { code: "not_found", message: "404" } });
    });

    const client = new HttpCloudAuthClient({
      fetchImpl: fetchMock as unknown as typeof fetch,
      nowMs: () => nowMs,
    });
    const session = new CloudSession({
      client,
      identityProvider: new CloudDeviceIdentityProvider({ keyStore }),
      sessionStore,
      contentKeyStore,
      clockMs: () => nowMs,
    });

    // Sign in (expiresIn = 60s < 120s lead, so initial post-login calls already trigger single-flight refresh).
    // Let's test explicit concurrent refresh after setting an expired/near-expiry token!
    const verifyRes = await session.verifyEmailCode(
      "skew@example.com",
      "chg-skew",
      "123456",
    );
    expect(verifyRes.ok).toBe(true);
    // Single-flight clock_skew recovery happened cleanly: 1 skewed + 1 healed retry = 2 calls total.
    expect(deviceTokenCalls).toBe(2);
    expect(observedTimestamps).toEqual([SERVER_TIME_SECS + 900, SERVER_TIME_SECS]);
    expect(observedNonces[0]).not.toBe(observedNonces[1]);

    // Advance clock near expiry (3500s later) and fire 5 concurrent token requests ->
    // persisted clockOffsetSeconds (-900) applies immediately so ONLY 1 network call is made!
    nowMs += 3500 * 1000;
    const serverTimeNow = SERVER_TIME_SECS + 3500;
    fetchMock.mockImplementationOnce(async (_input, init) => {
      deviceTokenCalls += 1;
      const body = JSON.parse(String(init?.body));
      expect(body.timestamp).toBe(serverTimeNow);
      expect(
        await verifyDeviceTokenProof(deviceKey.publicKeyBase64(), body),
      ).toBe(true);
      return jsonResponse(200, {
        accessToken: "jwt-single-flight-2",
        expiresIn: 3600,
        plan: "cloud_yearly",
        quota: TEST_QUOTA,
      });
    });

    const results = await Promise.all([
      session.getValidAccessToken(),
      session.getValidAccessToken(),
      session.getValidAccessToken(),
      session.getValidAccessToken(),
      session.getValidAccessToken(),
    ]);

    expect(deviceTokenCalls).toBe(3);
    for (const res of results) {
      expect(res.ok).toBe(true);
      if (res.ok) {
        expect(res.value.accessToken).toBe("jwt-single-flight-2");
      }
    }
  });

  it("wipes JWT and content keys and enters terminal Revoked state on device_revoked / device_unknown", async () => {
    for (const terminalCode of ["device_revoked", "device_unknown"] as const) {
      const { backing } = installChromeStorageMock({
        local_app_instance_id: "ext-inst-rev",
      });
      const nowMs = 1_766_716_800_000;
      const deviceKey = await CloudDeviceKey.generate(false);
      const keyStore = new InMemoryDeviceKeyStore(deviceKey);
      const sessionStore = new ChromeStorageCloudSessionStore();
      const contentKeyStore = new ChromeStorageCloudContentKeyStore();

      let revokeNow = false;
      const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
        const url = String(input);
        if (url.endsWith("/v1/auth/code/verify")) {
          return jsonResponse(200, {
            accountId: "acc-rev",
            deviceId: "dev-rev",
            isNewAccount: false,
            token: {
              accessToken: "jwt-before-revoke",
              expiresIn: 3600,
              plan: "cloud_monthly",
              quota: TEST_QUOTA,
            },
          });
        }
        if (url.endsWith("/v1/account/content-key")) {
          return jsonResponse(200, {
            keyId: "ck_rev",
            algorithm: "AES-256-GCM",
            key: TEST_CONTENT_KEY_B64,
            createdAt: 1_766_716_000,
          });
        }
        if (url.endsWith("/v1/account")) {
          if (revokeNow) {
            return jsonResponse(401, {
              error: { code: terminalCode, message: "revoked" },
            });
          }
          return jsonResponse(200, {
            accountId: "acc-rev",
            identities: [{ provider: "email", subject: "rev@example.com" }],
            plan: "cloud_monthly",
            entitlementEndsAt: null,
            entitlements: [],
            quota: TEST_QUOTA,
            usedBytes: 0,
            createdAt: 1_766_716_000,
            canDeleteAccount: true,
          });
        }
        if (url.endsWith("/v1/auth/device-token")) {
          return jsonResponse(401, {
            error: { code: terminalCode, message: "gone" },
          });
        }
        return jsonResponse(404, { error: { code: "not_found", message: "404" } });
      });

      const session = new CloudSession({
        client: new HttpCloudAuthClient({
          fetchImpl: fetchMock as unknown as typeof fetch,
          nowMs: () => nowMs,
        }),
        identityProvider: new CloudDeviceIdentityProvider({ keyStore }),
        sessionStore,
        contentKeyStore,
        clockMs: () => nowMs,
      });

      const login = await session.verifyEmailCode("rev@example.com", "chg-1", "654321");
      expect(login.ok).toBe(true);
      expect(backing[STORAGE_KEY_CLOUD_SESSION_TOKEN]).toBeDefined();
      expect(backing[contentKeyStorageKey("acc-rev")]).toBeDefined();

      // Now server revokes this device: GET /v1/account gets 401 -> refreshes device-token -> terminal code.
      revokeNow = true;
      const acctRes = await session.refreshAccount();
      expect(acctRes.ok).toBe(false);
      if (!acctRes.ok) {
        expect(acctRes.kind).toBe("signed_out");
        if (acctRes.kind === "signed_out") {
          expect(acctRes.code).toBe(terminalCode);
        }
      }

      // Persisted state is Revoked; JWT and content key are completely erased.
      const snap = await session.getSnapshot();
      expect(snap.status).toBe("Revoked");
      expect(snap.revokedReason).toBe(terminalCode);
      expect(snap.accountId).toBeNull();
      expect(snap.deviceId).toBeNull();
      expect(backing[STORAGE_KEY_CLOUD_SESSION_TOKEN]).toBeUndefined();
      expect(
        Object.keys(backing).filter((k) => k.startsWith(CONTENT_KEY_STORAGE_PREFIX)),
      ).toEqual([]);
      expect(await contentKeyStore.load("acc-rev")).toBeNull();

      // Dismissing Revoked returns cleanly to LoggedOut.
      const afterDismiss = await session.dismissRevoked();
      expect(afterDismiss.status).toBe("LoggedOut");
      expect(afterDismiss.revokedReason).toBeNull();
    }
  });

  it("handles signOut cleanup + server revoke, SignedInNoPlan transitions, key rotation, and cancelled sign-in", async () => {
    const { backing } = installChromeStorageMock({
      local_app_instance_id: "ext-inst-3",
    });
    const nowMs = 1_766_716_800_000;
    const deviceKey = await CloudDeviceKey.generate(false);
    const keyStore = new InMemoryDeviceKeyStore(deviceKey);
    const sessionStore = new ChromeStorageCloudSessionStore();
    const contentKeyStore = new ChromeStorageCloudContentKeyStore();

    const deletedDeviceIds: string[] = [];

    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      const method = init?.method ?? "GET";

      if (url.endsWith("/v1/auth/code/verify")) {
        return jsonResponse(200, {
          accountId: "acc-3",
          deviceId: "dev-3",
          isNewAccount: true,
          token: {
            accessToken: "jwt-3",
            expiresIn: 3600,
            plan: "none",
            quota: TEST_QUOTA,
          },
        });
      }
      if (url.endsWith("/v1/account/content-key")) {
        return jsonResponse(200, {
          keyId: "ck_3",
          algorithm: "AES-256-GCM",
          key: TEST_CONTENT_KEY_B64,
          createdAt: 1_766_716_000,
        });
      }
      if (url.endsWith("/v1/account")) {
        return jsonResponse(200, {
          accountId: "acc-3",
          identities: [{ provider: "email", subject: "free@example.com" }],
          plan: "none",
          entitlementEndsAt: null,
          entitlements: [],
          quota: TEST_QUOTA,
          usedBytes: 0,
          createdAt: 1_766_716_000,
          canDeleteAccount: true,
        });
      }
      if (url.endsWith("/v1/devices") && method === "GET") {
        return jsonResponse(200, {
          devices: [
            {
              deviceId: "dev-3",
              appInstanceId: "ext-inst-3",
              name: "Chrome on macOS",
              platform: "extension",
              createdAt: 1_766_716_000,
              lastSeenAt: 1_766_716_800,
              online: true,
              isCurrent: true,
              isOwner: false,
              canRemove: false,
            },
          ],
          maxDevices: 5,
          canManageDevices: false,
        });
      }
      if (url.includes("/v1/devices/") && method === "DELETE") {
        deletedDeviceIds.push(decodeURIComponent(url.split("/v1/devices/")[1]));
        return new Response(null, { status: 204 });
      }
      if (url.endsWith("/v1/auth/device-token")) {
        return jsonResponse(200, {
          accessToken: "jwt-3-upgraded",
          expiresIn: 3600,
          plan: "cloud_lifetime",
          quota: TEST_QUOTA,
        });
      }
      return jsonResponse(404, { error: { code: "not_found", message: "404" } });
    });

    const session = new CloudSession({
      client: new HttpCloudAuthClient({
        fetchImpl: fetchMock as unknown as typeof fetch,
        nowMs: () => nowMs,
      }),
      identityProvider: new CloudDeviceIdentityProvider({ keyStore }),
      sessionStore,
      contentKeyStore,
      clockMs: () => nowMs,
    });

    // 1. Mid-flight cancelled sign-in discards stale server response cleanly.
    let signalVerifyEntered!: () => void;
    const verifyEntered = new Promise<void>((resolve) => {
      signalVerifyEntered = resolve;
    });
    let releaseVerify!: () => void;
    const pendingVerify = new Promise<void>((resolve) => {
      releaseVerify = resolve;
    });
    fetchMock.mockImplementationOnce(async () => {
      signalVerifyEntered();
      await pendingVerify;
      return jsonResponse(200, {
        accountId: "acc-stale",
        deviceId: "dev-stale",
        isNewAccount: false,
        token: {
          accessToken: "jwt-stale",
          expiresIn: 3600,
          plan: "cloud_monthly",
          quota: TEST_QUOTA,
        },
      });
    });
    const stalePromise = session.verifyEmailCode(
      "stale@example.com",
      "chg-stale",
      "111111",
    );
    await verifyEntered;
    session.cancelPendingSignIn();
    releaseVerify();
    const staleResult = await stalePromise;
    expect(staleResult.ok).toBe(false);
    if (!staleResult.ok && staleResult.kind === "failed") {
      expect(staleResult.failure.code).toBe(CloudFailureCode.STALE_SIGN_IN);
    }
    expect((await session.getSnapshot()).status).toBe("LoggedOut");

    // 2. Normal login with plan = "none" lands in SignedInNoPlan.
    const login = await session.verifyEmailCode("free@example.com", "chg-3", "111111");
    expect(login.ok).toBe(true);
    expect((await session.getSnapshot()).status).toBe("SignedInNoPlan");

    // List devices works with Bearer JWT.
    const devices = await session.refreshDevices();
    expect(devices.ok).toBe(true);
    if (devices.ok) {
      expect(devices.value.devices[0].platform).toBe("extension");
    }

    // External plan push transitions SignedInNoPlan -> Ready; 402 downgrades back to SignedInNoPlan.
    const upgraded = await session.handleExternalPlanChanged("cloud_lifetime");
    expect(upgraded.ok).toBe(true);
    expect((await session.getSnapshot()).status).toBe("Ready");

    const downgraded = await session.markSubscriptionRequired();
    expect(downgraded.status).toBe("SignedInNoPlan");

    // 3. Explicit signOut wipes local storage/content keys and revokes self on server.
    const signedOut = await session.signOut();
    expect(signedOut.status).toBe("LoggedOut");
    expect(deletedDeviceIds).toEqual(["dev-3"]);
    expect(backing[STORAGE_KEY_CLOUD_SESSION_TOKEN]).toBeUndefined();
    expect(await contentKeyStore.load("acc-3")).toBeNull();

    // 4. Signing-key rotation clears stale session & content key automatically on wakeup.
    const relogin = await session.verifyEmailCode("free@example.com", "chg-4", "222222");
    expect(relogin.ok).toBe(true);
    expect(await contentKeyStore.load("acc-3")).not.toBeNull();

    keyStore.setKey(await CloudDeviceKey.generate(false));
    const afterRotate = await session.restoreOnWakeup();
    expect(afterRotate.status).toBe("LoggedOut");
    expect(backing[STORAGE_KEY_CLOUD_SESSION_TOKEN]).toBeUndefined();
    expect(await contentKeyStore.load("acc-3")).toBeNull();
  });

  it("rejects redirects on HttpCloudAuthClient so Bearer tokens never leak across origins", async () => {
    const fetchMock = vi.fn(async () =>
      new Response(null, { status: 302, headers: { Location: "https://evil.example/" } }),
    );
    const client = new HttpCloudAuthClient({
      fetchImpl: fetchMock as unknown as typeof fetch,
    });
    const res = await client.getAccount("secret-jwt");
    expect(res.ok).toBe(false);
    if (!res.ok && res.kind === "failed") {
      expect(res.failure.code).toBe(CloudFailureCode.BAD_RESPONSE);
    }
    expect(fetchMock).toHaveBeenCalledWith(
      expect.any(String),
      expect.objectContaining({ redirect: "manual" }),
    );
  });

  it("coalesces concurrent HTTP 401 retries onto one device-token refresh and rejects swapped content keys", async () => {
    const { backing } = installChromeStorageMock({
      local_app_instance_id: "ext-inst-401",
    });
    const nowMs = 1_766_716_800_000;
    const deviceKey = await CloudDeviceKey.generate(false);
    const keyStore = new InMemoryDeviceKeyStore(deviceKey);
    const sessionStore = new ChromeStorageCloudSessionStore();
    const contentKeyStore = new ChromeStorageCloudContentKeyStore();

    let refreshCount = 0;
    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      const auth = new Headers(init?.headers).get("authorization");

      if (url.endsWith("/v1/auth/code/verify")) {
        return jsonResponse(200, {
          accountId: "acc-401",
          deviceId: "dev-401",
          isNewAccount: false,
          token: {
            accessToken: "jwt-old",
            expiresIn: 3600,
            plan: "cloud_monthly",
            quota: TEST_QUOTA,
          },
        });
      }
      if (url.endsWith("/v1/account/content-key")) {
        return jsonResponse(200, {
          keyId: "ck_401",
          algorithm: "AES-256-GCM",
          key: TEST_CONTENT_KEY_B64,
          createdAt: 1_766_716_000,
        });
      }
      if (url.endsWith("/v1/account")) {
        return jsonResponse(200, {
          accountId: "acc-401",
          identities: [{ provider: "email", subject: "retry@example.com" }],
          plan: "cloud_monthly",
          entitlementEndsAt: null,
          entitlements: [],
          quota: TEST_QUOTA,
          usedBytes: 0,
          createdAt: 1_766_716_000,
          canDeleteAccount: true,
        });
      }
      if (url.endsWith("/v1/devices")) {
        if (auth === "Bearer jwt-old") {
          return jsonResponse(401, {
            error: { code: "unauthorized", message: "expired" },
          });
        }
        expect(auth).toBe("Bearer jwt-new");
        return jsonResponse(200, {
          devices: [],
          maxDevices: 5,
          canManageDevices: true,
        });
      }
      if (url.endsWith("/v1/auth/device-token")) {
        refreshCount += 1;
        return jsonResponse(200, {
          accessToken: "jwt-new",
          expiresIn: 3600,
          plan: "cloud_monthly",
          quota: TEST_QUOTA,
        });
      }
      return jsonResponse(404, { error: { code: "not_found", message: "404" } });
    });

    const session = new CloudSession({
      client: new HttpCloudAuthClient({
        fetchImpl: fetchMock as unknown as typeof fetch,
        nowMs: () => nowMs,
      }),
      identityProvider: new CloudDeviceIdentityProvider({ keyStore }),
      sessionStore,
      contentKeyStore,
      clockMs: () => nowMs,
    });

    await session.verifyEmailCode("retry@example.com", "chg-401", "123456");

    // Two concurrent requests both receive 401 on jwt-old -> coalesce to ONE device-token refresh.
    const [r1, r2] = await Promise.all([
      session.refreshDevices(),
      session.refreshDevices(),
    ]);
    expect(r1.ok).toBe(true);
    expect(r2.ok).toBe(true);
    expect(refreshCount).toBe(1);

    // Cross-account content key swap is rejected and auto-cleaned by ChromeStorageCloudContentKeyStore.
    const keyA = contentKeyStorageKey("acc-401");
    const keyB = contentKeyStorageKey("acc-other");
    backing[keyB] = structuredClone(backing[keyA]);
    expect(await contentKeyStore.load("acc-other")).toBeNull();
    expect(backing[keyB]).toBeUndefined();
  });
});
