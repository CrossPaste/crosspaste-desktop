/**
 * Authenticated HTTPS client (`CloudSyncClient`) for CrossPaste Cloud clipboard
 * synchronization routes (`crosspaste-cloud/docs/openapi.yaml` & `sync_api.rs`):
 * - `GET /v1/items?after=&limit=`
 * - `GET /v1/items/{itemId}`
 * - `PUT /v1/items/{itemId}`
 * - `PATCH /v1/items/{itemId}/manifest`
 * - `POST /v1/items/{itemId}/complete`
 * - `POST /v1/items/{itemId}/downloads`
 * - `DELETE /v1/items/{itemId}`
 *
 * Every request routes through `CloudSession.withAccessToken()` so valid cached JWTs
 * are reused, HTTP 401 triggers exactly one single-flight `device-token` refresh,
 * and `device_revoked` / `device_unknown` transitions the session to `Revoked`.
 */

import { CLOUD_API_BASE_URL } from "./auth-client";
import type { CloudSession } from "./cloud-session";
import {
  CloudFailureCode,
  cloudFailed,
  cloudOk,
  normalizeCloudItemKind,
  type CloudDownloadTarget,
  type CloudItem,
  type CloudItemCompleteResponse,
  type CloudItemDownloadsResponse,
  type CloudItemPage,
  type CloudItemUpsertRequest,
  type CloudItemUpsertResponse,
  type CloudManifestPatchRequest,
  type CloudManifestPatchResponse,
  type CloudResult,
  type CloudUploadTarget,
} from "./types";
import { isValidCloudItemId } from "./uuidv7";

export const DEFAULT_SYNC_LIST_LIMIT = 100;
export const MAX_SYNC_LIST_LIMIT = 200;
const DEFAULT_SYNC_TIMEOUT_MS = 25_000;

export interface CloudSyncClient {
  readonly baseUrl: string;
  listItems(after: number, limit?: number): Promise<CloudResult<CloudItemPage>>;
  getItem(itemId: string): Promise<CloudResult<CloudItem>>;
  putItem(
    itemId: string,
    request: CloudItemUpsertRequest,
  ): Promise<CloudResult<CloudItemUpsertResponse>>;
  patchItemManifest(
    itemId: string,
    request: CloudManifestPatchRequest,
  ): Promise<CloudResult<CloudManifestPatchResponse>>;
  completeItem(itemId: string): Promise<CloudResult<CloudItemCompleteResponse>>;
  getItemDownloads(
    itemId: string,
  ): Promise<CloudResult<CloudItemDownloadsResponse>>;
  deleteItem(itemId: string): Promise<CloudResult<void>>;
}

export interface HttpCloudSyncClientOptions {
  readonly session: CloudSession;
  readonly baseUrl?: string;
  readonly fetchImpl?: typeof fetch;
  readonly timeoutMs?: number;
  readonly nowMs?: () => number;
}

/** Converts an HTTP(S) CrossPaste Cloud API base URL into its `/v1/sync/ws` WebSocket URL. */
export function buildSyncWebSocketBaseUrl(baseUrl: string): string {
  const trimmed = baseUrl.trim().replace(/\/+$/, "");
  if (/^https:\/\//i.test(trimmed)) {
    return `wss://${trimmed.slice("https://".length)}/v1/sync/ws`;
  }
  if (/^http:\/\//i.test(trimmed)) {
    return `ws://${trimmed.slice("http://".length)}/v1/sync/ws`;
  }
  return `${trimmed}/v1/sync/ws`;
}

export class HttpCloudSyncClient implements CloudSyncClient {
  readonly baseUrl: string;
  private readonly session: CloudSession;
  private readonly fetchImpl: typeof fetch;
  private readonly timeoutMs: number;
  private readonly nowMs: () => number;

  constructor(options: HttpCloudSyncClientOptions) {
    this.session = options.session;
    this.baseUrl = (options.baseUrl ?? CLOUD_API_BASE_URL).replace(/\/+$/, "");
    this.fetchImpl = options.fetchImpl ?? globalThis.fetch.bind(globalThis);
    this.timeoutMs = options.timeoutMs ?? DEFAULT_SYNC_TIMEOUT_MS;
    this.nowMs = options.nowMs ?? Date.now;
  }

  async listItems(
    after: number,
    limit: number = DEFAULT_SYNC_LIST_LIMIT,
  ): Promise<CloudResult<CloudItemPage>> {
    if (
      !Number.isSafeInteger(after) ||
      after < 0 ||
      !Number.isSafeInteger(limit) ||
      limit < 1 ||
      limit > MAX_SYNC_LIST_LIMIT
    ) {
      return cloudFailed({
        status: 400,
        code: CloudFailureCode.INVALID_REQUEST,
        message: `invalid listItems bounds: after=${after}, limit=${limit}`,
      });
    }
    const path = `/v1/items?after=${after}&limit=${limit}`;
    return this.session.withAccessToken((jwt) =>
      this.requestJson(
        "GET items",
        path,
        {
          method: "GET",
          headers: { Authorization: `Bearer ${jwt}` },
        },
        parseCloudItemPage,
      ),
    );
  }

  async getItem(itemId: string): Promise<CloudResult<CloudItem>> {
    if (!isValidCloudItemId(itemId)) {
      return cloudFailed({
        status: 400,
        code: CloudFailureCode.INVALID_REQUEST,
        message: "invalid itemId",
      });
    }
    const path = `/v1/items/${encodeURIComponent(itemId)}`;
    return this.session.withAccessToken((jwt) =>
      this.requestJson(
        "GET item",
        path,
        {
          method: "GET",
          headers: { Authorization: `Bearer ${jwt}` },
        },
        parseCloudItem,
      ),
    );
  }

  async putItem(
    itemId: string,
    request: CloudItemUpsertRequest,
  ): Promise<CloudResult<CloudItemUpsertResponse>> {
    if (!isValidCloudItemId(itemId)) {
      return cloudFailed({
        status: 400,
        code: CloudFailureCode.INVALID_REQUEST,
        message: "invalid itemId",
      });
    }
    const bodyObj: Record<string, unknown> = {
      kind: request.kind,
      keyId: request.keyId,
    };
    if (request.inlineCipher !== undefined && request.inlineCipher !== null) {
      bodyObj.inlineCipher = request.inlineCipher;
    }
    if (request.blobs !== undefined && request.blobs !== null && request.blobs.length > 0) {
      bodyObj.blobs = request.blobs.map((b) => ({
        idx: b.idx,
        cipherSize: b.cipherSize,
      }));
    }
    if (request.createdAt !== undefined) {
      bodyObj.createdAt = request.createdAt;
    }

    const path = `/v1/items/${encodeURIComponent(itemId)}`;
    const body = JSON.stringify(bodyObj);
    return this.session.withAccessToken((jwt) =>
      this.requestJson(
        "PUT item",
        path,
        {
          method: "PUT",
          headers: {
            Authorization: `Bearer ${jwt}`,
            "Content-Type": "application/json",
          },
          body,
        },
        parseCloudItemUpsertResponse,
      ),
    );
  }

  async patchItemManifest(
    itemId: string,
    request: CloudManifestPatchRequest,
  ): Promise<CloudResult<CloudManifestPatchResponse>> {
    if (!isValidCloudItemId(itemId)) {
      return cloudFailed({
        status: 400,
        code: CloudFailureCode.INVALID_REQUEST,
        message: "invalid itemId",
      });
    }
    const path = `/v1/items/${encodeURIComponent(itemId)}/manifest`;
    const body = JSON.stringify({
      expectedSeq: request.expectedSeq,
      keyId: request.keyId,
      inlineCipher: request.inlineCipher,
    });
    return this.session.withAccessToken((jwt) =>
      this.requestJson(
        "PATCH item manifest",
        path,
        {
          method: "PATCH",
          headers: {
            Authorization: `Bearer ${jwt}`,
            "Content-Type": "application/json",
          },
          body,
        },
        parseCloudManifestPatchResponse,
      ),
    );
  }

  async completeItem(
    itemId: string,
  ): Promise<CloudResult<CloudItemCompleteResponse>> {
    if (!isValidCloudItemId(itemId)) {
      return cloudFailed({
        status: 400,
        code: CloudFailureCode.INVALID_REQUEST,
        message: "invalid itemId",
      });
    }
    const path = `/v1/items/${encodeURIComponent(itemId)}/complete`;
    return this.session.withAccessToken((jwt) =>
      this.requestJson(
        "POST item complete",
        path,
        {
          method: "POST",
          headers: { Authorization: `Bearer ${jwt}` },
        },
        parseCloudItemCompleteResponse,
      ),
    );
  }

  async getItemDownloads(
    itemId: string,
  ): Promise<CloudResult<CloudItemDownloadsResponse>> {
    if (!isValidCloudItemId(itemId)) {
      return cloudFailed({
        status: 400,
        code: CloudFailureCode.INVALID_REQUEST,
        message: "invalid itemId",
      });
    }
    const path = `/v1/items/${encodeURIComponent(itemId)}/downloads`;
    return this.session.withAccessToken((jwt) =>
      this.requestJson(
        "POST item downloads",
        path,
        {
          method: "POST",
          headers: { Authorization: `Bearer ${jwt}` },
        },
        parseCloudItemDownloadsResponse,
      ),
    );
  }

  async deleteItem(itemId: string): Promise<CloudResult<void>> {
    if (!isValidCloudItemId(itemId)) {
      return cloudFailed({
        status: 400,
        code: CloudFailureCode.INVALID_REQUEST,
        message: "invalid itemId",
      });
    }
    const path = `/v1/items/${encodeURIComponent(itemId)}`;
    return this.session.withAccessToken((jwt) =>
      this.requestEmpty("DELETE item", path, {
        method: "DELETE",
        headers: { Authorization: `Bearer ${jwt}` },
      }),
    );
  }

  private async requestJson<T>(
    route: string,
    path: string,
    init: RequestInit,
    parser: (raw: unknown) => T | null,
  ): Promise<CloudResult<T>> {
    return this.sendInner(route, path, init, (bodyText) => {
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
    return this.sendInner(route, path, init, () => undefined);
  }

  private async sendInner<T>(
    route: string,
    path: string,
    init: RequestInit,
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
          `[CloudSyncClient] ${route} network failure: ${isTimeout ? "TimeoutError" : errorName}`,
        );
        return cloudFailed({
          status: null,
          code: null,
          message: isTimeout ? "request timed out" : "network error",
        });
      }

      if (
        response.type === "opaqueredirect" ||
        (response.status >= 300 && response.status < 400)
      ) {
        console.warn(`[CloudSyncClient] ${route} rejected unexpected redirect`);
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
          console.warn(`[CloudSyncClient] ${route} response body timed out`);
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
          console.warn(`[CloudSyncClient] ${route} returned malformed JSON payload`);
          return cloudFailed({
            status,
            code: CloudFailureCode.BAD_RESPONSE,
            message: "malformed response payload",
          });
        }
        return cloudOk(value);
      }

      return parseSyncErrorResponse(route, status, bodyText, retryAfterSeconds);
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

function parseMissingArray(raw: unknown): number[] | undefined {
  if (!Array.isArray(raw)) return undefined;
  const out: number[] = [];
  for (const v of raw) {
    if (typeof v === "number" && Number.isSafeInteger(v) && v >= 0) {
      out.push(v);
    }
  }
  return out;
}

function parseSyncErrorResponse<T>(
  route: string,
  status: number,
  bodyText: string,
  retryAfterSeconds: number | null,
): CloudResult<T> {
  let code: string | null = null;
  let message: string | null = null;
  let missing: number[] | undefined;

  try {
    const parsed = JSON.parse(bodyText) as {
      missing?: unknown;
      error?: { code?: unknown; message?: unknown; missing?: unknown };
    };
    if (parsed && typeof parsed === "object") {
      missing = parseMissingArray(parsed.missing);
      if (parsed.error && typeof parsed.error === "object") {
        if (typeof parsed.error.code === "string") {
          code = parsed.error.code;
        }
        if (typeof parsed.error.message === "string") {
          message = parsed.error.message;
        }
        if (missing === undefined) {
          missing = parseMissingArray(parsed.error.missing);
        }
      }
    }
  } catch {
    // Non-JSON error body.
  }

  if (status === 429 && code === null) {
    code = CloudFailureCode.RATE_LIMITED;
  }

  console.warn(
    `[CloudSyncClient] ${route} failed status=${status} code=${code ?? "none"}`,
  );

  return cloudFailed({
    status,
    code,
    message,
    retryAfterSeconds,
    ...(missing !== undefined ? { missing } : {}),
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

function asSafeInt(raw: unknown, fallback?: number): number | null {
  if (typeof raw === "number" && Number.isSafeInteger(raw)) return raw;
  return fallback !== undefined ? fallback : null;
}

function parseUploadTarget(raw: unknown): CloudUploadTarget | null {
  const obj = asObject(raw);
  if (!obj) return null;
  const idx = asSafeInt(obj.idx);
  const url = asNonEmptyString(obj.url);
  const expiresAt = asSafeInt(obj.expiresAt);
  if (idx === null || idx < 0 || !url || expiresAt === null) return null;

  const headers: Record<string, string> = {};
  const rawHeaders = asObject(obj.headers);
  if (rawHeaders) {
    for (const [k, v] of Object.entries(rawHeaders)) {
      if (typeof v === "string") headers[k] = v;
    }
  }

  return {
    idx,
    method: "PUT",
    url,
    headers,
    expiresAt,
  };
}

function parseCloudItemUpsertResponse(
  raw: unknown,
): CloudItemUpsertResponse | null {
  const obj = asObject(raw);
  if (!obj) return null;
  const itemId = asNonEmptyString(obj.itemId);
  if (!itemId || typeof obj.complete !== "boolean") return null;

  if (obj.complete) {
    const seq = asSafeInt(obj.seq);
    if (seq === null || seq < 0) return null;
    return { itemId, complete: true, seq, uploads: [] };
  }

  const uploads: CloudUploadTarget[] = [];
  if (Array.isArray(obj.uploads)) {
    for (const entry of obj.uploads) {
      const target = parseUploadTarget(entry);
      if (!target) return null;
      uploads.push(target);
    }
  }
  return { itemId, complete: false, seq: null, uploads };
}

function parseCloudItem(raw: unknown): CloudItem | null {
  const obj = asObject(raw);
  if (!obj) return null;
  const itemId = asNonEmptyString(obj.itemId);
  const seq = asSafeInt(obj.seq);
  if (!itemId || seq === null || seq < 0) return null;

  const inlineCipher =
    obj.inlineCipher === null || obj.inlineCipher === undefined
      ? null
      : typeof obj.inlineCipher === "string"
        ? obj.inlineCipher
        : null;

  return {
    itemId,
    seq,
    kind: normalizeCloudItemKind(obj.kind),
    originDeviceId:
      typeof obj.originDeviceId === "string" ? obj.originDeviceId : "",
    ...(typeof obj.originAppInstanceId === "string" &&
    obj.originAppInstanceId.length > 0
      ? { originAppInstanceId: obj.originAppInstanceId }
      : {}),
    keyId: typeof obj.keyId === "string" ? obj.keyId : "",
    cipherSize: Math.max(0, asSafeInt(obj.cipherSize, 0) ?? 0),
    inlineCipher,
    blobCount: Math.max(0, asSafeInt(obj.blobCount, 0) ?? 0),
    createdAt: Math.max(0, asSafeInt(obj.createdAt, 0) ?? 0),
    deleted: Boolean(obj.deleted),
  };
}

function parseCloudItemPage(raw: unknown): CloudItemPage | null {
  const obj = asObject(raw);
  if (!obj || !Array.isArray(obj.items)) return null;
  const nextAfter = asSafeInt(obj.nextAfter);
  if (nextAfter === null || nextAfter < 0) return null;

  const items: CloudItem[] = [];
  for (const entry of obj.items) {
    const parsed = parseCloudItem(entry);
    if (!parsed) return null;
    items.push(parsed);
  }
  return {
    items,
    nextAfter,
    hasMore: Boolean(obj.hasMore),
  };
}

function parseCloudItemCompleteResponse(
  raw: unknown,
): CloudItemCompleteResponse | null {
  const obj = asObject(raw);
  if (!obj) return null;
  const seq = asSafeInt(obj.seq);
  if (seq === null || seq < 0) return null;
  return { seq };
}

function parseDownloadTarget(raw: unknown): CloudDownloadTarget | null {
  const obj = asObject(raw);
  if (!obj) return null;
  const idx = asSafeInt(obj.idx);
  const url = asNonEmptyString(obj.url);
  const cipherSize = asSafeInt(obj.cipherSize);
  const expiresAt = asSafeInt(obj.expiresAt);
  if (
    idx === null ||
    idx < 0 ||
    !url ||
    cipherSize === null ||
    cipherSize < 0 ||
    expiresAt === null
  ) {
    return null;
  }
  return { idx, url, cipherSize, expiresAt };
}

function parseCloudItemDownloadsResponse(
  raw: unknown,
): CloudItemDownloadsResponse | null {
  const obj = asObject(raw);
  if (!obj || !Array.isArray(obj.blobs)) return null;
  const blobs: CloudDownloadTarget[] = [];
  for (const entry of obj.blobs) {
    const target = parseDownloadTarget(entry);
    if (!target) return null;
    blobs.push(target);
  }
  return { blobs };
}

function parseCloudManifestPatchResponse(
  raw: unknown,
): CloudManifestPatchResponse | null {
  const obj = asObject(raw);
  if (!obj) return null;
  const seq = asSafeInt(obj.seq);
  if (seq === null || seq < 0) return null;
  return {
    itemId: typeof obj.itemId === "string" ? obj.itemId : "",
    seq,
  };
}
