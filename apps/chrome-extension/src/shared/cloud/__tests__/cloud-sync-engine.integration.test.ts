import "fake-indexeddb/auto";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { PasteState, type PasteData } from "@/shared/models/paste-data";
import {
  PasteType,
  PasteTypeInt,
  type ColorPasteItem,
  type HtmlPasteItem,
  type RtfPasteItem,
  type TextPasteItem,
  type UrlPasteItem,
} from "@/shared/models/paste-item";
import { CrossPasteHash } from "@/shared/core";
import { BlobStore } from "@/shared/storage/blob-store";
import { CloudSyncStore } from "@/shared/storage/cloud-sync-store";
import {
  beginClipboardStagingBatch,
  clearLargeMediaFingerprintCache,
  planClipboardFileReads,
  stageLargeClipboardFile,
} from "@/shared/paste/clipboard-staging";
import { collectPasteItems } from "@/shared/paste/paste-collector";
import { CROSSPASTE_DB_NAME, closeCrossPasteDb } from "@/shared/storage/db";
import { PasteStore } from "@/shared/storage/paste-store";
import {
  CLOUD_SYNC_WATCHDOG_ALARM,
  CloudDeviceIdentityProvider,
  CloudDeviceKey,
  CloudFailureCode,
  CloudSession,
  CloudSyncEngine,
  DEFAULT_CHUNK_SIZE_BYTES,
  HttpCloudR2TransferClient,
  HttpCloudSyncClient,
  InMemoryCloudContentKeyStore,
  InMemoryCloudSessionStore,
  InMemoryDeviceKeyStore,
  PAYLOAD_SCHEMA_VERSION,
  base64Decode,
  base64Encode,
  cloudOk,
  computeEncryptedBlobSize,
  createExcludePlatformsScope,
  createIncludeDevicesScope,
  decryptBlobV2Stream,
  decryptPayloadV1,
  encryptBlobV2,
  encryptPayloadV1,
  generateUuidV7,
  prepareBrowserR2PutHeaders,
  sha256Hex,
  sniffImageHeaderDimensions,
  MAX_IMAGE_PIXELS,
  type CloudAuthClient,
  type CloudItemPayloadV1,
  type CloudSyncNotice,
  type CloudThumbnailEncoder,
  type CloudWebSocketLike,
} from "../index";

const CONTENT_KEY_BYTES = new Uint8Array(32).map((_, i) => i + 1);
const CONTENT_KEY_B64 = base64Encode(CONTENT_KEY_BYTES);
const ACCOUNT_ID = "acc-integration-1";
const SELF_DEVICE_ID = "dev-ext-self";
const SELF_APP_ID = "inst-ext-self";
const PEER_DEVICE_ID = "dev-mac-peer";
const PEER_APP_ID = "inst-mac-peer";

// Minimal valid 1x1 JPEG bytes for thumbnail testing.
const TINY_JPEG_BYTES = new Uint8Array([
  0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0x4a, 0x46, 0x49, 0x46, 0x00, 0x01,
  0x01, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0xff, 0xd9,
]);

async function deleteDatabase(name: string): Promise<void> {
  await new Promise<void>((resolve, reject) => {
    const req = indexedDB.deleteDatabase(name);
    req.onsuccess = () => resolve();
    req.onerror = () => reject(req.error);
    req.onblocked = () => resolve();
  });
}

function installChromeMock() {
  const localBacking: Record<string, unknown> = {};
  const sessionBacking: Record<string, unknown> = {};
  const alarms = new Map<string, { name: string; periodInMinutes?: number }>();
  const downloads: Array<{ url: string; filename: string }> = [];

  const makeArea = (backing: Record<string, unknown>) => ({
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
  });

  vi.stubGlobal("chrome", {
    storage: {
      local: makeArea(localBacking),
      session: makeArea(sessionBacking),
    },
    alarms: {
      create: vi.fn(async (name: string, info: { periodInMinutes?: number }) => {
        alarms.set(name, { name, ...info });
      }),
      get: vi.fn(async (name: string) => alarms.get(name)),
      clear: vi.fn(async (name: string) => alarms.delete(name)),
      onAlarm: { addListener: vi.fn() },
    },
    downloads: {
      download: vi.fn(async (opts: { url: string; filename: string }) => {
        downloads.push(opts);
        return downloads.length;
      }),
    },
    runtime: {
      getPlatformInfo: vi.fn(async () => ({ os: "mac", arch: "arm64" })),
    },
  });

  return { localBacking, sessionBacking, alarms, downloads };
}

interface StoredCloudRow {
  itemId: string;
  seq: number | null;
  kind: string;
  originDeviceId: string;
  originAppInstanceId: string;
  keyId: string;
  inlineCipher: string | null;
  blobs: Array<{ idx: number; cipherSize: number; r2Key: string }>;
  createdAt: number;
  deleted: boolean;
}

/**
 * Spec-faithful in-memory simulator of `crosspaste-cloud` (D1 + AccountHub + R2 presigned PUT/GET),
 * enforcing exact `putMatchesExisting`, signed `Content-Length` + `Content-Type` verification,
 * `/complete` R2 HEAD checks (`409 missing[]`), tombstones (`409 item_deleted`), `402`, and `413`.
 */
class MockCrossPasteCloudServer {
  seq = 0;
  readonly items = new Map<string, StoredCloudRow>();
  readonly r2Objects = new Map<string, Uint8Array<ArrayBuffer>>();
  readonly r2PutRequests: Array<{
    url: string;
    contentType: string | null;
    bodyLength: number;
  }> = [];
  nextPutOverride: Response | null = null;
  nextCompleteOverride: Response | null = null;
  failNextR2PutStatus: number | null = null;
  tamperNextR2Get = false;
  plan: "none" | "cloud_monthly" = "cloud_monthly";
  presignCounter = 0;
  putItemIds: string[] = [];
  deleteItemIds: string[] = [];
  onBeforePut?: (itemId: string) => Promise<void> | void;
  onBeforeComplete?: (itemId: string) => Promise<void> | void;

  async publishRemoteItem(params: {
    itemId: string;
    kind: string;
    originDeviceId?: string;
    originAppInstanceId?: string;
    payload: CloudItemPayloadV1;
    blobs?: Array<{ idx: number; cipherBytes: Uint8Array<ArrayBuffer> }>;
  }): Promise<number> {
    const inlineEnc = await encryptPayloadV1(
      CONTENT_KEY_BYTES,
      ACCOUNT_ID,
      params.payload,
      params.itemId,
      true,
    );
    const blobsMeta: StoredCloudRow["blobs"] = [];
    for (const b of params.blobs ?? []) {
      const r2Key = `${ACCOUNT_ID}/${params.itemId}/${b.idx}`;
      this.r2Objects.set(r2Key, b.cipherBytes);
      blobsMeta.push({
        idx: b.idx,
        cipherSize: b.cipherBytes.byteLength,
        r2Key,
      });
    }
    this.seq += 1;
    this.items.set(params.itemId, {
      itemId: params.itemId,
      seq: this.seq,
      kind: params.kind,
      originDeviceId: params.originDeviceId ?? PEER_DEVICE_ID,
      originAppInstanceId: params.originAppInstanceId ?? PEER_APP_ID,
      keyId: "ck-1",
      inlineCipher: base64Encode(inlineEnc),
      blobs: blobsMeta,
      createdAt: Math.floor(Date.now() / 1000),
      deleted: false,
    });
    return this.seq;
  }

  publishRemoteTombstone(itemId: string): number {
    this.seq += 1;
    const existing = this.items.get(itemId);
    for (const b of existing?.blobs ?? []) {
      this.r2Objects.delete(b.r2Key);
    }
    this.items.set(itemId, {
      itemId,
      seq: this.seq,
      kind: existing?.kind ?? "text",
      originDeviceId: PEER_DEVICE_ID,
      originAppInstanceId: PEER_APP_ID,
      keyId: "",
      inlineCipher: null,
      blobs: [],
      createdAt: Math.floor(Date.now() / 1000),
      deleted: true,
    });
    return this.seq;
  }

  createFetch(): typeof fetch {
    return (async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = new URL(typeof input === "string" ? input : input.toString());
      const method = (init?.method ?? "GET").toUpperCase();

      // ─── Simulated R2 presigned PUT / GET ────────────────────────────
      if (url.hostname.endsWith("r2.cloudflarestorage.com")) {
        const r2Key = decodeURIComponent(url.pathname.replace(/^\/crosspaste-cloud-blobs\//, ""));
        if (method === "PUT") {
          if (this.failNextR2PutStatus !== null) {
            const status = this.failNextR2PutStatus;
            this.failNextR2PutStatus = null;
            return new Response("presigned expired", { status });
          }
          const headers = new Headers(init?.headers);
          // Verify browser SigV4 compatibility: Content-Length must NOT be set manually in Headers,
          // Content-Type must match application/octet-stream, and Blob/body size must equal signed size.
          expect(headers.has("content-length")).toBe(false);
          const signedLen = Number(url.searchParams.get("signed-length"));
          const contentType = headers.get("content-type");
          expect(contentType).toBe("application/octet-stream");

          const body = init?.body;
          const bytes =
            body instanceof Blob
              ? new Uint8Array(await body.arrayBuffer())
              : body instanceof Uint8Array
                ? new Uint8Array(body)
                : new Uint8Array(0);
          expect(bytes.byteLength).toBe(signedLen);

          this.r2PutRequests.push({
            url: url.toString(),
            contentType,
            bodyLength: bytes.byteLength,
          });
          this.r2Objects.set(r2Key, bytes);
          return new Response(null, { status: 200 });
        }
        if (method === "GET") {
          const stored = this.r2Objects.get(r2Key);
          if (!stored) return new Response("not found", { status: 404 });
          const out = new Uint8Array(stored);
          if (this.tamperNextR2Get) {
            this.tamperNextR2Get = false;
            out[out.byteLength - 1] ^= 0xff;
          }
          return new Response(out, {
            status: 200,
            headers: { "Content-Type": "application/octet-stream" },
          });
        }
        return new Response("method not allowed", { status: 405 });
      }

      // ─── Simulated CrossPaste Cloud Worker API ───────────────────────
      if (url.pathname === "/v1/items" && method === "GET") {
        const after = Number(url.searchParams.get("after") ?? "0");
        const limit = Number(url.searchParams.get("limit") ?? "100");
        const matching = [...this.items.values()]
          .filter((r) => r.seq !== null && r.seq > after)
          .sort((a, b) => a.seq! - b.seq!);
        const slice = matching.slice(0, limit);
        const hasMore = matching.length > limit;
        const nextAfter =
          slice.length > 0 ? slice[slice.length - 1].seq! : after;
        return jsonRes(200, {
          items: slice.map((r) => ({
            itemId: r.itemId,
            seq: r.seq!,
            kind: r.kind,
            originDeviceId: r.originDeviceId,
            originAppInstanceId: r.originAppInstanceId,
            keyId: r.keyId,
            cipherSize:
              (r.inlineCipher ? base64Decode(r.inlineCipher).byteLength : 0) +
              r.blobs.reduce((s, b) => s + b.cipherSize, 0),
            inlineCipher: r.deleted ? null : r.inlineCipher,
            blobCount: r.blobs.length,
            createdAt: r.createdAt,
            deleted: r.deleted,
          })),
          nextAfter,
          hasMore,
        });
      }

      const itemMatch = /^\/v1\/items\/([^/]+)$/.exec(url.pathname);
      if (itemMatch) {
        const itemId = decodeURIComponent(itemMatch[1]);
        if (method === "PUT") {
          this.putItemIds.push(itemId);
          if (this.onBeforePut) {
            await this.onBeforePut(itemId);
          }
          if (this.nextPutOverride) {
            const resp = this.nextPutOverride;
            this.nextPutOverride = null;
            return resp;
          }
          const existing = this.items.get(itemId);
          if (existing?.deleted) {
            return jsonRes(409, {
              error: { code: "item_deleted", message: "item already deleted" },
            });
          }
          if (this.plan === "none") {
            return jsonRes(402, {
              error: {
                code: "subscription_required",
                message: "active cloud subscription required",
              },
            });
          }
          const body = JSON.parse(String(init?.body ?? "{}")) as {
            kind: string;
            keyId: string;
            inlineCipher?: string | null;
            blobs?: Array<{ idx: number; cipherSize: number }>;
            createdAt?: number;
          };
          const blobs = body.blobs ?? [];
          if (existing) {
            // Enforce crosspaste-cloud putMatchesExisting byte-for-byte check!
            const sameInline = existing.inlineCipher === (body.inlineCipher ?? null);
            const sameBlobs =
              existing.blobs.length === blobs.length &&
              existing.blobs.every(
                (b, i) => b.idx === blobs[i].idx && b.cipherSize === blobs[i].cipherSize,
              );
            if (!sameInline || !sameBlobs || existing.keyId !== body.keyId) {
              return jsonRes(409, {
                error: { code: "conflict", message: "putMatchesExisting mismatch" },
              });
            }
            if (existing.seq !== null) {
              return jsonRes(200, { itemId, complete: true, seq: existing.seq });
            }
            return jsonRes(200, {
              itemId,
              complete: false,
              uploads: existing.blobs.map((b) => this.makeUploadTarget(b)),
            });
          }

          if (blobs.length === 0) {
            this.seq += 1;
            this.items.set(itemId, {
              itemId,
              seq: this.seq,
              kind: body.kind,
              originDeviceId: SELF_DEVICE_ID,
              originAppInstanceId: SELF_APP_ID,
              keyId: body.keyId,
              inlineCipher: body.inlineCipher ?? null,
              blobs: [],
              createdAt: body.createdAt ?? Math.floor(Date.now() / 1000),
              deleted: false,
            });
            return jsonRes(200, { itemId, complete: true, seq: this.seq });
          }

          const blobRows = blobs.map((b) => ({
            idx: b.idx,
            cipherSize: b.cipherSize,
            r2Key: `${ACCOUNT_ID}/${itemId}/${b.idx}`,
          }));
          this.items.set(itemId, {
            itemId,
            seq: null,
            kind: body.kind,
            originDeviceId: SELF_DEVICE_ID,
            originAppInstanceId: SELF_APP_ID,
            keyId: body.keyId,
            inlineCipher: body.inlineCipher ?? null,
            blobs: blobRows,
            createdAt: body.createdAt ?? Math.floor(Date.now() / 1000),
            deleted: false,
          });
          return jsonRes(200, {
            itemId,
            complete: false,
            uploads: blobRows.map((b) => this.makeUploadTarget(b)),
          });
        }

        if (method === "DELETE") {
          this.deleteItemIds.push(itemId);
          this.publishRemoteTombstone(itemId);
          return new Response(null, { status: 204 });
        }
      }

      const completeMatch = /^\/v1\/items\/([^/]+)\/complete$/.exec(url.pathname);
      if (completeMatch && method === "POST") {
        const completeItemId = decodeURIComponent(completeMatch[1]);
        if (this.onBeforeComplete) {
          await this.onBeforeComplete(completeItemId);
        }
        if (this.nextCompleteOverride) {
          const resp = this.nextCompleteOverride;
          this.nextCompleteOverride = null;
          return resp;
        }
        const itemId = decodeURIComponent(completeMatch[1]);
        const row = this.items.get(itemId);
        if (!row) return jsonRes(404, { error: { code: "not_found", message: "missing" } });
        if (row.deleted) {
          return jsonRes(409, { error: { code: "item_deleted", message: "deleted" } });
        }
        if (row.seq !== null) return jsonRes(200, { seq: row.seq });
        const missing: number[] = [];
        for (const b of row.blobs) {
          const obj = this.r2Objects.get(b.r2Key);
          if (!obj || obj.byteLength !== b.cipherSize) missing.push(b.idx);
        }
        if (missing.length > 0) {
          return jsonRes(409, {
            error: { code: "conflict", message: "missing blobs", missing },
            missing,
          });
        }
        this.seq += 1;
        row.seq = this.seq;
        return jsonRes(200, { seq: this.seq });
      }

      const downloadsMatch = /^\/v1\/items\/([^/]+)\/downloads$/.exec(url.pathname);
      if (downloadsMatch && method === "POST") {
        const itemId = decodeURIComponent(downloadsMatch[1]);
        const row = this.items.get(itemId);
        if (!row) return jsonRes(404, { error: { code: "not_found", message: "missing" } });
        if (row.deleted) {
          return jsonRes(409, { error: { code: "item_deleted", message: "deleted" } });
        }
        if (row.seq === null) {
          return jsonRes(409, { error: { code: "conflict", message: "incomplete" } });
        }
        const expiresAt = Math.floor(Date.now() / 1000) + 900;
        return jsonRes(200, {
          blobs: row.blobs.map((b) => ({
            idx: b.idx,
            url: `https://mock.r2.cloudflarestorage.com/crosspaste-cloud-blobs/${encodeURIComponent(b.r2Key)}?sig=get-${++this.presignCounter}`,
            cipherSize: b.cipherSize,
            expiresAt,
          })),
        });
      }

      return jsonRes(404, { error: { code: "not_found", message: `unhandled ${method} ${url.pathname}` } });
    }) as typeof fetch;
  }

  private makeUploadTarget(b: { idx: number; cipherSize: number; r2Key: string }) {
    return {
      idx: b.idx,
      method: "PUT",
      url: `https://mock.r2.cloudflarestorage.com/crosspaste-cloud-blobs/${encodeURIComponent(b.r2Key)}?signed-length=${b.cipherSize}&sig=put-${++this.presignCounter}`,
      headers: {
        "Content-Length": String(b.cipherSize),
        "Content-Type": "application/octet-stream",
      },
      expiresAt: Math.floor(Date.now() / 1000) + 900,
    };
  }
}

function jsonRes(status: number, body: unknown, headers?: Record<string, string>): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "Content-Type": "application/json", ...headers },
  });
}

async function createHarness(options?: {
  thumbnailEncoder?: CloudThumbnailEncoder;
  writeRemoteToClipboard?: (paste: PasteData) => Promise<void>;
  isUploadPaused?: () => boolean;
}) {
  const chromeEnv = installChromeMock();
  const server = new MockCrossPasteCloudServer();
  const fetchImpl = server.createFetch();

  const key = await CloudDeviceKey.generate(false);
  const keyStore = new InMemoryDeviceKeyStore(key);
  const identityProvider = new CloudDeviceIdentityProvider({
    keyStore,
    getAppInstanceId: async () => SELF_APP_ID,
    getDeviceName: async () => "Chrome on macOS",
  });

  const authClient: CloudAuthClient = {
    baseUrl: "https://api.crosspastecloud.com",
    startEmailCode: vi.fn(),
    verifyEmailCode: vi.fn(),
    deviceToken: vi.fn(async () =>
      cloudOk({
        accessToken: "jwt-renewed",
        expiresIn: 3600,
        plan: server.plan,
        quota: { storageBytes: 5_368_709_120, maxItemBytes: 104_857_600, retentionDays: 30 },
      }),
    ),
    getAccount: vi.fn(),
    getContentKey: vi.fn(async () =>
      cloudOk({
        keyId: "ck-1",
        algorithm: "AES-256-GCM",
        key: CONTENT_KEY_B64,
        createdAt: 1_700_000_000,
      }),
    ),
    getDevices: vi.fn(async () =>
      cloudOk({
        devices: [
          {
            deviceId: SELF_DEVICE_ID,
            appInstanceId: SELF_APP_ID,
            name: "Chrome on macOS",
            platform: "extension",
            createdAt: 1_700_000_000,
            lastSeenAt: 1_700_000_100,
            online: true,
            isCurrent: true,
            isOwner: false,
            canRemove: true,
          },
          {
            deviceId: PEER_DEVICE_ID,
            appInstanceId: PEER_APP_ID,
            name: "MacBook Pro",
            platform: "macos",
            createdAt: 1_700_000_000,
            lastSeenAt: 1_700_000_100,
            online: true,
            isCurrent: false,
            isOwner: true,
            canRemove: false,
          },
        ],
        maxDevices: 5,
        canManageDevices: false,
      }),
    ),
    removeDevice: vi.fn(),
  };

  const nowSecs = Math.floor(Date.now() / 1000);
  const sessionStore = new InMemoryCloudSessionStore(
    {
      schemaVersion: 1,
      status: "Ready",
      sessionEpoch: 1,
      accountId: ACCOUNT_ID,
      deviceId: SELF_DEVICE_ID,
      keyFingerprint: key.fingerprint(),
      email: "user@example.com",
      entitlement: {
        plan: "cloud_monthly",
        entitlementEndsAt: null,
        entitlementResolved: true,
        quota: { storageBytes: 5_368_709_120, maxItemBytes: 104_857_600, retentionDays: 30 },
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
      accountId: ACCOUNT_ID,
      deviceId: SELF_DEVICE_ID,
      accessToken: "jwt-active-1",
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

  const notices: CloudSyncNotice[] = [];
  const broadcasts: unknown[] = [];
  const sockets: CloudWebSocketLike[] = [];

  const syncClient = new HttpCloudSyncClient({ session, fetchImpl });
  const r2Client = new HttpCloudR2TransferClient({ fetchImpl });

  const defaultThumbEncoder: CloudThumbnailEncoder = {
    async encode() {
      return { bytes: TINY_JPEG_BYTES, mimeType: "image/jpeg" };
    },
  };

  const engine = new CloudSyncEngine({
    session,
    syncClient,
    r2Client,
    thumbnailEncoder: options?.thumbnailEncoder ?? defaultThumbEncoder,
    getAppInstanceId: async () => SELF_APP_ID,
    isUploadPaused: options?.isUploadPaused,
    outboxConfig: { initialBackoffMs: 10, maxBackoffMs: 100 },
    webSocketFactory: () => {
      const ws: CloudWebSocketLike = {
        readyState: 1,
        onopen: null,
        onmessage: null,
        onerror: null,
        onclose: null,
        send: vi.fn(),
        close: vi.fn(),
      };
      sockets.push(ws);
      return ws;
    },
    writeRemoteToClipboard: options?.writeRemoteToClipboard,
    triggerBrowserDownload: async ({ bytes, fileName, mimeType }) => {
      await chrome.downloads.download({
        url: `data:${mimeType};base64,${base64Encode(bytes)}`,
        filename: fileName,
        saveAs: true,
      });
      return true;
    },
    onBroadcast: (msg) => {
      broadcasts.push(msg);
      const m = msg as { type?: string; notice?: CloudSyncNotice };
      if (m.type === "CLOUD_SYNC_NOTICE" && m.notice) {
        notices.push(m.notice);
      }
    },
  });

  return { engine, server, session, notices, broadcasts, sockets, chromeEnv };
}

describe("Pure-cloud bidirectional clipboard sync engine integration", () => {
  beforeEach(async () => {
    vi.unstubAllGlobals();
    await closeCrossPasteDb();
    await BlobStore.close();
    await deleteDatabase(CROSSPASTE_DB_NAME);
    await deleteDatabase("crosspaste-blobs");
  });

  it("syncs inline Text, URL, HTML, RTF, and Color bidirectionally with byte-exact CloudEnvelope v1 encryption", async () => {
    const { engine, server } = await createHarness();

    // 1. Outbound: upload all 5 non-file types from Chrome extension -> Cloud.
    const outboundCases: Array<{
      pasteType: number;
      item: TextPasteItem | UrlPasteItem | HtmlPasteItem | RtfPasteItem | ColorPasteItem;
    }> = [
      {
        pasteType: PasteTypeInt.TEXT,
        item: {
          type: PasteType.TEXT,
          identifiers: ["text/plain"],
          hash: CrossPasteHash.hashText("hello cloud"),
          size: 11,
          text: "hello cloud",
        },
      },
      {
        pasteType: PasteTypeInt.URL,
        item: {
          type: PasteType.URL,
          identifiers: ["text/plain"],
          hash: CrossPasteHash.hashText("https://crosspaste.com/cloud"),
          size: 28,
          url: "https://crosspaste.com/cloud",
        },
      },
      {
        pasteType: PasteTypeInt.HTML,
        item: {
          type: PasteType.HTML,
          identifiers: ["text/html"],
          hash: CrossPasteHash.hashText("<p>Hello <b>Cloud</b></p>"),
          size: 25,
          html: "<p>Hello <b>Cloud</b></p>",
          extraInfo: { background: 0xffffffff },
        },
      },
      {
        pasteType: PasteTypeInt.RTF,
        item: {
          type: PasteType.RTF,
          identifiers: ["text/rtf"],
          hash: CrossPasteHash.hashText("{\\rtf1\\ansi Hello}"),
          size: 18,
          rtf: "{\\rtf1\\ansi Hello}",
        },
      },
      {
        pasteType: PasteTypeInt.COLOR,
        item: {
          type: PasteType.COLOR,
          identifiers: ["text/plain"],
          hash: CrossPasteHash.hashText("#ff3366"),
          size: 7,
          color: 0xffff3366,
        },
      },
    ];

    const uploadedUuids: string[] = [];
    for (const c of outboundCases) {
      const uuid = generateUuidV7();
      uploadedUuids.push(uuid);
      const id = await PasteStore.createPasteData({
        id: Date.now(),
        appInstanceId: SELF_APP_ID,
        pasteUuid: uuid,
        remote: false,
        favorite: false,
        pasteAppearItem: c.item,
        pasteCollection: { pasteItems: [] },
        pasteType: c.pasteType,
        source: "Chrome",
        size: c.item.size,
        hash: c.item.hash,
        pasteState: PasteState.LOADED,
        receivedAt: Date.now(),
      });
      await CloudSyncStore.enqueueUpload({
        accountId: ACCOUNT_ID,
        pasteUuid: uuid,
        localPasteId: id!,
      });
    }

    await engine.outbox.drainDueOnce(ACCOUNT_ID);
    expect(await CloudSyncStore.listOutboxByAccount(ACCOUNT_ID)).toHaveLength(0);

    // Verify all 5 items exist on server and decrypt cleanly with account content key.
    for (let i = 0; i < outboundCases.length; i++) {
      const uuid = uploadedUuids[i];
      const row = server.items.get(uuid);
      expect(row?.seq).toBeGreaterThan(0);
      expect(row?.inlineCipher).toBeTruthy();
      const decrypted = await decryptPayloadV1(
        CONTENT_KEY_BYTES,
        ACCOUNT_ID,
        uuid,
        base64Decode(row!.inlineCipher!),
      );
      expect(decrypted.pasteUuid).toBe(uuid);
      expect(decrypted.pasteType).toBe(outboundCases[i].pasteType);
      expect(decrypted.appearItem?.type).toBe(outboundCases[i].item.type);
    }

    // 2. Inbound: peer publishes all 5 types -> extension catches up, skips own echoes (L1).
    const inboundUuids: string[] = [];
    for (const c of outboundCases) {
      const uuid = generateUuidV7();
      inboundUuids.push(uuid);
      const remoteHash = `remote-${c.item.hash}`;
      await server.publishRemoteItem({
        itemId: uuid,
        kind: c.item.type === "text" ? "text" : c.item.type,
        payload: {
          schemaVersion: PAYLOAD_SCHEMA_VERSION,
          pasteUuid: uuid,
          pasteType: c.pasteType,
          source: "Safari",
          size: c.item.size,
          hash: remoteHash,
          originCreateTime: Date.now(),
          appearItem: { ...c.item, hash: remoteHash },
          collection: { pasteItems: [] },
          blobs: [],
        },
      });
    }

    const catchUp = await engine.listener.catchUpOnce(false, ACCOUNT_ID);
    expect(catchUp.status).toBe("completed");
    expect(catchUp.lastSeq).toBe(server.seq);

    for (const uuid of inboundUuids) {
      const stored = await PasteStore.getByUuid(uuid);
      expect(stored).toBeDefined();
      expect(stored?.remote).toBe(true);
      expect(stored?.originDeviceId).toBe(PEER_DEVICE_ID);
      expect(stored?.originAppInstanceId).toBe(PEER_APP_ID);
      expect(stored?.cloudSeq).toBeGreaterThan(0);
    }

    // Own echoes were never duplicated as remote entries.
    for (const uuid of uploadedUuids) {
      const local = await PasteStore.getByUuid(uuid);
      expect(local?.remote).toBe(false);
    }
  });

  it("overflows > 64 KiB text into blob 0 (CloudBlobKind='payload') on upload and downloads it cleanly on receive", async () => {
    const { engine, server } = await createHarness();

    // 1. Outbound 90 KiB text -> blob 0 payload.json on R2.
    const bigText = "A".repeat(90 * 1024);
    const bigHash = CrossPasteHash.hashText(bigText);
    const outUuid = generateUuidV7();
    const localId = await PasteStore.createPasteData({
      id: Date.now(),
      appInstanceId: SELF_APP_ID,
      pasteUuid: outUuid,
      remote: false,
      favorite: false,
      pasteAppearItem: {
        type: PasteType.TEXT,
        identifiers: ["text/plain"],
        hash: bigHash,
        size: bigText.length,
        text: bigText,
      },
      pasteCollection: { pasteItems: [] },
      pasteType: PasteTypeInt.TEXT,
      source: "Chrome",
      size: bigText.length,
      hash: bigHash,
      pasteState: PasteState.LOADED,
      receivedAt: Date.now(),
    });
    await CloudSyncStore.enqueueUpload({
      accountId: ACCOUNT_ID,
      pasteUuid: outUuid,
      localPasteId: localId!,
    });

    await engine.outbox.drainDueOnce(ACCOUNT_ID);

    const serverRow = server.items.get(outUuid);
    expect(serverRow?.seq).toBeGreaterThan(0);
    expect(serverRow?.blobs).toHaveLength(1);
    const manifest = await decryptPayloadV1(
      CONTENT_KEY_BYTES,
      ACCOUNT_ID,
      outUuid,
      base64Decode(serverRow!.inlineCipher!),
    );
    expect(manifest.appearItem).toBeUndefined();
    expect(manifest.blobs[0].kind).toBe("payload");
    expect(manifest.blobs[0].idx).toBe(0);

    // 2. Inbound: simulate peer publishing the same >64 KiB payload blob under a new UUID.
    const inUuid = generateUuidV7();
    const r2Key = serverRow!.blobs[0].r2Key;
    const rawCipher = server.r2Objects.get(r2Key)!;
    // Decrypt outUuid's blob 0 and re-encrypt bound to inUuid AAD.
    const plainChunks: Uint8Array[] = [];
    await decryptBlobV2Stream(
      CONTENT_KEY_BYTES,
      ACCOUNT_ID,
      outUuid,
      0,
      rawCipher,
      (c) => {
        plainChunks.push(c);
      },
    );
    const plainPayloadJson = new Uint8Array(
      plainChunks.reduce((n, c) => n + c.byteLength, 0),
    );
    let off = 0;
    for (const c of plainChunks) {
      plainPayloadJson.set(c, off);
      off += c.byteLength;
    }
    const { envelope: inBlobCipher, result: encMeta } = await encryptBlobV2(
      CONTENT_KEY_BYTES,
      ACCOUNT_ID,
      inUuid,
      0,
      plainPayloadJson,
    );

    await server.publishRemoteItem({
      itemId: inUuid,
      kind: "text",
      payload: {
        schemaVersion: PAYLOAD_SCHEMA_VERSION,
        pasteUuid: inUuid,
        pasteType: PasteTypeInt.TEXT,
        source: "Notes",
        size: bigText.length,
        hash: "remote-big-text-hash",
        originCreateTime: Date.now(),
        collection: { pasteItems: [] },
        blobs: [
          {
            idx: 0,
            fileName: "payload.json",
            size: encMeta.plaintextBytes,
            sha256: encMeta.plaintextSha256Hex,
            mimeType: "application/json",
            kind: "payload",
            chunkSize: DEFAULT_CHUNK_SIZE_BYTES,
          },
        ],
      },
      blobs: [{ idx: 0, cipherBytes: inBlobCipher }],
    });

    await engine.listener.catchUpOnce(false, ACCOUNT_ID);
    const received = await PasteStore.getByUuid(inUuid);
    expect(received?.remote).toBe(true);
    expect(received?.pasteAppearItem?.type).toBe(PasteType.TEXT);
    expect((received?.pasteAppearItem as TextPasteItem).text).toBe(bigText);
  });

  it("uploads image with inline thumbnail, previews remote thumbnail immediately, and verifies SHA-256 on on-demand R2 original download", async () => {
    const { engine, server, chromeEnv, broadcasts } = await createHarness();

    // 1. Outbound image upload: thumbnailBase64 inline + original PNG in R2.
    const originalPng = new Uint8Array(64 * 1024).map((_, i) => (i * 31) & 0xff);
    const imgHash = CrossPasteHash.hashBytes(originalPng);
    await BlobStore.put(imgHash, "photo.png", originalPng.buffer);
    const outUuid = generateUuidV7();
    const localId = await PasteStore.createPasteData({
      id: Date.now(),
      appInstanceId: SELF_APP_ID,
      pasteUuid: outUuid,
      remote: false,
      favorite: false,
      pasteAppearItem: {
        type: PasteType.IMAGE,
        identifiers: ["image/png"],
        hash: imgHash,
        size: originalPng.byteLength,
        count: 1,
        relativePathList: ["photo.png"],
        fileInfoTreeMap: {
          "photo.png": { type: "file", size: originalPng.byteLength, hash: imgHash },
        },
      },
      pasteCollection: { pasteItems: [] },
      pasteType: PasteTypeInt.IMAGE,
      source: "Chrome",
      size: originalPng.byteLength,
      hash: imgHash,
      pasteState: PasteState.LOADED,
      receivedAt: Date.now(),
    });
    await CloudSyncStore.enqueueUpload({
      accountId: ACCOUNT_ID,
      pasteUuid: outUuid,
      localPasteId: localId!,
    });

    await engine.outbox.drainDueOnce(ACCOUNT_ID);
    const uploadedRow = server.items.get(outUuid);
    expect(uploadedRow?.seq).toBeGreaterThan(0);
    const uploadedManifest = await decryptPayloadV1(
      CONTENT_KEY_BYTES,
      ACCOUNT_ID,
      outUuid,
      base64Decode(uploadedRow!.inlineCipher!),
    );
    expect(uploadedManifest.thumbnailBase64).toBe(base64Encode(TINY_JPEG_BYTES));
    expect(uploadedManifest.blobs[0].kind).toBe("image");
    expect(uploadedManifest.blobs[0].sha256).toBe(sha256Hex(originalPng));

    // 2. Inbound remote image with inline thumbnail -> instant preview with ZERO R2 download yet.
    const inUuid = generateUuidV7();
    const remoteImgBytes = new Uint8Array(128 * 1024).map((_, i) => (i * 17) & 0xff);
    const remoteImgHash = CrossPasteHash.hashBytes(remoteImgBytes);
    const { envelope: remoteImgCipher, result: encMeta } = await encryptBlobV2(
      CONTENT_KEY_BYTES,
      ACCOUNT_ID,
      inUuid,
      0,
      remoteImgBytes,
    );

    await server.publishRemoteItem({
      itemId: inUuid,
      kind: "image",
      payload: {
        schemaVersion: PAYLOAD_SCHEMA_VERSION,
        pasteUuid: inUuid,
        pasteType: PasteTypeInt.IMAGE,
        source: "Preview",
        size: remoteImgBytes.byteLength,
        hash: remoteImgHash,
        originCreateTime: Date.now(),
        thumbnailBase64: base64Encode(TINY_JPEG_BYTES),
        collection: { pasteItems: [] },
        blobs: [
          {
            idx: 0,
            fileName: "shot.png",
            relativePath: "shot.png",
            size: encMeta.plaintextBytes,
            sha256: encMeta.plaintextSha256Hex,
            mimeType: "image/png",
            kind: "image",
            chunkSize: DEFAULT_CHUNK_SIZE_BYTES,
          },
        ],
      },
      blobs: [{ idx: 0, cipherBytes: remoteImgCipher }],
    });

    await engine.listener.catchUpOnce(false, ACCOUNT_ID);
    const stored = await PasteStore.getByUuid(inUuid);
    expect(stored).toBeDefined();
    expect(stored?.thumbnailDataUrl).toMatch(/^data:image\/jpeg;base64,/);
    expect(stored?.cloudBlobs?.[0].status).toBe("pending");
    expect(await BlobStore.get(remoteImgHash, "shot.png")).toBeUndefined();

    // 3. Tampered R2 blob is rejected by AEAD/SHA-256 and never written to BlobStore.
    server.tamperNextR2Get = true;
    const tamperedRes = await engine.downloadBlob(inUuid);
    expect(tamperedRes.ok).toBe(false);
    if (!tamperedRes.ok) {
      expect(tamperedRes.code).toBe(CloudFailureCode.INTEGRITY_MISMATCH);
    }
    expect(await BlobStore.get(remoteImgHash, "shot.png")).toBeUndefined();
    expect((await PasteStore.getByUuid(inUuid))?.cloudBlobs?.[0].status).toBe("failed");

    // 4. Legitimate on-demand download verifies SHA-256, writes BlobStore, and triggers browser download.
    const okRes = await engine.downloadBlob(inUuid, { triggerBrowserDownload: true });
    expect(okRes.ok).toBe(true);
    const materialized = await BlobStore.get(remoteImgHash, "shot.png");
    expect(materialized).toBeDefined();
    expect(new Uint8Array(materialized!)).toEqual(remoteImgBytes);
    expect((await PasteStore.getByUuid(inUuid))?.cloudBlobs?.[0].status).toBe("downloaded");
    expect(chromeEnv.downloads).toHaveLength(1);
    expect(chromeEnv.downloads[0].filename).toBe("shot.png");
    expect(broadcasts).toContainEqual({ type: "BLOBS_READY", hash: remoteImgHash });

    // 5. Pixel-bomb PNG header (> MAX_IMAGE_PIXELS) is detected before full pixel decode.
    const bombPng = new Uint8Array(24);
    bombPng.set([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a], 0);
    bombPng.set([0, 0, 0, 13, 0x49, 0x48, 0x44, 0x52], 8);
    const dv = new DataView(bombPng.buffer);
    dv.setUint32(16, 16385, false);
    dv.setUint32(20, 16384, false);
    const dims = sniffImageHeaderDimensions(bombPng);
    expect(dims).toEqual({ width: 16385, height: 16384 });
    expect(dims!.width * dims!.height).toBeGreaterThan(MAX_IMAGE_PIXELS);
  });

  it("streams a 9 MiB multi-chunk (4 MiB AEAD) file via R2 PUT/GET with presigned refresh and 409 missing[] recovery", async () => {
    const { engine, server } = await createHarness();

    // 9 MiB file => 3 chunks (4 MiB + 4 MiB + 1 MiB) in CloudEnvelope v2!
    const fileSize = 9 * 1024 * 1024;
    const fileBytes = new Uint8Array(fileSize);
    for (let i = 0; i < fileSize; i += 4096) {
      fileBytes[i] = (i >>> 12) & 0xff;
      fileBytes[i + 1] = ((i >>> 12) * 7) & 0xff;
    }
    const fileHash = CrossPasteHash.hashFileBytes(fileBytes);
    const expectedCipherSize = computeEncryptedBlobSize(
      fileSize,
      DEFAULT_CHUNK_SIZE_BYTES,
    );

    // Verify browser R2 header preparation strips forbidden Content-Length while preserving Content-Type.
    const prepared = prepareBrowserR2PutHeaders({
      "Content-Length": String(expectedCipherSize),
      "Content-Type": "application/octet-stream",
    });
    expect(prepared.headers).toEqual({ "Content-Type": "application/octet-stream" });
    expect(prepared.signedContentLength).toBe(expectedCipherSize);

    await BlobStore.put(fileHash, "archive-9mb.bin", fileBytes.buffer);
    const outUuid = generateUuidV7();
    const localId = await PasteStore.createPasteData(
      {
        id: Date.now(),
        appInstanceId: SELF_APP_ID,
        pasteUuid: outUuid,
        remote: false,
        favorite: false,
        pasteAppearItem: {
          type: PasteType.FILE,
          identifiers: ["application/octet-stream"],
          hash: fileHash,
          size: fileSize,
          count: 1,
          relativePathList: ["archive-9mb.bin"],
          fileInfoTreeMap: {
            "archive-9mb.bin": { type: "file", size: fileSize, hash: fileHash },
          },
        },
        pasteCollection: { pasteItems: [] },
        pasteType: PasteTypeInt.FILE,
        source: "Chrome",
        size: fileSize,
        hash: fileHash,
        pasteState: PasteState.LOADED,
        receivedAt: Date.now(),
      },
      { maxSize: 100 * 1024 * 1024 },
    );

    // Inject BOTH a transient 403 presigned_expired on first R2 PUT AND a 409 missing:[0] on first /complete ->
    // engine must idempotently re-PUT (matching putMatchesExisting), re-upload missing blob 0, and succeed!
    server.failNextR2PutStatus = 403;
    server.nextCompleteOverride = jsonRes(409, {
      error: { code: "conflict", message: "blob 0 not yet visible", missing: [0] },
      missing: [0],
    });
    await CloudSyncStore.enqueueUpload({
      accountId: ACCOUNT_ID,
      pasteUuid: outUuid,
      localPasteId: localId!,
    });
    await engine.outbox.drainDueOnce(ACCOUNT_ID);

    const serverRow = server.items.get(outUuid);
    expect(serverRow?.seq).toBeGreaterThan(0);
    expect(server.r2PutRequests).toHaveLength(2);
    expect(server.r2PutRequests[0].bodyLength).toBe(expectedCipherSize);
    expect(server.r2PutRequests[1].bodyLength).toBe(expectedCipherSize);

    // Now download the exact 9 MiB multi-chunk ciphertext back on a remote item and verify byte equality.
    const inUuid = generateUuidV7();
    const { envelope: inCipher, result: encMeta } = await encryptBlobV2(
      CONTENT_KEY_BYTES,
      ACCOUNT_ID,
      inUuid,
      0,
      fileBytes,
    );
    expect(encMeta.chunkCount).toBe(3);

    await server.publishRemoteItem({
      itemId: inUuid,
      kind: "file",
      payload: {
        schemaVersion: PAYLOAD_SCHEMA_VERSION,
        pasteUuid: inUuid,
        pasteType: PasteTypeInt.FILE,
        source: "Finder",
        size: fileSize,
        hash: "remote-9mb-hash",
        originCreateTime: Date.now(),
        collection: { pasteItems: [] },
        blobs: [
          {
            idx: 0,
            fileName: "archive-9mb.bin",
            relativePath: "archive-9mb.bin",
            size: fileSize,
            sha256: encMeta.plaintextSha256Hex,
            mimeType: "application/octet-stream",
            kind: "file",
            chunkSize: DEFAULT_CHUNK_SIZE_BYTES,
          },
        ],
      },
      blobs: [{ idx: 0, cipherBytes: inCipher }],
    });

    await engine.listener.catchUpOnce(false, ACCOUNT_ID);
    const dlRes = await engine.downloadBlob(inUuid);
    expect(dlRes.ok).toBe(true);
    const downloaded = await BlobStore.get("remote-9mb-hash", "archive-9mb.bin");
    expect(downloaded?.byteLength).toBe(fileSize);
    expect(sha256Hex(new Uint8Array(downloaded!))).toBe(encMeta.plaintextSha256Hex);
  });

  it("enforces L0/L1/L1.5/L2/L3 dedup, TargetScope filtering, in-place updates, and explicit delete tombstones", async () => {
    const { engine, server } = await createHarness();

    // L1.5: Excluded by targetScope (exclude_platforms: ["extension"] and include_devices: ["other"]).
    const excludedByPlatform = generateUuidV7();
    await server.publishRemoteItem({
      itemId: excludedByPlatform,
      kind: "text",
      payload: {
        schemaVersion: PAYLOAD_SCHEMA_VERSION,
        pasteUuid: excludedByPlatform,
        pasteType: PasteTypeInt.TEXT,
        size: 4,
        hash: "h-excl-plat",
        originCreateTime: Date.now(),
        targetScope: createExcludePlatformsScope(["extension"]),
        appearItem: {
          type: PasteType.TEXT,
          identifiers: ["text/plain"],
          hash: "h-excl-plat",
          size: 4,
          text: "nope",
        },
        collection: { pasteItems: [] },
        blobs: [],
      },
    });

    const excludedByDevice = generateUuidV7();
    await server.publishRemoteItem({
      itemId: excludedByDevice,
      kind: "text",
      payload: {
        schemaVersion: PAYLOAD_SCHEMA_VERSION,
        pasteUuid: excludedByDevice,
        pasteType: PasteTypeInt.TEXT,
        size: 4,
        hash: "h-excl-dev",
        originCreateTime: Date.now(),
        targetScope: createIncludeDevicesScope(["other-inst"]),
        appearItem: {
          type: PasteType.TEXT,
          identifiers: ["text/plain"],
          hash: "h-excl-dev",
          size: 4,
          text: "nope",
        },
        collection: { pasteItems: [] },
        blobs: [],
      },
    });

    // Accepted item targeting our extension.
    const liveUuid = generateUuidV7();
    await server.publishRemoteItem({
      itemId: liveUuid,
      kind: "text",
      payload: {
        schemaVersion: PAYLOAD_SCHEMA_VERSION,
        pasteUuid: liveUuid,
        pasteType: PasteTypeInt.TEXT,
        size: 2,
        hash: "h-v1",
        originCreateTime: Date.now(),
        targetScope: createIncludeDevicesScope([SELF_APP_ID]),
        appearItem: {
          type: PasteType.TEXT,
          identifiers: ["text/plain"],
          hash: "h-v1",
          size: 2,
          text: "v1",
        },
        collection: { pasteItems: [] },
        blobs: [],
        contentRevision: 1,
      },
    });

    await engine.listener.catchUpOnce(false, ACCOUNT_ID);
    expect(await PasteStore.getByUuid(excludedByPlatform)).toBeUndefined();
    expect(await PasteStore.getByUuid(excludedByDevice)).toBeUndefined();
    const v1Row = await PasteStore.getByUuid(liveUuid);
    expect((v1Row?.pasteAppearItem as TextPasteItem).text).toBe("v1");

    // L2: In-place update for same pasteUuid with higher contentRevision updates existing row.
    await server.publishRemoteItem({
      itemId: liveUuid,
      kind: "text",
      payload: {
        schemaVersion: PAYLOAD_SCHEMA_VERSION,
        pasteUuid: liveUuid,
        pasteType: PasteTypeInt.TEXT,
        size: 2,
        hash: "h-v2",
        originCreateTime: Date.now(),
        appearItem: {
          type: PasteType.TEXT,
          identifiers: ["text/plain"],
          hash: "h-v2",
          size: 2,
          text: "v2",
        },
        collection: { pasteItems: [] },
        blobs: [],
        contentRevision: 2,
      },
    });
    await engine.listener.catchUpOnce(false, ACCOUNT_ID);
    const v2Row = await PasteStore.getByUuid(liveUuid);
    expect(v2Row?._id).toBe(v1Row?._id);
    expect((v2Row?.pasteAppearItem as TextPasteItem).text).toBe("v2");

    // L3: 24h hash dedup fallback from same origin with a different UUID does not duplicate.
    const dupUuid = generateUuidV7();
    await server.publishRemoteItem({
      itemId: dupUuid,
      kind: "text",
      payload: {
        schemaVersion: PAYLOAD_SCHEMA_VERSION,
        pasteUuid: dupUuid,
        pasteType: PasteTypeInt.TEXT,
        size: 2,
        hash: "h-v2",
        originCreateTime: Date.now(),
        appearItem: {
          type: PasteType.TEXT,
          identifiers: ["text/plain"],
          hash: "h-v2",
          size: 2,
          text: "v2",
        },
        collection: { pasteItems: [] },
        blobs: [],
      },
    });
    await engine.listener.catchUpOnce(false, ACCOUNT_ID);
    expect(await PasteStore.getByUuid(dupUuid)).toBeUndefined();
    expect(await PasteStore.count()).toBe(1);

    // Explicit user delete writes local tombstone first and propagates DELETE to cloud.
    await engine.onUserDeletePaste(v2Row!);
    await PasteStore.deleteByUuid(liveUuid);
    await engine.outbox.drainDueOnce(ACCOUNT_ID);
    expect(server.items.get(liveUuid)?.deleted).toBe(true);
    expect(await CloudSyncStore.hasTombstone(ACCOUNT_ID, liveUuid)).toBe(true);

    // Re-delivering the deleted pasteUuid from server (e.g. out-of-order replay) NEVER resurrects!
    await server.publishRemoteItem({
      itemId: liveUuid,
      kind: "text",
      payload: {
        schemaVersion: PAYLOAD_SCHEMA_VERSION,
        pasteUuid: liveUuid,
        pasteType: PasteTypeInt.TEXT,
        size: 8,
        hash: "h-zombie",
        originCreateTime: Date.now(),
        appearItem: {
          type: PasteType.TEXT,
          identifiers: ["text/plain"],
          hash: "h-zombie",
          size: 8,
          text: "zombie!!",
        },
        collection: { pasteItems: [] },
        blobs: [],
      },
    });
    await engine.listener.catchUpOnce(false, ACCOUNT_ID);
    expect(await PasteStore.getByUuid(liveUuid)).toBeUndefined();

    // L0: Remote tombstone deletes an active local item and advances lastSeq atomically.
    const l0Uuid = generateUuidV7();
    await server.publishRemoteItem({
      itemId: l0Uuid,
      kind: "text",
      payload: {
        schemaVersion: PAYLOAD_SCHEMA_VERSION,
        pasteUuid: l0Uuid,
        pasteType: PasteTypeInt.TEXT,
        size: 4,
        hash: "h-l0",
        originCreateTime: Date.now(),
        appearItem: {
          type: PasteType.TEXT,
          identifiers: ["text/plain"],
          hash: "h-l0",
          size: 4,
          text: "temp",
        },
        collection: { pasteItems: [] },
        blobs: [],
      },
    });
    await engine.listener.catchUpOnce(false, ACCOUNT_ID);
    expect(await PasteStore.getByUuid(l0Uuid)).toBeDefined();

    const tombSeq = server.publishRemoteTombstone(l0Uuid);
    await engine.listener.catchUpOnce(false, ACCOUNT_ID);
    expect(await PasteStore.getByUuid(l0Uuid)).toBeUndefined();
    expect(await CloudSyncStore.hasTombstone(ACCOUNT_ID, l0Uuid)).toBe(true);
    expect((await CloudSyncStore.getSyncState(ACCOUNT_ID))?.lastSeq).toBe(tombSeq);
  });

  it("handles 402 subscription_required, 413 quota_exceeded, 409 item_deleted, and 1-min watchdog alarm recovery", async () => {
    const { engine, server, session, notices, chromeEnv } = await createHarness();

    const makeLocal = async (text: string) => {
      const uuid = generateUuidV7();
      const hash = CrossPasteHash.hashText(text);
      const id = await PasteStore.createPasteData({
        id: Date.now(),
        appInstanceId: SELF_APP_ID,
        pasteUuid: uuid,
        remote: false,
        favorite: false,
        pasteAppearItem: {
          type: PasteType.TEXT,
          identifiers: ["text/plain"],
          hash,
          size: text.length,
          text,
        },
        pasteCollection: { pasteItems: [] },
        pasteType: PasteTypeInt.TEXT,
        source: "Chrome",
        size: text.length,
        hash,
        pasteState: PasteState.LOADED,
        receivedAt: Date.now(),
      });
      await CloudSyncStore.enqueueUpload({
        accountId: ACCOUNT_ID,
        pasteUuid: uuid,
        localPasteId: id!,
      });
      return uuid;
    };

    // 1. 413 quota_exceeded -> stops retrying immediately and emits structured notice.
    const quotaUuid = await makeLocal("over-quota");
    server.nextPutOverride = jsonRes(413, {
      error: { code: "quota_exceeded", message: "5 GiB quota reached" },
    });
    await engine.outbox.drainDueOnce(ACCOUNT_ID);
    const quotaRows = await CloudSyncStore.listOutboxByAccount(ACCOUNT_ID);
    expect(quotaRows.find((r) => r.pasteUuid === quotaUuid)?.status).toBe("failed");
    expect(notices.some((n) => n.kind === "quota_exceeded" && n.pasteUuid === quotaUuid)).toBe(true);

    // 2. 409 item_deleted -> terminates upload, records local tombstone, removes local paste.
    const deletedUuid = await makeLocal("already-deleted-remotely");
    server.publishRemoteTombstone(deletedUuid);
    await engine.outbox.drainDueOnce(ACCOUNT_ID);
    expect(await CloudSyncStore.hasTombstone(ACCOUNT_ID, deletedUuid)).toBe(true);
    expect(await PasteStore.getByUuid(deletedUuid)).toBeUndefined();
    expect(
      (await CloudSyncStore.listOutboxByAccount(ACCOUNT_ID)).find(
        (r) => r.pasteUuid === deletedUuid,
      ),
    ).toBeUndefined();

    // 3. 402 subscription_required -> downgrades session to SignedInNoPlan + emits notice.
    const noPlanUuid = await makeLocal("needs-plan");
    server.plan = "none";
    await engine.outbox.drainDueOnce(ACCOUNT_ID);
    expect((await session.getSnapshot()).status).toBe("SignedInNoPlan");
    expect(
      notices.some((n) => n.kind === "subscription_required" && n.pasteUuid === noPlanUuid),
    ).toBe(true);

    // 4. Plan restored + MV3 1-minute watchdog alarm reconnects CloudLink, catches up lastSeq, and drains outbox.
    server.plan = "cloud_monthly";
    await session.handleExternalPlanChanged("cloud_monthly");
    await engine.syncLifecycleFromSession();
    expect(chromeEnv.alarms.has(CLOUD_SYNC_WATCHDOG_ALARM)).toBe(true);

    const missedUuid = generateUuidV7();
    await server.publishRemoteItem({
      itemId: missedUuid,
      kind: "text",
      payload: {
        schemaVersion: PAYLOAD_SCHEMA_VERSION,
        pasteUuid: missedUuid,
        pasteType: PasteTypeInt.TEXT,
        size: 10,
        hash: "h-watchdog",
        originCreateTime: Date.now(),
        appearItem: {
          type: PasteType.TEXT,
          identifiers: ["text/plain"],
          hash: "h-watchdog",
          size: 10,
          text: "after-wake",
        },
        collection: { pasteItems: [] },
        blobs: [],
      },
    });
    await engine.onWatchdogAlarm();
    expect(await PasteStore.getByUuid(missedUuid)).toBeDefined();

    // 5. Transient 503 network error schedules exponential backoff and succeeds on retry.
    const retryUuid = await makeLocal("transient-503");
    server.nextPutOverride = jsonRes(503, {
      error: { code: "upstream_unavailable", message: "temporary outage" },
    });
    await engine.outbox.drainDueOnce(ACCOUNT_ID);
    const pendingRow = (await CloudSyncStore.listOutboxByAccount(ACCOUNT_ID)).find(
      (r) => r.pasteUuid === retryUuid,
    );
    expect(pendingRow?.status).toBe("pending");
    expect(pendingRow?.attempts).toBe(1);
    expect(pendingRow!.nextRetryAt).toBeGreaterThan(Date.now() - 100);

    await new Promise((r) => setTimeout(r, 25));
    await engine.outbox.drainDueOnce(ACCOUNT_ID);
    expect(server.items.get(retryUuid)?.seq).toBeGreaterThan(0);

    engine.stop();
  });

  it("hardens account isolation, sync-off stop mid-batch, paused-upload DELETE progress, oversized file manifest recovery, staged 2 MiB capture, and atomic delete", async () => {
    clearLargeMediaFingerprintCache();
    let uploadsPaused = false;
    const { engine, server } = await createHarness({
      isUploadPaused: () => uploadsPaused,
    });

    const createLocalText = async (text: string) => {
      const uuid = generateUuidV7();
      const hash = CrossPasteHash.hashText(text);
      const id = await PasteStore.createPasteData({
        id: Date.now(),
        appInstanceId: SELF_APP_ID,
        pasteUuid: uuid,
        remote: false,
        favorite: false,
        pasteAppearItem: {
          type: PasteType.TEXT,
          identifiers: ["text/plain"],
          hash,
          size: text.length,
          text,
        },
        pasteCollection: { pasteItems: [] },
        pasteType: PasteTypeInt.TEXT,
        source: "Chrome",
        size: text.length,
        hash,
        pasteState: PasteState.LOADED,
        receivedAt: Date.now(),
      });
      return { id: id!, uuid };
    };

    // 1. Account mismatch in listener catchUpOnce never touches another account's cursor or tombstones.
    const foreignTombUuid = generateUuidV7();
    server.publishRemoteTombstone(foreignTombUuid);
    const foreignRes = await engine.listener.catchUpOnce(false, "acct-other-999");
    expect(foreignRes.status).toBe("stopped");
    expect(await CloudSyncStore.getSyncState("acct-other-999")).toBeNull();
    expect(await CloudSyncStore.hasTombstone("acct-other-999", foreignTombUuid)).toBe(false);

    // 2. Disabling cloud sync + calling outbox.stop() during PUT #1 prevents PUT #2 from being sent.
    const itemA = await createLocalText("first-before-toggle-off");
    const itemB = await createLocalText("second-must-not-upload");
    await CloudSyncStore.enqueueUpload({ accountId: ACCOUNT_ID, pasteUuid: itemA.uuid, localPasteId: itemA.id });
    await CloudSyncStore.enqueueUpload({ accountId: ACCOUNT_ID, pasteUuid: itemB.uuid, localPasteId: itemB.id });

    server.onBeforePut = async (id) => {
      if (id === itemA.uuid) {
        await engine.updateSettings({ enableCloudSync: false });
        engine.outbox.stop();
      }
    };
    await engine.outbox.drainDueOnce(ACCOUNT_ID);
    server.onBeforePut = undefined;
    expect(server.putItemIds).toEqual([itemA.uuid]);
    expect(server.putItemIds).not.toContain(itemB.uuid);

    // Re-enable sync and flush itemB.
    await engine.updateSettings({ enableCloudSync: true });
    await engine.outbox.triggerDrain(ACCOUNT_ID);
    expect(server.putItemIds).toContain(itemB.uuid);

    // 3. Atomic local delete deletes paste row, records tombstone, and enqueues DELETE in one transaction.
    const toDelete = await createLocalText("delete-atomically");
    const deleted = await engine.deleteLocalPaste(toDelete.id);
    expect(deleted).toBe(true);
    expect(await PasteStore.getById(toDelete.id)).toBeUndefined();
    expect(await CloudSyncStore.hasTombstone(ACCOUNT_ID, toDelete.uuid)).toBe(true);

    // 4. Paused uploads (> batchSize=20) NEVER starve queued DELETEs or spin retry timers.
    uploadsPaused = true;
    const pausedUuids: string[] = [];
    for (let i = 0; i < 25; i++) {
      const local = await createLocalText(`paused-item-${i}`);
      pausedUuids.push(local.uuid);
      await CloudSyncStore.enqueueUpload({
        accountId: ACCOUNT_ID,
        pasteUuid: local.uuid,
        localPasteId: local.id,
        nowMs: 1000 + i,
      });
    }
    const delBehindPaused = generateUuidV7();
    await CloudSyncStore.recordLocalDeleteAndEnqueue(ACCOUNT_ID, delBehindPaused, 5000);
    server.putItemIds = [];
    server.deleteItemIds = [];

    const processedWhilePaused = await engine.outbox.drainDueOnce(ACCOUNT_ID);
    expect(processedWhilePaused).toBeGreaterThanOrEqual(1);
    expect(server.deleteItemIds).toContain(delBehindPaused);
    expect(server.putItemIds).toHaveLength(0);

    // Clear the 25 paused items before testing subsequent scenarios.
    for (const u of pausedUuids) {
      await CloudSyncStore.recordLocalDeleteAndEnqueue(ACCOUNT_ID, u);
    }
    await engine.outbox.drainDueOnce(ACCOUNT_ID);
    uploadsPaused = false;

    // 5. Real 2 MiB File -> stageLargeClipboardFile -> fingerprint cache hit -> BlobStore.commitStaged -> R2 upload.
    const twoMbBytes = new Uint8Array(2 * 1024 * 1024);
    for (let i = 0; i < twoMbBytes.length; i += 4096) {
      twoMbBytes[i] = (i >>> 12) & 0xff;
    }
    const realFile = new File([twoMbBytes], "bundle-2mb.bin", {
      type: "application/octet-stream",
      lastModified: 1_700_000_000_000,
    });
    const stagedFirst = await stageLargeClipboardFile(realFile);
    expect(stagedFirst?.stagedBlobId).toBeTruthy();
    const stagedSecond = await stageLargeClipboardFile(realFile);
    expect(stagedSecond?.reusedCachedHash).toBe(true);
    expect(stagedSecond?.stagedBlobId).toBeUndefined();
    expect(stagedSecond?.contentHash).toBe(stagedFirst!.contentHash);

    const collected2Mb = collectPasteItems({
      text: null,
      html: null,
      htmlBackgroundColor: null,
      rtf: null,
      imageDataUrl: null,
      files: [
        {
          name: realFile.name,
          size: realFile.size,
          mimeType: realFile.type,
          dataUrl: null,
          stagedBlobId: stagedFirst!.stagedBlobId,
          contentHash: stagedFirst!.contentHash,
        },
      ],
    });
    expect(collected2Mb).not.toBeNull();
    const stagedUuid = generateUuidV7();
    const stagedPasteId = await PasteStore.createPasteData({
      id: Date.now(),
      appInstanceId: SELF_APP_ID,
      pasteUuid: stagedUuid,
      remote: false,
      favorite: false,
      pasteAppearItem: collected2Mb!.pasteAppearItem,
      pasteCollection: collected2Mb!.pasteCollection,
      pasteType: collected2Mb!.pasteType,
      source: "Chrome",
      size: collected2Mb!.size,
      hash: collected2Mb!.hash,
      pasteState: PasteState.LOADED,
      receivedAt: Date.now(),
    });
    expect(stagedPasteId).not.toBeNull();
    await BlobStore.commitStaged(collected2Mb!.hash, [
      { name: "bundle-2mb.bin", stageId: stagedFirst!.stagedBlobId },
    ]);
    await CloudSyncStore.enqueueUpload({
      accountId: ACCOUNT_ID,
      pasteUuid: stagedUuid,
      localPasteId: stagedPasteId!,
    });
    await engine.outbox.drainDueOnce(ACCOUNT_ID);
    expect(server.items.get(stagedUuid)?.seq).toBeGreaterThan(0);

    // 6. Oversized multi-file manifest (> 64 KiB even after stripping appearItem) transitions
    //    cleanly to `failed` (never stuck in `in_flight`) and does NOT block the next item!
    const manyFileNames: string[] = [];
    const manyHash = "many-long-files-hash";
    const fileTree: Record<string, { type: "file"; size: number; hash: string }> = {};
    const tinyBuf = new Uint8Array([1]).buffer;
    for (let i = 0; i < 220; i++) {
      const name = `very-long-directory-segment-name-for-manifest-overflow-test-${String(i).padStart(4, "0")}-${"x".repeat(120)}.txt`;
      manyFileNames.push(name);
      fileTree[name] = { type: "file", size: 1, hash: `fh-${i}` };
      await BlobStore.put(manyHash, name, tinyBuf);
    }
    const hugeManifestUuid = generateUuidV7();
    const hugeManifestId = await PasteStore.createPasteData({
      id: Date.now(),
      appInstanceId: SELF_APP_ID,
      pasteUuid: hugeManifestUuid,
      remote: false,
      favorite: false,
      pasteAppearItem: {
        type: PasteType.FILE,
        identifiers: manyFileNames.map(() => "text/plain"),
        hash: manyHash,
        size: manyFileNames.length,
        count: manyFileNames.length,
        relativePathList: manyFileNames,
        fileInfoTreeMap: fileTree,
      },
      pasteCollection: { pasteItems: [] },
      pasteType: PasteTypeInt.FILE,
      source: "Chrome",
      size: manyFileNames.length,
      hash: manyHash,
      pasteState: PasteState.LOADED,
      receivedAt: Date.now(),
    });
    const siblingAfterHuge = await createLocalText("sibling-still-uploads");
    await CloudSyncStore.enqueueUpload({
      accountId: ACCOUNT_ID,
      pasteUuid: hugeManifestUuid,
      localPasteId: hugeManifestId!,
      nowMs: Date.now() - 10,
    });
    await CloudSyncStore.enqueueUpload({
      accountId: ACCOUNT_ID,
      pasteUuid: siblingAfterHuge.uuid,
      localPasteId: siblingAfterHuge.id,
      nowMs: Date.now(),
    });

    await engine.outbox.drainDueOnce(ACCOUNT_ID);
    const outboxAfterHuge = await CloudSyncStore.listOutboxByAccount(ACCOUNT_ID);
    const hugeEntry = outboxAfterHuge.find((r) => r.pasteUuid === hugeManifestUuid);
    expect(hugeEntry?.status).toBe("failed");
    expect(hugeEntry?.lastErrorCode).toBe("file_manifest_too_large");
    expect(server.items.get(siblingAfterHuge.uuid)?.seq).toBeGreaterThan(0);

    engine.stop();
  });

  it("enforces IPC file read budget, exact full-hash staging for 20+ files, staged blob TTL pruning, and cancel guards across blob reads & 409 missing[]", async () => {
    clearLargeMediaFingerprintCache();

    // 1. IPC budget: 48 x 1 MiB files -> only first 4 inline, rest staged; 101 x 1 MiB -> all skipped.
    const files48 = Array.from({ length: 48 }, () => ({ size: 1024 * 1024 }));
    const plan48 = planClipboardFileReads(files48);
    expect(plan48.filter((m) => m === "inline")).toHaveLength(4);
    expect(plan48.filter((m) => m === "stage")).toHaveLength(44);

    const files101 = Array.from({ length: 101 }, () => ({ size: 1024 * 1024 }));
    expect(planClipboardFileReads(files101).every((m) => m === "skip")).toBe(true);

    // 2. Middle-byte mutation with identical name/size/lastModified is detected (no sample-hash collision).
    const baseBytes = new Uint8Array(2 * 1024 * 1024);
    const mutatedBytes = new Uint8Array(baseBytes);
    mutatedBytes[1024 * 1024] = 0x7f;
    const f1 = new File([baseBytes], "same.bin", { lastModified: 1_700_000_000_000 });
    const f2 = new File([mutatedBytes], "same.bin", { lastModified: 1_700_000_000_000 });
    const b1 = beginClipboardStagingBatch();
    const res1 = await stageLargeClipboardFile(f1, { batch: b1, nowMs: 1_000 });
    b1.commit();
    const b2 = beginClipboardStagingBatch();
    const res2 = await stageLargeClipboardFile(f2, { batch: b2, nowMs: 1_000 });
    b2.commit();
    expect(res1?.contentHash).not.toBe(res2?.contentHash);
    expect(res2?.stagedBlobId).toBeTruthy();
    expect(res2?.reusedCachedHash).toBeUndefined();

    // 3. 20 unchanged files (> 8) produce ZERO IndexedDB putStaged writes on the second poll.
    clearLargeMediaFingerprintCache();
    const batchFiles = Array.from({ length: 20 }, (_, i) => {
      const buf = new Uint8Array(16 * 1024);
      buf[0] = i;
      return new File([buf], `multi-${i}.bin`, { lastModified: 1_700_000_000_000 });
    });
    const batch1 = beginClipboardStagingBatch();
    const firstStageIds: string[] = [];
    for (const f of batchFiles) {
      const out = await stageLargeClipboardFile(f, { batch: batch1, nowMs: 1_000 });
      expect(out?.stagedBlobId).toBeTruthy();
      firstStageIds.push(out!.stagedBlobId!);
    }
    batch1.commit();

    const batch2 = beginClipboardStagingBatch();
    const jsHashSpy = vi.spyOn(CrossPasteHash, "hashFileBytes");
    for (const f of batchFiles) {
      const out = await stageLargeClipboardFile(f, { batch: batch2, nowMs: 2_000 });
      expect(out?.reusedCachedHash).toBe(true);
      expect(out?.stagedBlobId).toBeUndefined();
    }
    // Cache hit via native WebCrypto SHA-256 skips synchronous JS CrossPasteHash completely!
    expect(jsHashSpy).not.toHaveBeenCalled();
    jsHashSpy.mockRestore();
    batch2.commit();

    // 4. Orphaned staged blobs older than TTL are pruned while fresh ones remain.
    await BlobStore.putStaged("fresh-stage", "keep.bin", new Uint8Array([9]).buffer, 500_000);
    const pruned = await BlobStore.pruneExpiredStaged(60_000, 505_000);
    expect(pruned).toBe(firstStageIds.length + 2); // 20 batchFiles + f1 + f2
    // Fresh staged blob is still committable.
    await BlobStore.commitStaged("fresh-hash", [{ name: "keep.bin", stageId: "fresh-stage" }]);
    expect(await BlobStore.get("fresh-hash", "keep.bin")).toBeDefined();

    // 5. Cancel guards inside executePreparedUpload: stopping sync during BlobStore.get blocks
    //    R2 PUT, and stopping sync during POST /complete (409 missing[]) blocks the refresh PUT.
    const { engine, server } = await createHarness();
    const filePayload = new Uint8Array(128 * 1024).fill(0x33);
    const fileHash = CrossPasteHash.hashFileBytes(filePayload);
    await BlobStore.put(fileHash, "cancel-test.bin", filePayload.buffer);
    const cancelUuid = generateUuidV7();
    const cancelPasteId = await PasteStore.createPasteData({
      id: Date.now(),
      appInstanceId: SELF_APP_ID,
      pasteUuid: cancelUuid,
      remote: false,
      favorite: false,
      pasteAppearItem: {
        type: PasteType.FILE,
        identifiers: ["application/octet-stream"],
        hash: fileHash,
        size: filePayload.byteLength,
        count: 1,
        relativePathList: ["cancel-test.bin"],
        fileInfoTreeMap: {
          "cancel-test.bin": { type: "file", size: filePayload.byteLength, hash: fileHash },
        },
      },
      pasteCollection: { pasteItems: [] },
      pasteType: PasteTypeInt.FILE,
      source: "Chrome",
      size: filePayload.byteLength,
      hash: fileHash,
      pasteState: PasteState.LOADED,
      receivedAt: Date.now(),
    });
    await CloudSyncStore.enqueueUpload({
      accountId: ACCOUNT_ID,
      pasteUuid: cancelUuid,
      localPasteId: cancelPasteId!,
    });

    // 5a. Stop during BlobStore.get inside executePreparedUpload (after PUT already returned upload target) -> 0 R2 PUTs!
    const origGet = BlobStore.get.bind(BlobStore);
    let getCalls = 0;
    const getSpy = vi.spyOn(BlobStore, "get").mockImplementation(async (h, name) => {
      const res = await origGet(h, name);
      getCalls += 1;
      // 1st BlobStore.get is in prepareFileUpload; 2nd is loadBlobSourceBytes before R2 PUT.
      if (getCalls === 2) {
        await engine.updateSettings({ enableCloudSync: false });
        engine.outbox.stop();
      }
      return res;
    });
    await engine.outbox.drainDueOnce(ACCOUNT_ID);
    getSpy.mockRestore();
    expect(server.r2PutRequests).toHaveLength(0);

    // 5b. Re-enable sync, let R2 PUT run, then stop during POST /complete returning 409 missing:[0] -> NO refresh PUT!
    server.putItemIds = [];
    server.nextCompleteOverride = jsonRes(409, {
      error: { code: "conflict", message: "missing blob", missing: [0] },
      missing: [0],
    });
    server.onBeforeComplete = async () => {
      await engine.updateSettings({ enableCloudSync: false });
      engine.outbox.stop();
    };
    await engine.updateSettings({ enableCloudSync: true });
    await engine.outbox.triggerDrain(ACCOUNT_ID);
    server.onBeforeComplete = undefined;
    // Exactly 1 PUT (initial retry) and 0 follow-up refresh PUTs after 409 missing[]!
    expect(server.putItemIds).toEqual([cancelUuid]);
    expect(server.r2PutRequests).toHaveLength(1);

    engine.stop();
  });
});
