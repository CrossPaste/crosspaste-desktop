/**
 * Direct browser-to-R2 `CloudEnvelope` v2 streaming transfer client (`CloudR2TransferClient`).
 *
 * Browser / MV3 SigV4 compatibility notes (`crosspaste-cloud/src/services/r2.ts`):
 * - Server presigned `PUT` URLs sign BOTH `Content-Length` and `Content-Type: application/octet-stream`
 *   (`X-Amz-SignedHeaders=content-length;content-type;host`).
 * - In Chromium's Fetch API, `Content-Length` is a forbidden request header (silently dropped if
 *   passed in `init.headers`), and `ReadableStream` bodies omit `Content-Length` over HTTP/2 which
 *   causes R2 SigV4 `403 SignatureDoesNotMatch`.
 * - Therefore, we stream-encrypt in 4 MiB AEAD chunks (`encryptBlobV2Stream`), verify the exact
 *   encrypted length matches the signed `Content-Length` header locally, strip forbidden request
 *   headers (`content-length`, `host`), preserve `Content-Type: application/octet-stream`, and send
 *   a fixed-size `Blob` composed of the encrypted chunks so Chromium automatically emits the exact
 *   matching HTTP wire `Content-Length` without doubling peak memory.
 * - `manifest.json` declares `host_permissions: ["https://*.r2.cloudflarestorage.com/*"]`, allowing
 *   MV3 Service Worker direct fetches to bypass CORS preflight cleanly.
 */

import {
  computeEncryptedBlobSize,
  decryptBlobV2Stream,
  encryptBlobV2Stream,
  verifyPlaintextSha256,
  type ByteStreamInput,
  type CloudBlobDecryptResult,
  type CloudBlobEncryptResult,
} from "./cloud-envelope";
import {
  CloudEnvelopeError,
  DEFAULT_CHUNK_SIZE_BYTES,
} from "./envelope-types";
import {
  CloudFailureCode,
  cloudFailed,
  cloudOk,
  type CloudDownloadTarget,
  type CloudResult,
  type CloudUploadTarget,
} from "./types";

const DEFAULT_R2_CONTENT_TYPE = "application/octet-stream";
const DEFAULT_R2_TIMEOUT_MS = 120_000;
const FORBIDDEN_FETCH_REQUEST_HEADERS = new Set([
  "content-length",
  "host",
  "connection",
  "keep-alive",
  "transfer-encoding",
  "te",
  "trailer",
  "upgrade",
  "origin",
  "referer",
]);

export interface CloudR2UploadRequest {
  readonly target: CloudUploadTarget;
  readonly key: Uint8Array;
  readonly accountId: string;
  readonly itemId: string;
  readonly blobIdx: number;
  readonly plaintext: ByteStreamInput;
  readonly expectedPlaintextSize: number;
  readonly expectedPlaintextSha256?: string;
  readonly chunkSize?: number;
  readonly onProgress?: (plaintextBytes: number, totalPlaintextBytes: number) => void;
}

export interface CloudR2DownloadRequest {
  readonly target: CloudDownloadTarget;
  readonly key: Uint8Array;
  readonly accountId: string;
  readonly itemId: string;
  readonly blobIdx: number;
  readonly expectedPlaintextSize: number;
  readonly expectedPlaintextSha256: string;
  readonly onProgress?: (plaintextBytes: number, totalPlaintextBytes: number) => void;
}

export interface CloudR2DownloadSuccess {
  readonly bytes: Uint8Array<ArrayBuffer>;
  readonly result: CloudBlobDecryptResult;
}

export interface CloudR2TransferClient {
  uploadEncryptedBlob(
    req: CloudR2UploadRequest,
  ): Promise<CloudResult<CloudBlobEncryptResult>>;
  downloadDecryptedBlob(
    req: CloudR2DownloadRequest,
  ): Promise<CloudResult<CloudR2DownloadSuccess>>;
}

export interface HttpCloudR2TransferClientOptions {
  readonly fetchImpl?: typeof fetch;
  readonly timeoutMs?: number;
  readonly nowMs?: () => number;
}

/**
 * Extracts safe browser `fetch()` PUT headers from a presigned `CloudUploadTarget`,
 * returning both the filtered header map (without forbidden `Content-Length`) and any
 * server-signed `Content-Length` / `Content-Type` expectations for local preflight verification.
 */
export function prepareBrowserR2PutHeaders(
  targetHeaders: Readonly<Record<string, string>>,
): {
  headers: Record<string, string>;
  contentType: string;
  signedContentLength: number | null;
} {
  const headers: Record<string, string> = {};
  let contentType = DEFAULT_R2_CONTENT_TYPE;
  let signedContentLength: number | null = null;

  for (const [rawName, rawValue] of Object.entries(targetHeaders)) {
    const lower = rawName.toLowerCase();
    if (lower === "content-length") {
      const parsed = Number(rawValue.trim());
      if (Number.isSafeInteger(parsed) && parsed >= 0) {
        signedContentLength = parsed;
      }
      continue;
    }
    if (lower === "content-type") {
      contentType = rawValue.trim() || DEFAULT_R2_CONTENT_TYPE;
      headers["Content-Type"] = contentType;
      continue;
    }
    if (FORBIDDEN_FETCH_REQUEST_HEADERS.has(lower)) {
      continue;
    }
    headers[rawName] = rawValue;
  }

  if (!("Content-Type" in headers)) {
    headers["Content-Type"] = contentType;
  }

  return { headers, contentType, signedContentLength };
}

export class HttpCloudR2TransferClient implements CloudR2TransferClient {
  private readonly fetchImpl: typeof fetch;
  private readonly timeoutMs: number;
  private readonly nowMs: () => number;

  constructor(options: HttpCloudR2TransferClientOptions = {}) {
    this.fetchImpl = options.fetchImpl ?? globalThis.fetch.bind(globalThis);
    this.timeoutMs = options.timeoutMs ?? DEFAULT_R2_TIMEOUT_MS;
    this.nowMs = options.nowMs ?? Date.now;
  }

  async uploadEncryptedBlob(
    req: CloudR2UploadRequest,
  ): Promise<CloudResult<CloudBlobEncryptResult>> {
    const url = req.target.url.trim();
    if (!url) {
      return cloudFailed({
        status: 400,
        code: CloudFailureCode.INVALID_REQUEST,
        message: `blank presigned upload URL for blob idx=${req.blobIdx}`,
      });
    }

    const chunkSize = req.chunkSize ?? DEFAULT_CHUNK_SIZE_BYTES;
    let expectedCipherSize: number;
    try {
      expectedCipherSize = computeEncryptedBlobSize(
        req.expectedPlaintextSize,
        chunkSize,
      );
    } catch (err) {
      return cloudFailed({
        status: 400,
        code: CloudFailureCode.INVALID_REQUEST,
        message: err instanceof Error ? err.message : "invalid blob size",
      });
    }

    const { headers, contentType, signedContentLength } =
      prepareBrowserR2PutHeaders(req.target.headers);
    if (
      signedContentLength !== null &&
      signedContentLength !== expectedCipherSize
    ) {
      return cloudFailed({
        status: 400,
        code: CloudFailureCode.INVALID_REQUEST,
        message: `signed Content-Length ${signedContentLength} != expected ciphertext size ${expectedCipherSize}`,
      });
    }

    // Stream-encrypt in 4 MiB AEAD chunks, collecting chunks into a fixed-size Blob
    // so Chromium sends the exact wire Content-Length matching R2 SigV4 without an extra full copy.
    const encryptedChunks: Uint8Array<ArrayBuffer>[] = [];
    let encryptResult: CloudBlobEncryptResult;
    try {
      encryptResult = await encryptBlobV2Stream(
        req.key,
        req.accountId,
        req.itemId,
        req.blobIdx,
        req.plaintext,
        (chunk) => {
          encryptedChunks.push(chunk);
        },
        {
          chunkSize,
          onProgress: (plainDone) => {
            req.onProgress?.(plainDone, req.expectedPlaintextSize);
          },
        },
      );
      if (encryptResult.plaintextBytes !== req.expectedPlaintextSize) {
        return cloudFailed({
          status: 400,
          code: CloudFailureCode.INVALID_REQUEST,
          message: `encrypted plaintext bytes ${encryptResult.plaintextBytes} != expected ${req.expectedPlaintextSize}`,
        });
      }
      if (encryptResult.ciphertextBytes !== expectedCipherSize) {
        return cloudFailed({
          status: 400,
          code: CloudFailureCode.INVALID_REQUEST,
          message: `encrypted ciphertext bytes ${encryptResult.ciphertextBytes} != expected ${expectedCipherSize}`,
        });
      }
      if (req.expectedPlaintextSha256) {
        verifyPlaintextSha256(
          encryptResult.plaintextSha256Hex,
          req.expectedPlaintextSha256,
        );
      }
    } catch (err) {
      return cloudFailed({
        status: 400,
        code: CloudFailureCode.INTEGRITY_MISMATCH,
        message: err instanceof Error ? err.message : "blob encryption failed",
      });
    }

    const bodyBlob = new Blob(encryptedChunks, { type: contentType });
    if (bodyBlob.size !== expectedCipherSize) {
      return cloudFailed({
        status: 400,
        code: CloudFailureCode.INVALID_REQUEST,
        message: `assembled blob size ${bodyBlob.size} != expected ${expectedCipherSize}`,
      });
    }

    const controller = new AbortController();
    let timedOut = false;
    const timer = setTimeout(() => {
      timedOut = true;
      controller.abort();
    }, this.timeoutMs);

    try {
      let response: Response;
      try {
        response = await this.fetchImpl(url, {
          method: "PUT",
          headers,
          body: bodyBlob,
          cache: "no-store",
          redirect: "manual",
          signal: controller.signal,
        });
      } catch (err) {
        const isTimeout =
          timedOut ||
          (err instanceof Error && err.name === "AbortError") ||
          controller.signal.aborted;
        return cloudFailed({
          status: null,
          code: null,
          message: isTimeout ? "R2 PUT timed out" : "R2 PUT network error",
        });
      }

      if (
        response.type === "opaqueredirect" ||
        (response.status >= 300 && response.status < 400)
      ) {
        return cloudFailed({
          status: response.status || null,
          code: CloudFailureCode.BAD_RESPONSE,
          message: "unexpected redirect from R2 PUT",
        });
      }

      if (response.status >= 200 && response.status < 300) {
        return cloudOk(encryptResult);
      }

      const retryAfterSeconds = parseRetryAfterHeader(
        response.headers.get("retry-after"),
        this.nowMs(),
      );
      const code = mapR2HttpErrorCode("put", response.status);
      return cloudFailed({
        status: response.status,
        code,
        message: `R2 PUT rejected with HTTP ${response.status}`,
        retryAfterSeconds,
      });
    } finally {
      clearTimeout(timer);
    }
  }

  async downloadDecryptedBlob(
    req: CloudR2DownloadRequest,
  ): Promise<CloudResult<CloudR2DownloadSuccess>> {
    const url = req.target.url.trim();
    if (!url) {
      return cloudFailed({
        status: 400,
        code: CloudFailureCode.INVALID_REQUEST,
        message: `blank presigned download URL for blob idx=${req.blobIdx}`,
      });
    }

    const controller = new AbortController();
    let timedOut = false;
    const timer = setTimeout(() => {
      timedOut = true;
      controller.abort();
    }, this.timeoutMs);

    try {
      let response: Response;
      try {
        response = await this.fetchImpl(url, {
          method: "GET",
          cache: "no-store",
          redirect: "manual",
          signal: controller.signal,
        });
      } catch (err) {
        const isTimeout =
          timedOut ||
          (err instanceof Error && err.name === "AbortError") ||
          controller.signal.aborted;
        return cloudFailed({
          status: null,
          code: null,
          message: isTimeout ? "R2 GET timed out" : "R2 GET network error",
        });
      }

      if (
        response.type === "opaqueredirect" ||
        (response.status >= 300 && response.status < 400)
      ) {
        return cloudFailed({
          status: response.status || null,
          code: CloudFailureCode.BAD_RESPONSE,
          message: "unexpected redirect from R2 GET",
        });
      }

      if (response.status < 200 || response.status >= 300) {
        const retryAfterSeconds = parseRetryAfterHeader(
          response.headers.get("retry-after"),
          this.nowMs(),
        );
        return cloudFailed({
          status: response.status,
          code: mapR2HttpErrorCode("get", response.status),
          message: `R2 GET rejected with HTTP ${response.status}`,
          retryAfterSeconds,
        });
      }

      const streamInput: ByteStreamInput =
        response.body ?? new Uint8Array(await response.arrayBuffer());
      const decryptedChunks: Uint8Array<ArrayBuffer>[] = [];

      try {
        const result = await decryptBlobV2Stream(
          req.key,
          req.accountId,
          req.itemId,
          req.blobIdx,
          streamInput,
          (chunk) => {
            decryptedChunks.push(chunk);
          },
          {
            expectedPlaintextBytes: req.expectedPlaintextSize,
            expectedPlaintextSha256Hex: req.expectedPlaintextSha256,
            onProgress: (plainDone) => {
              req.onProgress?.(plainDone, req.expectedPlaintextSize);
            },
          },
        );
        const bytes = concatChunks(decryptedChunks);
        if (bytes.byteLength !== req.expectedPlaintextSize) {
          return cloudFailed({
            status: 422,
            code: CloudFailureCode.INTEGRITY_MISMATCH,
            message: `decrypted size ${bytes.byteLength} != expected ${req.expectedPlaintextSize}`,
          });
        }
        return cloudOk({ bytes, result });
      } catch (err) {
        if (err instanceof CloudEnvelopeError) {
          if (err.reason === "TruncatedData" || err.reason === "Io") {
            return cloudFailed({
              status: null,
              code: "stream_truncated",
              message: err.message,
            });
          }
          return cloudFailed({
            status: 422,
            code: CloudFailureCode.INTEGRITY_MISMATCH,
            message: `${err.reason}: ${err.message}`,
          });
        }
        return cloudFailed({
          status: null,
          code: null,
          message: err instanceof Error ? err.message : "R2 download stream failed",
        });
      }
    } finally {
      clearTimeout(timer);
    }
  }
}

function concatChunks(chunks: readonly Uint8Array[]): Uint8Array<ArrayBuffer> {
  let total = 0;
  for (const c of chunks) total += c.byteLength;
  const out = new Uint8Array(total);
  let offset = 0;
  for (const c of chunks) {
    out.set(c, offset);
    offset += c.byteLength;
  }
  return out;
}

function mapR2HttpErrorCode(op: "put" | "get", status: number): string {
  switch (status) {
    case 403:
      return CloudFailureCode.PRESIGNED_EXPIRED;
    case 404:
      return CloudFailureCode.NOT_FOUND;
    case 429:
      return CloudFailureCode.RATE_LIMITED;
    default:
      return `r2_${op}_http_${status}`;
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
