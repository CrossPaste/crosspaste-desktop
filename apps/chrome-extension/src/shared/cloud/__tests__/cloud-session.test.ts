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
  STORAGE_KEY_CLOUD_SESSION_ROLLBACK,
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
  type CloudSessionStore,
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

  it("blocks stale token refresh and stale GET responses after switching accounts", async () => {
    installChromeStorageMock({ local_app_instance_id: "ext-inst-switch" });
    const nowMs = 1_766_716_800_000;
    const deviceKey = await CloudDeviceKey.generate(false);
    const keyStore = new InMemoryDeviceKeyStore(deviceKey);
    const sessionStore = new ChromeStorageCloudSessionStore();
    const contentKeyStore = new ChromeStorageCloudContentKeyStore();

    let signalRefreshEntered!: () => void;
    const refreshEntered = new Promise<void>((resolve) => {
      signalRefreshEntered = resolve;
    });
    let releaseRefresh!: () => void;
    const releaseRefreshPromise = new Promise<void>((resolve) => {
      releaseRefresh = resolve;
    });

    let signalDevicesEntered!: () => void;
    const devicesEntered = new Promise<void>((resolve) => {
      signalDevicesEntered = resolve;
    });
    let releaseDevices!: () => void;
    const releaseDevicesPromise = new Promise<void>((resolve) => {
      releaseDevices = resolve;
    });

    let activeVerifyAccount = "acc-A";
    let deleteCalled = false;

    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      const method = init?.method ?? "GET";

      if (url.endsWith("/v1/auth/code/verify")) {
        const acc = activeVerifyAccount;
        return jsonResponse(200, {
          accountId: acc,
          deviceId: `dev-${acc}`,
          isNewAccount: false,
          token: {
            accessToken: `jwt-${acc}`,
            expiresIn: acc === "acc-A" ? 30 : 3600,
            plan: "cloud_monthly",
            quota: TEST_QUOTA,
          },
        });
      }
      if (url.endsWith("/v1/account/content-key")) {
        return jsonResponse(200, {
          keyId: "ck_sw",
          algorithm: "AES-256-GCM",
          key: TEST_CONTENT_KEY_B64,
          createdAt: 1_766_716_000,
        });
      }
      if (url.endsWith("/v1/account")) {
        const acc = activeVerifyAccount;
        return jsonResponse(200, {
          accountId: acc,
          identities: [{ provider: "email", subject: `${acc}@example.com` }],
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
        signalRefreshEntered();
        await releaseRefreshPromise;
        return jsonResponse(200, {
          accessToken: "jwt-A-refreshed",
          expiresIn: 3600,
          plan: "cloud_monthly",
          quota: TEST_QUOTA,
        });
      }
      if (url.includes("/v1/devices/") && method === "DELETE") {
        deleteCalled = true;
        return new Response(null, { status: 204 });
      }
      if (url.endsWith("/v1/devices") && method === "GET") {
        signalDevicesEntered();
        await releaseDevicesPromise;
        return jsonResponse(200, {
          devices: [
            {
              deviceId: "dev-from-B",
              appInstanceId: "inst-b",
              name: "Old B Device",
              platform: "extension",
              createdAt: 1_766_716_000,
              lastSeenAt: null,
              online: true,
              isCurrent: true,
              isOwner: false,
              canRemove: false,
            },
          ],
          maxDevices: 5,
          canManageDevices: true,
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

    // Sign in as A (short expiry -> triggers device-token refresh when removeDevice runs).
    // Seed state directly with A + expired token so removeDevice hits device-token first.
    await sessionStore.saveState({
      schemaVersion: 1,
      status: "Ready",
      sessionEpoch: 1,
      accountId: "acc-A",
      deviceId: "dev-acc-A",
      keyFingerprint: deviceKey.fingerprint(),
      email: "a@example.com",
      entitlement: {
        plan: "cloud_monthly",
        entitlementEndsAt: null,
        entitlementResolved: true,
        quota: TEST_QUOTA,
        usedBytes: 0,
      },
      canDeleteAccount: true,
      lastCheckedAt: nowMs,
      revokedReason: null,
      revokedAt: null,
      resendCooldownUntil: null,
      resendCooldownEmail: null,
      clockOffsetSeconds: 0,
      pendingContentKeyDeletes: [],
      unconfirmedCommit: false,
    });

    const staleRemovePromise = session.removeDevice("remote-dev-A");
    await refreshEntered;

    // Switch to account B while A's device-token refresh is in flight.
    activeVerifyAccount = "acc-B";
    const switchToB = await session.verifyEmailCode("b@example.com", "chg-B", "123456");
    expect(switchToB.ok).toBe(true);

    // Release A's stale refresh -> must return session_changed and NEVER call DELETE!
    releaseRefresh();
    const staleRemoveRes = await staleRemovePromise;
    expect(staleRemoveRes).toEqual({
      ok: false,
      kind: "signed_out",
      code: "session_changed",
    });
    expect(deleteCalled).toBe(false);

    // Now start GET /v1/devices on account B, switch to account C mid-request ->
    // B's stale response must be rejected as session_changed instead of returning B's devices!
    const staleDevicesPromise = session.refreshDevices();
    await devicesEntered;

    activeVerifyAccount = "acc-C";
    const switchToC = await session.verifyEmailCode("c@example.com", "chg-C", "654321");
    expect(switchToC.ok).toBe(true);

    releaseDevices();
    const staleDevicesRes = await staleDevicesPromise;
    expect(staleDevicesRes).toEqual({
      ok: false,
      kind: "signed_out",
      code: "session_changed",
    });
  });

  it("serializes rapid verifyEmailCode behind signOut local cleanup + DELETE and protects commit cancellation", async () => {
    installChromeStorageMock({ local_app_instance_id: "ext-inst-race" });
    const nowMs = 1_766_716_800_000;
    const deviceKey = await CloudDeviceKey.generate(false);
    const keyStore = new InMemoryDeviceKeyStore(deviceKey);
    const baseStore = new ChromeStorageCloudSessionStore();
    const contentKeyStore = new ChromeStorageCloudContentKeyStore();

    let pauseNextClearToken = false;
    let signalClearPaused!: () => void;
    const clearPaused = new Promise<void>((resolve) => {
      signalClearPaused = resolve;
    });
    let releaseClear!: () => void;
    const clearRelease = new Promise<void>((resolve) => {
      releaseClear = resolve;
    });

    let pauseNextLoadState = false;
    let signalLoadPaused!: () => void;
    const loadPaused = new Promise<void>((resolve) => {
      signalLoadPaused = resolve;
    });
    let releaseLoad!: () => void;
    const loadRelease = new Promise<void>((resolve) => {
      releaseLoad = resolve;
    });

    const wrappedStore: CloudSessionStore = {
      loadState: async () => {
        if (pauseNextLoadState) {
          pauseNextLoadState = false;
          signalLoadPaused();
          await loadRelease;
        }
        return baseStore.loadState();
      },
      saveState: (s) => baseStore.saveState(s),
      loadToken: () => baseStore.loadToken(),
      saveToken: (t) => baseStore.saveToken(t),
      clearToken: () => baseStore.clearToken(),
      saveStateAndToken: async (s, t) => {
        if (pauseNextClearToken && t === null) {
          pauseNextClearToken = false;
          signalClearPaused();
          await clearRelease;
        }
        return baseStore.saveStateAndToken(s, t);
      },
      loadRollback: () => baseStore.loadRollback(),
      stageSignInCommit: (s, t, rb) => baseStore.stageSignInCommit(s, t, rb),
      confirmSignInCommit: (s) => baseStore.confirmSignInCommit(s),
      restoreFromRollback: async (s, t) => {
        if (pauseNextClearToken && t === null) {
          pauseNextClearToken = false;
          signalClearPaused();
          await clearRelease;
        }
        return baseStore.restoreFromRollback(s, t);
      },
    };

    const requestOrder: string[] = [];
    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      const method = init?.method ?? "GET";
      if (url.endsWith("/v1/auth/code/verify")) {
        requestOrder.push("POST /verify");
        return jsonResponse(200, {
          accountId: "acc-race",
          deviceId: "dev-race",
          isNewAccount: false,
          token: {
            accessToken: "jwt-race",
            expiresIn: 3600,
            plan: "cloud_monthly",
            quota: TEST_QUOTA,
          },
        });
      }
      if (url.includes("/v1/devices/") && method === "DELETE") {
        requestOrder.push("DELETE /device");
        return new Response(null, { status: 204 });
      }
      if (url.endsWith("/v1/account/content-key")) {
        return jsonResponse(200, {
          keyId: "ck_race",
          algorithm: "AES-256-GCM",
          key: TEST_CONTENT_KEY_B64,
          createdAt: 1_766_716_000,
        });
      }
      if (url.endsWith("/v1/account")) {
        return jsonResponse(200, {
          accountId: "acc-race",
          identities: [{ provider: "email", subject: "race@example.com" }],
          plan: "cloud_monthly",
          entitlementEndsAt: null,
          entitlements: [],
          quota: TEST_QUOTA,
          usedBytes: 0,
          createdAt: 1_766_716_000,
          canDeleteAccount: true,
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
      sessionStore: wrappedStore,
      contentKeyStore,
      clockMs: () => nowMs,
    });

    // 1. Initial sign-in.
    expect((await session.verifyEmailCode("race@example.com", "chg-1", "111111")).ok).toBe(true);
    requestOrder.length = 0;

    // 2. Start signOut paused during clearToken(), then immediately start rapid re-login.
    pauseNextClearToken = true;
    const signOutPromise = session.signOut();
    await clearPaused;

    const rapidReloginPromise = session.verifyEmailCode(
      "race@example.com",
      "chg-2",
      "222222",
    );
    releaseClear();

    await signOutPromise;
    const reloginRes = await rapidReloginPromise;
    expect(reloginRes.ok).toBe(true);
    // DELETE must execute strictly BEFORE POST /verify!
    expect(requestOrder).toEqual(["DELETE /device", "POST /verify"]);

    // 3. Sign out cleanly, then test cancellation while loadState() is paused inside commit.
    await session.signOut();
    expect((await session.getSnapshot()).status).toBe("LoggedOut");

    pauseNextLoadState = true;
    const cancelDuringCommitPromise = session.verifyEmailCode(
      "race@example.com",
      "chg-3",
      "333333",
    );
    await loadPaused;
    session.cancelPendingSignIn();
    releaseLoad();

    const cancelledRes = await cancelDuringCommitPromise;
    expect(cancelledRes.ok).toBe(false);
    if (!cancelledRes.ok && cancelledRes.kind === "failed") {
      expect(cancelledRes.failure.code).toBe(CloudFailureCode.STALE_SIGN_IN);
    }
    expect((await session.getSnapshot()).status).toBe("LoggedOut");
    expect(await baseStore.loadToken()).toBeNull();
  });

  it("does not cancel a new sign-in when a stale session's device-token returns device_revoked late", async () => {
    installChromeStorageMock({ local_app_instance_id: "ext-inst-rev-race" });
    const nowMs = 1_766_716_800_000;
    const deviceKey = await CloudDeviceKey.generate(false);
    const keyStore = new InMemoryDeviceKeyStore(deviceKey);
    const sessionStore = new ChromeStorageCloudSessionStore();
    const contentKeyStore = new ChromeStorageCloudContentKeyStore();

    let signalOldRefreshEntered!: () => void;
    const oldRefreshEntered = new Promise<void>((resolve) => {
      signalOldRefreshEntered = resolve;
    });
    let releaseOldRefresh!: () => void;
    const oldRefreshRelease = new Promise<void>((resolve) => {
      releaseOldRefresh = resolve;
    });

    let signalNewVerifyEntered!: () => void;
    const newVerifyEntered = new Promise<void>((resolve) => {
      signalNewVerifyEntered = resolve;
    });
    let releaseNewVerify!: () => void;
    const newVerifyRelease = new Promise<void>((resolve) => {
      releaseNewVerify = resolve;
    });

    let deviceTokenCalls = 0;
    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      const method = init?.method ?? "GET";
      if (url.endsWith("/v1/auth/device-token")) {
        deviceTokenCalls += 1;
        if (deviceTokenCalls === 1) {
          signalOldRefreshEntered();
          await oldRefreshRelease;
        }
        return jsonResponse(401, {
          error: { code: "device_revoked", message: "old device revoked" },
        });
      }
      if (url.includes("/v1/devices/") && method === "DELETE") {
        return new Response(null, { status: 204 });
      }
      if (url.endsWith("/v1/auth/code/verify")) {
        signalNewVerifyEntered();
        await newVerifyRelease;
        return jsonResponse(200, {
          accountId: "acc-new",
          deviceId: "dev-new",
          isNewAccount: false,
          token: {
            accessToken: "jwt-new",
            expiresIn: 3600,
            plan: "cloud_monthly",
            quota: TEST_QUOTA,
          },
        });
      }
      if (url.endsWith("/v1/account/content-key")) {
        return jsonResponse(200, {
          keyId: "ck_new",
          algorithm: "AES-256-GCM",
          key: TEST_CONTENT_KEY_B64,
          createdAt: 1_766_716_000,
        });
      }
      if (url.endsWith("/v1/account")) {
        return jsonResponse(200, {
          accountId: "acc-new",
          identities: [{ provider: "email", subject: "new@example.com" }],
          plan: "cloud_monthly",
          entitlementEndsAt: null,
          entitlements: [],
          quota: TEST_QUOTA,
          usedBytes: 0,
          createdAt: 1_766_716_000,
          canDeleteAccount: true,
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

    // Seed old session with no cached JWT so getValidAccessToken hits device-token.
    await sessionStore.saveState({
      schemaVersion: 1,
      status: "Ready",
      sessionEpoch: 1,
      accountId: "acc-old",
      deviceId: "dev-old",
      keyFingerprint: deviceKey.fingerprint(),
      email: "old@example.com",
      entitlement: {
        plan: "cloud_monthly",
        entitlementEndsAt: null,
        entitlementResolved: true,
        quota: TEST_QUOTA,
        usedBytes: 0,
      },
      canDeleteAccount: true,
      lastCheckedAt: nowMs,
      revokedReason: null,
      revokedAt: null,
      resendCooldownUntil: null,
      resendCooldownEmail: null,
      clockOffsetSeconds: 0,
      pendingContentKeyDeletes: [],
      unconfirmedCommit: false,
    });

    const oldRefreshPromise = session.getValidAccessToken(true);
    await oldRefreshEntered;

    // User signs out and starts a brand-new login while old device-token is still in flight.
    await session.signOut();
    const newLoginPromise = session.verifyEmailCode("new@example.com", "chg-new", "999999");
    await newVerifyEntered;

    // Old device-token resolves late with device_revoked -> MUST NOT cancel new login!
    releaseOldRefresh();
    const oldRefreshRes = await oldRefreshPromise;
    expect(oldRefreshRes).toEqual({
      ok: false,
      kind: "signed_out",
      code: "session_changed",
    });

    releaseNewVerify();
    const newLoginRes = await newLoginPromise;
    expect(newLoginRes.ok).toBe(true);
    expect((await session.getSnapshot()).status).toBe("Ready");
    expect((await session.getSnapshot()).accountId).toBe("acc-new");
  });

  it("retries failed content-key deletions on subsequent wakeup without deleting re-logged-in account keys", async () => {
    const { backing } = installChromeStorageMock({
      local_app_instance_id: "ext-inst-retry-del",
    });
    const nowMs = 1_766_716_800_000;
    const deviceKey = await CloudDeviceKey.generate(false);
    const keyStore = new InMemoryDeviceKeyStore(deviceKey);
    const sessionStore = new ChromeStorageCloudSessionStore();
    const contentKeyStore = new ChromeStorageCloudContentKeyStore();

    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url.endsWith("/v1/auth/code/verify")) {
        return jsonResponse(200, {
          accountId: "acc-retry-del",
          deviceId: "dev-retry-del",
          isNewAccount: false,
          token: {
            accessToken: "jwt-rd",
            expiresIn: 3600,
            plan: "cloud_monthly",
            quota: TEST_QUOTA,
          },
        });
      }
      if (url.endsWith("/v1/account/content-key")) {
        return jsonResponse(200, {
          keyId: "ck_rd",
          algorithm: "AES-256-GCM",
          key: TEST_CONTENT_KEY_B64,
          createdAt: 1_766_716_000,
        });
      }
      if (url.endsWith("/v1/account")) {
        return jsonResponse(200, {
          accountId: "acc-retry-del",
          identities: [{ provider: "email", subject: "rd@example.com" }],
          plan: "cloud_monthly",
          entitlementEndsAt: null,
          entitlements: [],
          quota: TEST_QUOTA,
          usedBytes: 0,
          createdAt: 1_766_716_000,
          canDeleteAccount: true,
        });
      }
      if (url.includes("/v1/devices/") && init?.method === "DELETE") {
        return new Response(null, { status: 204 });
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

    await session.verifyEmailCode("rd@example.com", "chg-rd", "123456");
    const ckKey = contentKeyStorageKey("acc-retry-del");
    expect(backing[ckKey]).toBeDefined();

    // Simulate transient storage failure on content-key remove during signOut().
    let failContentKeyRemove = true;
    vi.spyOn(chrome.storage.local, "remove").mockImplementation(async (keys) => {
      const list = Array.isArray(keys) ? keys : [keys];
      if (failContentKeyRemove && list.some((k) => k === ckKey)) {
        throw new Error("Quota / storage transient failure");
      }
      for (const k of list) {
        delete backing[k];
      }
    });

    const signedOut = await session.signOut();
    expect(signedOut.status).toBe("LoggedOut");
    // Key is still on disk because remove threw, and accountId was recorded for retry.
    expect(backing[ckKey]).toBeDefined();
    expect((await sessionStore.loadState()).pendingContentKeyDeletes).toEqual([
      "acc-retry-del",
    ]);

    // Storage recovers -> next SW wakeup flushes pendingContentKeyDeletes automatically!
    failContentKeyRemove = false;
    await session.restoreOnWakeup();
    expect(backing[ckKey]).toBeUndefined();
    expect((await sessionStore.loadState()).pendingContentKeyDeletes).toEqual([]);

    // Re-login then fail delete again, then re-login BEFORE storage recovers ->
    // pending delete is cancelled so the active account's key is never wiped on recovery!
    await session.verifyEmailCode("rd@example.com", "chg-rd-2", "123456");
    expect(backing[ckKey]).toBeDefined();
    failContentKeyRemove = true;
    await session.signOut();
    expect((await sessionStore.loadState()).pendingContentKeyDeletes).toEqual([
      "acc-retry-del",
    ]);
    await session.verifyEmailCode("rd@example.com", "chg-rd-3", "123456");
    failContentKeyRemove = false;
    await session.restoreOnWakeup();
    expect((await sessionStore.loadState()).pendingContentKeyDeletes).toEqual([]);
    expect(await contentKeyStore.load("acc-retry-del")).not.toBeNull();
  });

  it("enforces HTTP timeout across slow response body streaming", async () => {
    const fetchMock = vi.fn(async () => {
      const slowStream = new ReadableStream<Uint8Array>({
        start(controller) {
          const timer = setTimeout(() => {
            try {
              controller.enqueue(
                new TextEncoder().encode(JSON.stringify({ accountId: "late" })),
              );
              controller.close();
            } catch {
              // Stream already cancelled on timeout.
            }
          }, 120);
          return () => clearTimeout(timer);
        },
        cancel() {
          // Cancelled cleanly on timeout.
        },
      });
      return new Response(slowStream, {
        status: 200,
        headers: { "Content-Type": "application/json" },
      });
    });

    const client = new HttpCloudAuthClient({
      fetchImpl: fetchMock as unknown as typeof fetch,
      timeoutMs: 25,
    });

    const start = Date.now();
    const res = await client.getAccount("jwt-slow");
    const elapsed = Date.now() - start;

    expect(res.ok).toBe(false);
    if (!res.ok && res.kind === "failed") {
      expect(res.failure.status).toBeNull();
      expect(res.failure.message).toBe("request timed out");
    }
    expect(elapsed).toBeLessThan(100);
  });

  it("preserves previous account token on cancelled switch and recovers Account A across full SW restart if rollback fails", async () => {
    const { backing } = installChromeStorageMock({
      local_app_instance_id: "ext-inst-rb",
    });
    const nowMs = 1_766_716_800_000;
    const deviceKey = await CloudDeviceKey.generate(false);
    const keyStore = new InMemoryDeviceKeyStore(deviceKey);
    const baseStore = new ChromeStorageCloudSessionStore();
    const contentKeyStore = new ChromeStorageCloudContentKeyStore();

    let pauseStageWrite = false;
    let failRollbackWrite = false;
    let signalStagePaused!: () => void;
    let stagePaused = new Promise<void>((resolve) => {
      signalStagePaused = resolve;
    });
    let releaseStage!: () => void;
    let stageRelease = new Promise<void>((resolve) => {
      releaseStage = resolve;
    });

    const resetStagePause = () => {
      stagePaused = new Promise<void>((resolve) => {
        signalStagePaused = resolve;
      });
      stageRelease = new Promise<void>((resolve) => {
        releaseStage = resolve;
      });
    };

    const wrappedStore: CloudSessionStore = {
      loadState: () => baseStore.loadState(),
      saveState: (s) => baseStore.saveState(s),
      loadToken: () => baseStore.loadToken(),
      saveToken: (t) => baseStore.saveToken(t),
      clearToken: () => baseStore.clearToken(),
      saveStateAndToken: (s, t) => baseStore.saveStateAndToken(s, t),
      loadRollback: () => baseStore.loadRollback(),
      stageSignInCommit: async (s, t, rb) => {
        if (pauseStageWrite && s.accountId === "acc-B") {
          pauseStageWrite = false;
          await baseStore.stageSignInCommit(s, t, rb);
          signalStagePaused();
          await stageRelease;
          return;
        }
        return baseStore.stageSignInCommit(s, t, rb);
      },
      confirmSignInCommit: (s) => baseStore.confirmSignInCommit(s),
      restoreFromRollback: async (s, t) => {
        if (failRollbackWrite && s.accountId === "acc-A") {
          failRollbackWrite = false;
          throw new Error("simulated rollback write failure");
        }
        return baseStore.restoreFromRollback(s, t);
      },
    };

    let verifyTarget = "acc-A";
    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      const auth = new Headers(init?.headers).get("authorization");
      if (url.endsWith("/v1/auth/code/verify")) {
        const acc = verifyTarget;
        return jsonResponse(200, {
          accountId: acc,
          deviceId: `dev-${acc}`,
          isNewAccount: false,
          token: {
            accessToken: `jwt-${acc}`,
            expiresIn: 3600,
            plan: "cloud_monthly",
            quota: TEST_QUOTA,
          },
        });
      }
      if (url.endsWith("/v1/account/content-key")) {
        return jsonResponse(200, {
          keyId: "ck_rb",
          algorithm: "AES-256-GCM",
          key: TEST_CONTENT_KEY_B64,
          createdAt: 1_766_716_000,
        });
      }
      if (url.endsWith("/v1/account")) {
        return jsonResponse(200, {
          accountId: verifyTarget,
          identities: [{ provider: "email", subject: `${verifyTarget}@example.com` }],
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
        expect(auth).toBe("Bearer jwt-acc-A");
        return jsonResponse(200, {
          devices: [],
          maxDevices: 5,
          canManageDevices: true,
        });
      }
      if (url.endsWith("/v1/auth/device-token")) {
        // Renewal endpoint unavailable -> proves Account A kept its valid JWT!
        return jsonResponse(503, {
          error: { code: "upstream_unavailable", message: "down" },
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
      sessionStore: wrappedStore,
      contentKeyStore,
      clockMs: () => nowMs,
    });

    // Sign in as Account A (persists Account A's session, JWT, and content key).
    expect((await session.verifyEmailCode("a@example.com", "chg-a", "111111")).ok).toBe(true);
    const keyAStorageKey = contentKeyStorageKey("acc-A");
    expect(backing[keyAStorageKey]).toBeDefined();

    // 1. Cancel switch to Account B while staging write is in flight (rollback succeeds) ->
    //    Account A's state, valid JWT, AND content key are preserved even while device-token is down!
    verifyTarget = "acc-B";
    pauseStageWrite = true;
    const switch1 = session.verifyEmailCode("b@example.com", "chg-b1", "222222");
    await stagePaused;
    session.cancelPendingSignIn();
    releaseStage();
    const res1 = await switch1;
    expect(res1.ok).toBe(false);
    if (!res1.ok && res1.kind === "failed") {
      expect(res1.failure.code).toBe(CloudFailureCode.STALE_SIGN_IN);
    }
    expect((await session.getSnapshot()).accountId).toBe("acc-A");
    expect((await session.refreshDevices()).ok).toBe(true);
    expect(backing[keyAStorageKey]).toBeDefined();
    expect(backing[STORAGE_KEY_CLOUD_SESSION_ROLLBACK]).toBeUndefined();

    // 2. Cancel switch to Account B when rollback write fails -> returns SESSION_PERSIST_FAILED
    //    and leaves persisted unconfirmedCommit + cloud_session_rollback on disk.
    resetStagePause();
    pauseStageWrite = true;
    failRollbackWrite = true;
    const switch2 = session.verifyEmailCode("b@example.com", "chg-b2", "333333");
    await stagePaused;
    session.cancelPendingSignIn();
    releaseStage();
    const res2 = await switch2;
    expect(res2.ok).toBe(false);
    if (!res2.ok && res2.kind === "failed") {
      expect(res2.failure.code).toBe(CloudFailureCode.SESSION_PERSIST_FAILED);
    }
    expect(backing[STORAGE_KEY_CLOUD_SESSION_ROLLBACK]).toBeDefined();
    expect(backing[keyAStorageKey]).toBeDefined();

    // 3. Simulate FULL MV3 Service Worker termination and restart with brand-new
    //    CloudSession + fresh ChromeStorageCloudSessionStore + fresh ContentKeyStore!
    //    Must restore Account A (NOT cancelled Account B), keep Account A's JWT usable,
    //    and NEVER delete Account A's local content key!
    const restartedSession = new CloudSession({
      client,
      identityProvider: new CloudDeviceIdentityProvider({ keyStore }),
      sessionStore: new ChromeStorageCloudSessionStore(),
      contentKeyStore: new ChromeStorageCloudContentKeyStore(),
      clockMs: () => nowMs,
    });

    const recovered = await restartedSession.restoreOnWakeup();
    expect(recovered.status).toBe("Ready");
    expect(recovered.accountId).toBe("acc-A");
    expect(recovered.deviceId).toBe("dev-acc-A");
    expect(backing[STORAGE_KEY_CLOUD_SESSION_ROLLBACK]).toBeUndefined();
    expect(backing[keyAStorageKey]).toBeDefined();

    const keyAfterRestart = await restartedSession.getContentKey("ck_rb");
    expect(keyAfterRestart.ok).toBe(true);
    expect((await restartedSession.refreshDevices()).ok).toBe(true);
  });

  it("persists previous account in pendingContentKeyDeletes before deleting during account switch (WAL)", async () => {
    const { backing } = installChromeStorageMock({
      local_app_instance_id: "ext-inst-wal",
    });
    const nowMs = 1_766_716_800_000;
    const deviceKey = await CloudDeviceKey.generate(false);
    const keyStore = new InMemoryDeviceKeyStore(deviceKey);
    const baseStore = new ChromeStorageCloudSessionStore();
    const contentKeyStore = new ChromeStorageCloudContentKeyStore();

    let verifyTarget = "acc-old-wal";
    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.endsWith("/v1/auth/code/verify")) {
        const acc = verifyTarget;
        return jsonResponse(200, {
          accountId: acc,
          deviceId: `dev-${acc}`,
          isNewAccount: false,
          token: {
            accessToken: `jwt-${acc}`,
            expiresIn: 3600,
            plan: "cloud_monthly",
            quota: TEST_QUOTA,
          },
        });
      }
      if (url.endsWith("/v1/account/content-key")) {
        return jsonResponse(200, {
          keyId: `ck_${verifyTarget}`,
          algorithm: "AES-256-GCM",
          key: TEST_CONTENT_KEY_B64,
          createdAt: 1_766_716_000,
        });
      }
      if (url.endsWith("/v1/account")) {
        return jsonResponse(200, {
          accountId: verifyTarget,
          identities: [{ provider: "email", subject: `${verifyTarget}@example.com` }],
          plan: "cloud_monthly",
          entitlementEndsAt: null,
          entitlements: [],
          quota: TEST_QUOTA,
          usedBytes: 0,
          createdAt: 1_766_716_000,
          canDeleteAccount: true,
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
      sessionStore: baseStore,
      contentKeyStore,
      clockMs: () => nowMs,
    });

    // Sign in as acc-old-wal.
    expect((await session.verifyEmailCode("old@example.com", "chg-1", "111111")).ok).toBe(true);
    const oldCkKey = contentKeyStorageKey("acc-old-wal");
    expect(backing[oldCkKey]).toBeDefined();

    // Fail BOTH deleting old account's key AND any follow-up saveState after initial commit.
    let failOldKeyDelete = true;
    vi.spyOn(chrome.storage.local, "remove").mockImplementation(async (keys) => {
      const list = Array.isArray(keys) ? keys : [keys];
      if (failOldKeyDelete && list.some((k) => k === oldCkKey)) {
        throw new Error("storage remove failed");
      }
      for (const k of list) delete backing[k];
    });

    // Switch to acc-new-wal -> first atomic commit ALREADY includes acc-old-wal in pendingContentKeyDeletes!
    verifyTarget = "acc-new-wal";
    expect((await session.verifyEmailCode("new@example.com", "chg-2", "222222")).ok).toBe(true);
    expect((await baseStore.loadState()).pendingContentKeyDeletes).toEqual([
      "acc-old-wal",
    ]);
    expect(backing[oldCkKey]).toBeDefined();

    // Simulate fresh SW restart after storage recovers -> old account's key is cleaned up, new key stays!
    failOldKeyDelete = false;
    const restarted = new CloudSession({
      client,
      identityProvider: new CloudDeviceIdentityProvider({ keyStore }),
      sessionStore: new ChromeStorageCloudSessionStore(),
      contentKeyStore: new ChromeStorageCloudContentKeyStore(),
      clockMs: () => nowMs,
    });
    const restored = await restarted.restoreOnWakeup();
    expect(restored.accountId).toBe("acc-new-wal");
    expect(backing[oldCkKey]).toBeUndefined();
    expect(backing[contentKeyStorageKey("acc-new-wal")]).toBeDefined();
    expect((await baseStore.loadState()).pendingContentKeyDeletes).toEqual([]);
  });

  it("never exposes unconfirmed commits during concurrent reads and preserves rollback on transient storage read failures", async () => {
    const { backing } = installChromeStorageMock({
      local_app_instance_id: "ext-inst-transient",
    });
    const nowMs = 1_766_716_800_000;
    const deviceKey = await CloudDeviceKey.generate(false);
    const keyStore = new InMemoryDeviceKeyStore(deviceKey);
    const baseStore = new ChromeStorageCloudSessionStore();
    const contentKeyStore = new ChromeStorageCloudContentKeyStore();

    let pauseAfterStageWrite = false;
    let failRollbackWrite = false;
    let signalStageWritten!: () => void;
    let stageWritten = new Promise<void>((resolve) => {
      signalStageWritten = resolve;
    });
    let releaseStage!: () => void;
    let stageRelease = new Promise<void>((resolve) => {
      releaseStage = resolve;
    });
    const resetStageGates = () => {
      stageWritten = new Promise<void>((resolve) => {
        signalStageWritten = resolve;
      });
      stageRelease = new Promise<void>((resolve) => {
        releaseStage = resolve;
      });
    };

    const wrappedStore: CloudSessionStore = {
      loadState: () => baseStore.loadState(),
      saveState: (s) => baseStore.saveState(s),
      loadToken: () => baseStore.loadToken(),
      saveToken: (t) => baseStore.saveToken(t),
      clearToken: () => baseStore.clearToken(),
      saveStateAndToken: (s, t) => baseStore.saveStateAndToken(s, t),
      loadRollback: () => baseStore.loadRollback(),
      stageSignInCommit: async (s, t, rb) => {
        await baseStore.stageSignInCommit(s, t, rb);
        if (pauseAfterStageWrite && s.accountId === "acc-B") {
          pauseAfterStageWrite = false;
          signalStageWritten();
          await stageRelease;
        }
      },
      confirmSignInCommit: (s) => baseStore.confirmSignInCommit(s),
      restoreFromRollback: async (s, t) => {
        if (failRollbackWrite && s.accountId === "acc-A") {
          failRollbackWrite = false;
          throw new Error("simulated rollback write failure");
        }
        return baseStore.restoreFromRollback(s, t);
      },
    };

    let verifyTarget = "acc-A";
    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      const auth = new Headers(init?.headers).get("authorization");
      if (url.endsWith("/v1/auth/code/verify")) {
        const acc = verifyTarget;
        return jsonResponse(200, {
          accountId: acc,
          deviceId: `dev-${acc}`,
          isNewAccount: false,
          token: {
            accessToken: `jwt-${acc}`,
            expiresIn: 3600,
            plan: "cloud_monthly",
            quota: TEST_QUOTA,
          },
        });
      }
      if (url.endsWith("/v1/account/content-key")) {
        return jsonResponse(200, {
          keyId: "ck_transient",
          algorithm: "AES-256-GCM",
          key: TEST_CONTENT_KEY_B64,
          createdAt: 1_766_716_000,
        });
      }
      if (url.endsWith("/v1/account")) {
        return jsonResponse(200, {
          accountId: verifyTarget,
          identities: [{ provider: "email", subject: `${verifyTarget}@example.com` }],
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
        expect(auth).toBe("Bearer jwt-acc-A");
        return jsonResponse(200, {
          devices: [],
          maxDevices: 5,
          canManageDevices: true,
        });
      }
      if (url.endsWith("/v1/auth/device-token")) {
        return jsonResponse(503, {
          error: { code: "upstream_unavailable", message: "down" },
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
      sessionStore: wrappedStore,
      contentKeyStore,
      clockMs: () => nowMs,
    });

    expect((await session.verifyEmailCode("a@example.com", "chg-a", "111111")).ok).toBe(true);
    const keyAStorageKey = contentKeyStorageKey("acc-A");
    expect(backing[keyAStorageKey]).toBeDefined();

    // 1. Concurrent getSnapshot() interleaving with staged (unconfirmed) switch to Account B:
    //    must wait for serialization and return confirmed Account A, NEVER exposing Account B!
    verifyTarget = "acc-B";
    pauseAfterStageWrite = true;
    const switchPromise = session.verifyEmailCode("b@example.com", "chg-b1", "222222");
    await stageWritten;

    // Disk currently holds unconfirmed Account B; kick off concurrent snapshot read now.
    let concurrentSnapshotSettled = false;
    const concurrentSnapshotPromise = session.getSnapshot().then((snap) => {
      concurrentSnapshotSettled = true;
      return snap;
    });
    await Promise.resolve();
    await Promise.resolve();
    // Concurrent reader must NOT settle with unconfirmed Account B while commit is in flight.
    expect(concurrentSnapshotSettled).toBe(false);

    session.cancelPendingSignIn();
    releaseStage();

    const [switchRes, concurrentSnap] = await Promise.all([
      switchPromise,
      concurrentSnapshotPromise,
    ]);
    expect(switchRes.ok).toBe(false);
    if (!switchRes.ok && switchRes.kind === "failed") {
      expect(switchRes.failure.code).toBe(CloudFailureCode.STALE_SIGN_IN);
    }
    expect(concurrentSnap.status).toBe("Ready");
    expect(concurrentSnap.accountId).toBe("acc-A");
    expect(backing[keyAStorageKey]).toBeDefined();

    // Leave persisted unconfirmed Account B + valid rollback record on disk (simulating crash).
    resetStageGates();
    pauseAfterStageWrite = true;
    failRollbackWrite = true;
    const crashedSwitch = session.verifyEmailCode("b@example.com", "chg-b2", "333333");
    await stageWritten;
    session.cancelPendingSignIn();
    releaseStage();
    const crashedRes = await crashedSwitch;
    expect(crashedRes.ok).toBe(false);
    if (!crashedRes.ok && crashedRes.kind === "failed") {
      expect(crashedRes.failure.code).toBe(CloudFailureCode.SESSION_PERSIST_FAILED);
    }
    const stagedSnapshotOnDisk = structuredClone(backing);

    const readFromBacking = (keys?: string | string[] | null) => {
      if (keys == null) return structuredClone(backing);
      const list = typeof keys === "string" ? [keys] : keys;
      const out: Record<string, unknown> = {};
      for (const k of list) {
        if (k in backing) out[k] = structuredClone(backing[k]);
      }
      return out;
    };

    // 2. Fresh SW restart where FIRST chrome.storage.local.get(cloud_session_state) throws:
    //    must reject cleanly without returning Account B or deleting Account A's content key,
    //    and recover Account A + JWT + content key on the next wakeup!
    let failStateGetOnce = true;
    vi.spyOn(chrome.storage.local, "get").mockImplementation((async (
      keys?: string | string[] | null,
    ) => {
      const list =
        typeof keys === "string" ? [keys] : Array.isArray(keys) ? keys : [];
      if (failStateGetOnce && list.includes(STORAGE_KEY_CLOUD_SESSION_STATE)) {
        failStateGetOnce = false;
        throw new Error("transient state read failure");
      }
      return readFromBacking(keys);
    }) as never);

    const restartedAfterStateErr = new CloudSession({
      client,
      identityProvider: new CloudDeviceIdentityProvider({ keyStore }),
      sessionStore: new ChromeStorageCloudSessionStore(),
      contentKeyStore: new ChromeStorageCloudContentKeyStore(),
      clockMs: () => nowMs,
    });
    await expect(restartedAfterStateErr.restoreOnWakeup()).rejects.toThrow(
      "transient state read failure",
    );
    expect(backing[keyAStorageKey]).toBeDefined();
    expect(backing[STORAGE_KEY_CLOUD_SESSION_ROLLBACK]).toBeDefined();

    const recoveredAfterStateErr = await restartedAfterStateErr.restoreOnWakeup();
    expect(recoveredAfterStateErr.status).toBe("Ready");
    expect(recoveredAfterStateErr.accountId).toBe("acc-A");
    expect(backing[keyAStorageKey]).toBeDefined();
    expect(backing[STORAGE_KEY_CLOUD_SESSION_ROLLBACK]).toBeUndefined();
    expect((await restartedAfterStateErr.refreshDevices()).ok).toBe(true);

    // 3. Fresh SW restart where FIRST chrome.storage.local.get(cloud_session_rollback) throws:
    //    must NOT mistake the read error for a missing rollback record or wipe to LoggedOut;
    //    must preserve cloud_session_rollback & token and recover Account A on the next wakeup!
    for (const k of Object.keys(backing)) delete backing[k];
    Object.assign(backing, structuredClone(stagedSnapshotOnDisk));

    let failRollbackGetOnce = true;
    vi.spyOn(chrome.storage.local, "get").mockImplementation((async (
      keys?: string | string[] | null,
    ) => {
      const list =
        typeof keys === "string" ? [keys] : Array.isArray(keys) ? keys : [];
      if (
        failRollbackGetOnce &&
        list.includes(STORAGE_KEY_CLOUD_SESSION_ROLLBACK)
      ) {
        failRollbackGetOnce = false;
        throw new Error("transient rollback read failure");
      }
      return readFromBacking(keys);
    }) as never);

    const restartedAfterRbErr = new CloudSession({
      client,
      identityProvider: new CloudDeviceIdentityProvider({ keyStore }),
      sessionStore: new ChromeStorageCloudSessionStore(),
      contentKeyStore: new ChromeStorageCloudContentKeyStore(),
      clockMs: () => nowMs,
    });
    await expect(restartedAfterRbErr.restoreOnWakeup()).rejects.toThrow(
      "transient rollback read failure",
    );
    // Rollback record, token, and Account A's content key MUST still exist intact!
    expect(backing[STORAGE_KEY_CLOUD_SESSION_ROLLBACK]).toBeDefined();
    expect(backing[STORAGE_KEY_CLOUD_SESSION_TOKEN]).toBeDefined();
    expect(backing[keyAStorageKey]).toBeDefined();

    // CloudResult API calls also surface retryable SESSION_PERSIST_FAILED instead of LoggedOut.
    failRollbackGetOnce = true;
    const devicesDuringErr = await restartedAfterRbErr.refreshDevices();
    expect(devicesDuringErr.ok).toBe(false);
    if (!devicesDuringErr.ok && devicesDuringErr.kind === "failed") {
      expect(devicesDuringErr.failure.code).toBe(
        CloudFailureCode.SESSION_PERSIST_FAILED,
      );
    }
    expect(backing[STORAGE_KEY_CLOUD_SESSION_ROLLBACK]).toBeDefined();

    // Storage recovers -> next wakeup cleanly restores Account A, its JWT, and its content key!
    const recoveredAfterRbErr = await restartedAfterRbErr.restoreOnWakeup();
    expect(recoveredAfterRbErr.status).toBe("Ready");
    expect(recoveredAfterRbErr.accountId).toBe("acc-A");
    expect(backing[STORAGE_KEY_CLOUD_SESSION_ROLLBACK]).toBeUndefined();
    expect(backing[keyAStorageKey]).toBeDefined();
    expect((await restartedAfterRbErr.refreshDevices()).ok).toBe(true);

    // 4. When storage read SUCCEEDS and confirms rollback record is genuinely absent,
    //    safely fall back to LoggedOut without activating Account B or deleting Account A's key.
    for (const k of Object.keys(backing)) delete backing[k];
    Object.assign(backing, structuredClone(stagedSnapshotOnDisk));
    delete backing[STORAGE_KEY_CLOUD_SESSION_ROLLBACK];

    const restartedNoRb = new CloudSession({
      client,
      identityProvider: new CloudDeviceIdentityProvider({ keyStore }),
      sessionStore: new ChromeStorageCloudSessionStore(),
      contentKeyStore: new ChromeStorageCloudContentKeyStore(),
      clockMs: () => nowMs,
    });
    const fallbackSnap = await restartedNoRb.restoreOnWakeup();
    expect(fallbackSnap.status).toBe("LoggedOut");
    expect(fallbackSnap.accountId).toBeNull();
    expect(backing[STORAGE_KEY_CLOUD_SESSION_TOKEN]).toBeUndefined();
    expect(backing[keyAStorageKey]).toBeDefined();
  });
});
