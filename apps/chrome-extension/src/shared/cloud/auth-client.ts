/**
 * HTTPS client (`CloudAuthClient`) for CrossPaste Cloud email-code login,
 * ECDSA device-token renewal, account metadata, content-key retrieval, and
 * device management (`crosspaste-cloud/docs/openapi.yaml`).
 *
 * Security invariants:
 * - Strictly email-code login + `platform: "extension"` (no OIDC, no LAN auth).
 * - Never follows HTTP redirects so `Authorization: Bearer` tokens never cross origins.
 * - Never logs JWTs, 6-digit verification codes, or content key material.
 * - Only `POST /v1/auth/device-token` maps `device_revoked` / `device_unknown` to
 *   `signed_out` and `clock_skew` to `clock_skew`.
 */

import { isValidEmail, normalizeEmail } from "./rules";
import { EXTENSION_CLOUD_PLATFORM } from "./target-scope";
import {
  CloudFailureCode,
  cloudClockSkew,
  cloudFailed,
  cloudOk,
  cloudSignedOut,
  normalizeCloudPlan,
  type AccessToken,
  type AuthSessionResponse,
  type CloudAccount,
  type CloudDevice,
  type CloudDeviceList,
  type CloudIdentity,
  type CloudQuota,
  type CloudResult,
  type ContentKeyResponse,
  type DeviceTokenRequest,
  type EmailCodeStartResponse,
  type EmailCodeVerifyRequest,
} from "./types";

export const CLOUD_API_BASE_URL = "https://api.crosspastecloud.com";
const DEFAULT_TIMEOUT_MS = 20_000;
const TERMINAL_DEVICE_CODES = new Set(["device_revoked", "device_unknown"]);
const CLOCK_SKEW_CODE = "clock_skew";

export interface CloudAuthClient {
  readonly baseUrl: string;
  startEmailCode(email: string): Promise<CloudResult<EmailCodeStartResponse>>;
  verifyEmailCode(
    request: EmailCodeVerifyRequest,
  ): Promise<CloudResult<AuthSessionResponse>>;
  deviceToken(request: DeviceTokenRequest): Promise<CloudResult<AccessToken>>;
  getAccount(accessToken: string): Promise<CloudResult<CloudAccount>>;
  getContentKey(accessToken: string): Promise<CloudResult<ContentKeyResponse>>;
  getDevices(accessToken: string): Promise<CloudResult<CloudDeviceList>>;
  removeDevice(
    accessToken: string,
    deviceId: string,
  ): Promise<CloudResult<void>>;
}

export interface HttpCloudAuthClientOptions {
  readonly baseUrl?: string;
  readonly fetchImpl?: typeof fetch;
  readonly timeoutMs?: number;
  readonly nowMs?: () => number;
}

export class HttpCloudAuthClient implements CloudAuthClient {
  readonly baseUrl: string;
  private readonly fetchImpl: typeof fetch;
  private readonly timeoutMs: number;
  private readonly nowMs: () => number;

  constructor(options: HttpCloudAuthClientOptions = {}) {
    this.baseUrl = (options.baseUrl ?? CLOUD_API_BASE_URL).replace(/\/+$/, "");
    this.fetchImpl = options.fetchImpl ?? globalThis.fetch.bind(globalThis);
    this.timeoutMs = options.timeoutMs ?? DEFAULT_TIMEOUT_MS;
    this.nowMs = options.nowMs ?? Date.now;
  }

  async startEmailCode(
    email: string,
  ): Promise<CloudResult<EmailCodeStartResponse>> {
    const normalized = normalizeEmail(email);
    if (!isValidEmail(normalized)) {
      return cloudFailed({
        status: 400,
        code: CloudFailureCode.INVALID_REQUEST,
        message: "invalid email address",
      });
    }
    return this.requestJson(
      "code/start",
      "/v1/auth/code/start",
      {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ email: normalized }),
      },
      false,
      parseEmailCodeStartResponse,
    );
  }

  async verifyEmailCode(
    request: EmailCodeVerifyRequest,
  ): Promise<CloudResult<AuthSessionResponse>> {
    if (request.device.platform !== EXTENSION_CLOUD_PLATFORM) {
      return cloudFailed({
        status: 400,
        code: CloudFailureCode.INVALID_REQUEST,
        message: `extension verify must use platform="${EXTENSION_CLOUD_PLATFORM}"`,
      });
    }
    return this.requestJson(
      "code/verify",
      "/v1/auth/code/verify",
      {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          challengeId: request.challengeId,
          code: request.code,
          device: {
            appInstanceId: request.device.appInstanceId,
            name: request.device.name,
            platform: EXTENSION_CLOUD_PLATFORM,
            signPublicKey: request.device.signPublicKey,
            ...(request.device.clientVersion !== undefined
              ? { clientVersion: request.device.clientVersion }
              : {}),
          },
        }),
      },
      false,
      parseAuthSessionResponse,
    );
  }

  async deviceToken(
    request: DeviceTokenRequest,
  ): Promise<CloudResult<AccessToken>> {
    return this.requestJson(
      "device-token",
      "/v1/auth/device-token",
      {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          deviceId: request.deviceId,
          timestamp: request.timestamp,
          nonce: request.nonce,
          signature: request.signature,
        }),
      },
      true,
      parseAccessToken,
    );
  }

  async getAccount(accessToken: string): Promise<CloudResult<CloudAccount>> {
    return this.requestJson(
      "GET account",
      "/v1/account",
      {
        method: "GET",
        headers: { Authorization: `Bearer ${accessToken}` },
      },
      false,
      parseCloudAccount,
    );
  }

  async getContentKey(
    accessToken: string,
  ): Promise<CloudResult<ContentKeyResponse>> {
    return this.requestJson(
      "GET content-key",
      "/v1/account/content-key",
      {
        method: "GET",
        headers: { Authorization: `Bearer ${accessToken}` },
      },
      false,
      parseContentKeyResponse,
    );
  }

  async getDevices(accessToken: string): Promise<CloudResult<CloudDeviceList>> {
    return this.requestJson(
      "GET devices",
      "/v1/devices",
      {
        method: "GET",
        headers: { Authorization: `Bearer ${accessToken}` },
      },
      false,
      parseCloudDeviceList,
    );
  }

  async removeDevice(
    accessToken: string,
    deviceId: string,
  ): Promise<CloudResult<void>> {
    if (deviceId.trim().length === 0) {
      return cloudFailed({
        status: 400,
        code: CloudFailureCode.INVALID_REQUEST,
        message: "deviceId must not be empty",
      });
    }
    return this.requestEmpty(
      "DELETE device",
      `/v1/devices/${encodeURIComponent(deviceId)}`,
      {
        method: "DELETE",
        headers: { Authorization: `Bearer ${accessToken}` },
      },
    );
  }

  private async requestJson<T>(
    route: string,
    path: string,
    init: RequestInit,
    isDeviceToken: boolean,
    parser: (raw: unknown) => T | null,
  ): Promise<CloudResult<T>> {
    return this.sendInner(route, path, init, isDeviceToken, (bodyText) => {
      let parsed: unknown;
      try {
        parsed = JSON.parse(bodyText);
      } catch {
        return null;
      }
      return parser(parsed);
    });
  }

  private async requestEmpty(
    route: string,
    path: string,
    init: RequestInit,
  ): Promise<CloudResult<void>> {
    return this.sendInner(route, path, init, false, () => undefined);
  }

  private async sendInner<T>(
    route: string,
    path: string,
    init: RequestInit,
    isDeviceToken: boolean,
    parseBody: (bodyText: string) => T | null,
  ): Promise<CloudResult<T>> {
    const controller = new AbortController();
    let timedOut = false;
    const timer = setTimeout(() => {
      timedOut = true;
      controller.abort();
    }, this.timeoutMs);

    try {
      let response: Response;
      try {
        response = await this.fetchImpl(`${this.baseUrl}${path}`, {
          ...init,
          cache: "no-store",
          redirect: "manual",
          signal: controller.signal,
        });
      } catch (err) {
        const errorName = err instanceof Error ? err.name : "NetworkError";
        const isTimeout =
          timedOut || errorName === "AbortError" || controller.signal.aborted;
        console.warn(
          `[CloudAuthClient] ${route} network failure: ${isTimeout ? "TimeoutError" : errorName}`,
        );
        return cloudFailed({
          status: null,
          code: null,
          message: isTimeout ? "request timed out" : "network error",
        });
      }

      // Refuse redirects so Bearer credentials can never be forwarded to another origin.
      if (
        response.type === "opaqueredirect" ||
        (response.status >= 300 && response.status < 400)
      ) {
        console.warn(`[CloudAuthClient] ${route} rejected unexpected redirect`);
        return cloudFailed({
          status: response.status || null,
          code: CloudFailureCode.BAD_RESPONSE,
          message: "unexpected redirect response",
        });
      }

      const status = response.status;
      const retryAfterSeconds = parseRetryAfterHeader(
        response.headers.get("retry-after"),
        this.nowMs(),
      );

      let bodyText = "";
      try {
        bodyText = await readResponseTextWithAbort(response, controller.signal);
      } catch (err) {
        const errorName = err instanceof Error ? err.name : "Error";
        const isTimeout =
          timedOut || errorName === "AbortError" || controller.signal.aborted;
        if (isTimeout) {
          console.warn(`[CloudAuthClient] ${route} response body timed out`);
          return cloudFailed({
            status: null,
            code: null,
            message: "request timed out",
            retryAfterSeconds,
          });
        }
        return cloudFailed({
          status,
          code: null,
          message: "failed to read response body",
          retryAfterSeconds,
        });
      }

      if (status >= 200 && status < 300) {
        const value = parseBody(bodyText);
        if (value === null) {
          console.warn(`[CloudAuthClient] ${route} returned malformed JSON payload`);
          return cloudFailed({
            status,
            code: CloudFailureCode.BAD_RESPONSE,
            message: "malformed response payload",
          });
        }
        return cloudOk(value);
      }

      return parseErrorResponse(
        route,
        status,
        bodyText,
        isDeviceToken,
        retryAfterSeconds,
      );
    } finally {
      clearTimeout(timer);
    }
  }
}

function createAbortError(): Error {
  const err = new Error("request aborted");
  err.name = "AbortError";
  return err;
}

async function readResponseTextWithAbort(
  response: Response,
  signal: AbortSignal,
): Promise<string> {
  if (signal.aborted) {
    void response.body?.cancel().catch(() => {});
    throw createAbortError();
  }
  const textPromise = response.text();
  // Prevent unhandled rejection if abort wins and cancelling the body rejects textPromise.
  void textPromise.catch(() => {});

  let onAbort: (() => void) | null = null;
  const abortPromise = new Promise<never>((_resolve, reject) => {
    onAbort = () => {
      void response.body?.cancel().catch(() => {});
      reject(createAbortError());
    };
    signal.addEventListener("abort", onAbort, { once: true });
  });

  try {
    return await Promise.race([textPromise, abortPromise]);
  } finally {
    if (onAbort) {
      signal.removeEventListener("abort", onAbort);
    }
  }
}

// ─── Error & Header Parsing ─────────────────────────────────────────────

function parseRetryAfterHeader(
  rawHeader: string | null,
  nowMs: number,
): number | null {
  if (!rawHeader) return null;
  const trimmed = rawHeader.trim();
  if (/^\d+$/.test(trimmed)) {
    const secs = Number(trimmed);
    return Number.isSafeInteger(secs) && secs > 0 ? secs : null;
  }
  const targetMs = Date.parse(trimmed);
  if (Number.isFinite(targetMs)) {
    const delta = Math.ceil((targetMs - nowMs) / 1000);
    return delta > 0 ? delta : null;
  }
  return null;
}

function parseErrorResponse<T>(
  route: string,
  status: number,
  bodyText: string,
  isDeviceToken: boolean,
  retryAfterSeconds: number | null,
): CloudResult<T> {
  let code: string | null = null;
  let message: string | null = null;
  let serverTime: number | null = null;

  try {
    const parsed = JSON.parse(bodyText) as {
      error?: { code?: unknown; message?: unknown; serverTime?: unknown };
    };
    if (parsed && typeof parsed.error === "object" && parsed.error !== null) {
      if (typeof parsed.error.code === "string") {
        code = parsed.error.code;
      }
      if (typeof parsed.error.message === "string") {
        message = parsed.error.message;
      }
      if (
        typeof parsed.error.serverTime === "number" &&
        Number.isSafeInteger(parsed.error.serverTime)
      ) {
        serverTime = parsed.error.serverTime;
      }
    }
  } catch {
    // Plain-text / HTML gateway error; keep status & retryAfterSeconds.
  }

  console.warn(
    `[CloudAuthClient] ${route} failed status=${status} code=${code ?? "none"}`,
  );

  if (isDeviceToken && code !== null) {
    if (TERMINAL_DEVICE_CODES.has(code)) {
      return cloudSignedOut(code);
    }
    if (code === CLOCK_SKEW_CODE && serverTime !== null) {
      return cloudClockSkew(serverTime);
    }
  }

  if (status === 429 && code === null) {
    code = CloudFailureCode.RATE_LIMITED;
  }

  return cloudFailed({
    status,
    code,
    message,
    retryAfterSeconds,
  });
}

// ─── Response Parsers ───────────────────────────────────────────────────

function asObject(raw: unknown): Record<string, unknown> | null {
  return raw && typeof raw === "object" && !Array.isArray(raw)
    ? (raw as Record<string, unknown>)
    : null;
}

function asNonEmptyString(raw: unknown): string | null {
  return typeof raw === "string" && raw.length > 0 ? raw : null;
}

function asInt(raw: unknown, fallback?: number): number | null {
  if (typeof raw === "number" && Number.isSafeInteger(raw)) return raw;
  return fallback !== undefined ? fallback : null;
}

function parseQuota(raw: unknown): CloudQuota {
  const obj = asObject(raw);
  if (!obj) {
    return { storageBytes: 0, maxItemBytes: 0, retentionDays: 0 };
  }
  return {
    storageBytes: Math.max(0, asInt(obj.storageBytes, 0) ?? 0),
    maxItemBytes: Math.max(0, asInt(obj.maxItemBytes, 0) ?? 0),
    retentionDays: Math.max(0, asInt(obj.retentionDays, 0) ?? 0),
  };
}

function parseEmailCodeStartResponse(
  raw: unknown,
): EmailCodeStartResponse | null {
  const obj = asObject(raw);
  if (!obj) return null;
  const challengeId = asNonEmptyString(obj.challengeId);
  const retryAfterSeconds = asInt(obj.retryAfterSeconds);
  const expiresInSeconds = asInt(obj.expiresInSeconds);
  if (
    !challengeId ||
    retryAfterSeconds === null ||
    retryAfterSeconds < 0 ||
    expiresInSeconds === null ||
    expiresInSeconds <= 0
  ) {
    return null;
  }
  return { challengeId, retryAfterSeconds, expiresInSeconds };
}

function parseAccessToken(raw: unknown): AccessToken | null {
  const obj = asObject(raw);
  if (!obj) return null;
  const accessToken = asNonEmptyString(obj.accessToken);
  const expiresIn = asInt(obj.expiresIn);
  if (!accessToken || expiresIn === null || expiresIn < 0) return null;
  return {
    accessToken,
    expiresIn,
    plan: normalizeCloudPlan(obj.plan),
    quota: parseQuota(obj.quota),
  };
}

function parseAuthSessionResponse(raw: unknown): AuthSessionResponse | null {
  const obj = asObject(raw);
  if (!obj) return null;
  const accountId = asNonEmptyString(obj.accountId);
  const deviceId = asNonEmptyString(obj.deviceId);
  const token = parseAccessToken(obj.token);
  if (!accountId || !deviceId || !token) return null;
  return {
    accountId,
    deviceId,
    isNewAccount: Boolean(obj.isNewAccount),
    token,
  };
}

function parseCloudAccount(raw: unknown): CloudAccount | null {
  const obj = asObject(raw);
  if (!obj) return null;
  const accountId = asNonEmptyString(obj.accountId);
  if (!accountId) return null;

  const identities: CloudIdentity[] = [];
  if (Array.isArray(obj.identities)) {
    for (const entry of obj.identities) {
      const idObj = asObject(entry);
      if (
        idObj &&
        typeof idObj.provider === "string" &&
        typeof idObj.subject === "string"
      ) {
        identities.push({ provider: idObj.provider, subject: idObj.subject });
      }
    }
  }

  const entitlements: string[] = [];
  if (Array.isArray(obj.entitlements)) {
    for (const entry of obj.entitlements) {
      if (typeof entry === "string") entitlements.push(entry);
    }
  }

  const entitlementEndsAt =
    obj.entitlementEndsAt === null || obj.entitlementEndsAt === undefined
      ? null
      : asInt(obj.entitlementEndsAt);
  if (obj.entitlementEndsAt != null && entitlementEndsAt === null) {
    return null;
  }

  return {
    accountId,
    identities,
    plan: normalizeCloudPlan(obj.plan),
    entitlementEndsAt,
    entitlements,
    quota: parseQuota(obj.quota),
    usedBytes: Math.max(0, asInt(obj.usedBytes, 0) ?? 0),
    createdAt: Math.max(0, asInt(obj.createdAt, 0) ?? 0),
    canDeleteAccount:
      typeof obj.canDeleteAccount === "boolean" ? obj.canDeleteAccount : true,
  };
}

function parseContentKeyResponse(raw: unknown): ContentKeyResponse | null {
  const obj = asObject(raw);
  if (!obj) return null;
  const keyId = asNonEmptyString(obj.keyId);
  const algorithm = asNonEmptyString(obj.algorithm);
  const key = asNonEmptyString(obj.key);
  const createdAt = asInt(obj.createdAt);
  if (!keyId || !algorithm || !key || createdAt === null || createdAt < 0) {
    return null;
  }
  return { keyId, algorithm, key, createdAt };
}

function parseCloudDevice(raw: unknown): CloudDevice | null {
  const obj = asObject(raw);
  if (!obj) return null;
  const deviceId = asNonEmptyString(obj.deviceId);
  const name = asNonEmptyString(obj.name);
  const platform = asNonEmptyString(obj.platform);
  if (!deviceId || !name || !platform) return null;

  const lastSeenAt =
    obj.lastSeenAt === null || obj.lastSeenAt === undefined
      ? null
      : asInt(obj.lastSeenAt);

  return {
    deviceId,
    appInstanceId:
      typeof obj.appInstanceId === "string" ? obj.appInstanceId : "",
    name,
    platform,
    ...(typeof obj.clientVersion === "string"
      ? { clientVersion: obj.clientVersion }
      : {}),
    createdAt: Math.max(0, asInt(obj.createdAt, 0) ?? 0),
    lastSeenAt,
    online: Boolean(obj.online),
    isCurrent: Boolean(obj.isCurrent),
    isOwner: Boolean(obj.isOwner),
    canRemove: Boolean(obj.canRemove),
  };
}

function parseCloudDeviceList(raw: unknown): CloudDeviceList | null {
  const obj = asObject(raw);
  if (!obj || !Array.isArray(obj.devices)) return null;
  const devices: CloudDevice[] = [];
  for (const entry of obj.devices) {
    const parsed = parseCloudDevice(entry);
    if (!parsed) return null;
    devices.push(parsed);
  }
  return {
    devices,
    maxDevices: Math.max(1, asInt(obj.maxDevices, 5) ?? 5),
    canManageDevices:
      typeof obj.canManageDevices === "boolean" ? obj.canManageDevices : true,
  };
}
