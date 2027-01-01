/**
 * Pure WebCrypto `CloudEnvelope` v1/v2 encryption and decryption.
 *
 * Byte-for-byte compatible with Rust (`crates/crosspaste-crypto/src/cloud_envelope`),
 * Android (JDK AES-256-GCM), and iOS (OpenSSL 3 AES-256-GCM), verified against
 * `crates/crosspaste-crypto/tests/fixtures/cloud-envelope-vectors.json`:
 *
 * - Base AAD (`buildBaseAad`):
 *   `"crosspaste-cloud-envelope-v1" || 0x00 || len32be(accountId) || accountId || len32be(itemId) || itemId || int32be(blobIdx)`
 * - Envelope v1 (`blobIdx = -1` for inline manifest):
 *   `0x01 || nonce(12B) || ciphertext || tag(16B)`
 * - Envelope v2 (`blobIdx >= 0` for streaming R2 blobs, O(chunkSize) RAM):
 *   - Header (13B): `0x02 || u32be(chunkSize) || noncePrefix(8B)`
 *   - Chunk `k`: `nonce = noncePrefix(8B) || u32be(k)`,
 *     `chunkAad = baseAad || u32be(k) || u8(isFinal)`,
 *     body `ciphertext || tag(16B)`
 *   - 0-byte blob emits 1 chunk (`k = 0`, `plainLen = 0`, `isFinal = 1`, 29B total).
 */

import {
  StreamingSha256,
  constantTimeEqualAscii,
  toArrayBufferView,
  utf8DecodeStrict,
  utf8Encode,
} from "./encoding";
import {
  AAD_DOMAIN,
  CloudEnvelopeError,
  DEFAULT_CHUNK_SIZE_BYTES,
  INLINE_BLOB_IDX,
  KEY_SIZE_BYTES,
  MAX_INLINE_CIPHER_BYTES,
  NONCE_SIZE_BYTES,
  TAG_SIZE_BYTES,
  V1_OVERHEAD_BYTES,
  V2_HEADER_SIZE_BYTES,
  V2_NONCE_PREFIX_SIZE_BYTES,
  VERSION_V1,
  VERSION_V2,
  isValidSha256Hex,
  validateChunkSize,
} from "./envelope-types";
import {
  decodeCloudItemPayloadV1,
  encodeCloudItemPayloadV1,
  type CloudItemPayloadV1,
} from "./payload";

const AAD_DOMAIN_BYTES = utf8Encode(AAD_DOMAIN);
const MAX_U32 = 0xffffffff;
const MAX_I32 = 0x7fffffff;

export type AesGcmKeyInput = Uint8Array | CryptoKey;

export interface CloudEnvelopeV2Header {
  readonly chunkSize: number;
  readonly noncePrefix: Uint8Array<ArrayBuffer>;
}

export interface CloudBlobEncryptResult {
  readonly plaintextBytes: number;
  readonly ciphertextBytes: number;
  readonly chunkCount: number;
  readonly chunkSize: number;
  readonly plaintextSha256Hex: string;
}

export interface CloudBlobDecryptResult {
  readonly plaintextBytes: number;
  readonly ciphertextBytes: number;
  readonly chunkCount: number;
  readonly chunkSize: number;
  readonly plaintextSha256Hex: string;
}

export interface CloudBlobDownloadCheckpoint {
  readonly header: CloudEnvelopeV2Header;
  readonly completedChunks: number;
  readonly plaintextBytesWritten: number;
  readonly ciphertextBytesConsumed: number;
}

export interface EncryptBlobV2Options {
  chunkSize?: number;
  noncePrefix?: Uint8Array;
  onProgress?: (plaintextBytes: number, ciphertextBytes: number) => void;
}

export interface DecryptBlobV2Options {
  expectedPlaintextSha256Hex?: string;
  expectedPlaintextBytes?: number;
  onChunkVerified?: (checkpoint: CloudBlobDownloadCheckpoint) => void | Promise<void>;
  onProgress?: (plaintextBytes: number, ciphertextBytes: number) => void;
}

export type ByteStreamInput =
  | Uint8Array
  | ReadableStream<Uint8Array>
  | AsyncIterable<Uint8Array>;

export type ByteChunkSink = (chunk: Uint8Array<ArrayBuffer>) => void | Promise<void>;

// ─── Key Import ─────────────────────────────────────────────────────────

async function resolveAesGcmKey(
  key: AesGcmKeyInput,
  usage: "encrypt" | "decrypt",
): Promise<CryptoKey> {
  if (!(key instanceof Uint8Array)) {
    if (key.algorithm.name !== "AES-GCM") {
      throw new CloudEnvelopeError(
        "InvalidKey",
        `Expected AES-GCM CryptoKey, got ${key.algorithm.name}`,
      );
    }
    return key;
  }
  if (key.byteLength !== KEY_SIZE_BYTES) {
    throw new CloudEnvelopeError(
      "InvalidKey",
      `AES-256-GCM key must be ${KEY_SIZE_BYTES} bytes, got ${key.byteLength}`,
    );
  }
  try {
    return await crypto.subtle.importKey(
      "raw",
      toArrayBufferView(key),
      { name: "AES-GCM" },
      false,
      [usage],
    );
  } catch (cause) {
    throw new CloudEnvelopeError("InvalidKey", "Failed to import AES-256-GCM key", {
      cause,
    });
  }
}

// ─── AAD & Header Primitives ────────────────────────────────────────────

/**
 * Builds canonical base AAD:
 * `"crosspaste-cloud-envelope-v1" || 0x00 || len32be(accountId) || accountId || len32be(itemId) || itemId || int32be(blobIdx)`.
 */
export function buildBaseAad(
  accountId: string,
  itemId: string,
  blobIdx: number,
): Uint8Array<ArrayBuffer> {
  if (accountId.length === 0) {
    throw new CloudEnvelopeError("InvalidInput", "accountId must not be empty");
  }
  if (itemId.length === 0) {
    throw new CloudEnvelopeError("InvalidInput", "itemId must not be empty");
  }
  if (!Number.isInteger(blobIdx) || blobIdx < INLINE_BLOB_IDX || blobIdx > MAX_I32) {
    throw new CloudEnvelopeError(
      "InvalidInput",
      `blobIdx must be an int32 >= ${INLINE_BLOB_IDX}, got ${blobIdx}`,
    );
  }

  const accountBytes = utf8Encode(accountId);
  const itemBytes = utf8Encode(itemId);
  if (accountBytes.byteLength > MAX_U32 || itemBytes.byteLength > MAX_U32) {
    throw new CloudEnvelopeError(
      "InvalidInput",
      "accountId or itemId UTF-8 byte length exceeds u32::MAX",
    );
  }

  const totalLen =
    AAD_DOMAIN_BYTES.byteLength +
    1 +
    4 +
    accountBytes.byteLength +
    4 +
    itemBytes.byteLength +
    4;
  const out = new Uint8Array(totalLen);
  const view = new DataView(out.buffer);
  let offset = 0;

  out.set(AAD_DOMAIN_BYTES, offset);
  offset += AAD_DOMAIN_BYTES.byteLength;
  out[offset++] = 0x00;

  view.setUint32(offset, accountBytes.byteLength, false);
  offset += 4;
  out.set(accountBytes, offset);
  offset += accountBytes.byteLength;

  view.setUint32(offset, itemBytes.byteLength, false);
  offset += 4;
  out.set(itemBytes, offset);
  offset += itemBytes.byteLength;

  view.setInt32(offset, blobIdx, false);
  return out;
}

/** Builds 12-byte GCM nonce for v2 chunk `chunkIndex`: `noncePrefix(8B) || u32be(chunkIndex)`. */
export function buildV2ChunkNonce(
  noncePrefix: Uint8Array,
  chunkIndex: number,
): Uint8Array<ArrayBuffer> {
  if (noncePrefix.byteLength !== V2_NONCE_PREFIX_SIZE_BYTES) {
    throw new CloudEnvelopeError(
      "InvalidInput",
      `noncePrefix must be ${V2_NONCE_PREFIX_SIZE_BYTES} bytes, got ${noncePrefix.byteLength}`,
    );
  }
  if (!Number.isInteger(chunkIndex) || chunkIndex < 0 || chunkIndex > MAX_U32) {
    throw new CloudEnvelopeError(
      "ChunkLimitExceeded",
      `v2 chunkIndex out of u32 range: ${chunkIndex}`,
    );
  }
  const nonce = new Uint8Array(NONCE_SIZE_BYTES);
  nonce.set(noncePrefix, 0);
  new DataView(nonce.buffer).setUint32(V2_NONCE_PREFIX_SIZE_BYTES, chunkIndex, false);
  return nonce;
}

/** Builds per-chunk AAD for v2 chunk `chunkIndex`: `baseAad || u32be(chunkIndex) || u8(isFinal)`. */
export function buildV2ChunkAad(
  baseAad: Uint8Array,
  chunkIndex: number,
  isFinal: boolean,
): Uint8Array<ArrayBuffer> {
  if (!Number.isInteger(chunkIndex) || chunkIndex < 0 || chunkIndex > MAX_U32) {
    throw new CloudEnvelopeError(
      "ChunkLimitExceeded",
      `v2 chunkIndex out of u32 range: ${chunkIndex}`,
    );
  }
  const aad = new Uint8Array(baseAad.byteLength + 5);
  aad.set(baseAad, 0);
  new DataView(aad.buffer).setUint32(baseAad.byteLength, chunkIndex, false);
  aad[baseAad.byteLength + 4] = isFinal ? 1 : 0;
  return aad;
}

/** Encodes the 13-byte v2 streaming header: `0x02 || u32be(chunkSize) || noncePrefix(8B)`. */
export function encodeV2Header(
  chunkSize: number,
  noncePrefix: Uint8Array,
): Uint8Array<ArrayBuffer> {
  validateChunkSize(chunkSize);
  if (noncePrefix.byteLength !== V2_NONCE_PREFIX_SIZE_BYTES) {
    throw new CloudEnvelopeError(
      "InvalidInput",
      `noncePrefix must be ${V2_NONCE_PREFIX_SIZE_BYTES} bytes, got ${noncePrefix.byteLength}`,
    );
  }
  const header = new Uint8Array(V2_HEADER_SIZE_BYTES);
  header[0] = VERSION_V2;
  new DataView(header.buffer).setUint32(1, chunkSize, false);
  header.set(noncePrefix, 5);
  return header;
}

/** Parses and validates a 13-byte v2 streaming header. */
export function decodeV2Header(headerBytes: Uint8Array): CloudEnvelopeV2Header {
  if (headerBytes.byteLength < V2_HEADER_SIZE_BYTES) {
    throw new CloudEnvelopeError(
      "TruncatedData",
      `CloudEnvelope v2 header truncated: expected ${V2_HEADER_SIZE_BYTES} bytes, got ${headerBytes.byteLength}`,
    );
  }
  if (headerBytes[0] !== VERSION_V2) {
    throw new CloudEnvelopeError(
      "UnsupportedVersion",
      `unsupported CloudEnvelope v2 version byte: 0x${headerBytes[0].toString(16).padStart(2, "0")}`,
    );
  }
  const view = new DataView(
    headerBytes.buffer,
    headerBytes.byteOffset,
    V2_HEADER_SIZE_BYTES,
  );
  const chunkSize = view.getUint32(1, false);
  validateChunkSize(chunkSize);
  const noncePrefix = new Uint8Array(V2_NONCE_PREFIX_SIZE_BYTES);
  noncePrefix.set(headerBytes.subarray(5, V2_HEADER_SIZE_BYTES));
  return { chunkSize, noncePrefix };
}

/**
 * Computes exact encrypted wire size in bytes of a v2 streaming blob so callers
 * can set exact `Content-Length` headers prior to R2 upload.
 */
export function computeEncryptedBlobSize(
  plaintextBytes: number,
  chunkSize: number = DEFAULT_CHUNK_SIZE_BYTES,
): number {
  validateChunkSize(chunkSize);
  if (!Number.isSafeInteger(plaintextBytes) || plaintextBytes < 0) {
    throw new CloudEnvelopeError(
      "InvalidInput",
      `plaintextBytes must be a non-negative integer, got ${plaintextBytes}`,
    );
  }
  if (plaintextBytes === 0) {
    return V2_HEADER_SIZE_BYTES + TAG_SIZE_BYTES;
  }
  const chunkCount = Math.floor((plaintextBytes - 1) / chunkSize) + 1;
  if (chunkCount > MAX_U32 + 1) {
    throw new CloudEnvelopeError(
      "ChunkLimitExceeded",
      `plaintext size ${plaintextBytes} exceeds u32 chunk limit for chunkSize=${chunkSize}`,
    );
  }
  const total = V2_HEADER_SIZE_BYTES + plaintextBytes + chunkCount * TAG_SIZE_BYTES;
  if (!Number.isSafeInteger(total)) {
    throw new CloudEnvelopeError(
      "ChunkLimitExceeded",
      "encrypted blob size exceeds safe integer range",
    );
  }
  return total;
}

// ─── CloudEnvelope v1 ───────────────────────────────────────────────────

/** Encrypts `plaintext` as a `CloudEnvelope` v1 envelope using a random 12-byte nonce. */
export async function encryptV1(
  key: AesGcmKeyInput,
  accountId: string,
  itemId: string,
  plaintext: Uint8Array,
  blobIdx: number = INLINE_BLOB_IDX,
): Promise<Uint8Array<ArrayBuffer>> {
  const nonce = new Uint8Array(NONCE_SIZE_BYTES);
  crypto.getRandomValues(nonce);
  return encryptV1WithNonce(key, accountId, itemId, plaintext, nonce, blobIdx);
}

/** Deterministic v1 encryption with caller-provided 12-byte nonce (for golden vector tests). */
export async function encryptV1WithNonce(
  key: AesGcmKeyInput,
  accountId: string,
  itemId: string,
  plaintext: Uint8Array,
  nonce: Uint8Array,
  blobIdx: number = INLINE_BLOB_IDX,
): Promise<Uint8Array<ArrayBuffer>> {
  const cryptoKey = await resolveAesGcmKey(key, "encrypt");
  if (nonce.byteLength !== NONCE_SIZE_BYTES) {
    throw new CloudEnvelopeError(
      "InvalidInput",
      `nonce must be ${NONCE_SIZE_BYTES} bytes, got ${nonce.byteLength}`,
    );
  }
  const aad = buildBaseAad(accountId, itemId, blobIdx);
  let encrypted: ArrayBuffer;
  try {
    encrypted = await crypto.subtle.encrypt(
      {
        name: "AES-GCM",
        iv: toArrayBufferView(nonce),
        additionalData: aad,
        tagLength: TAG_SIZE_BYTES * 8,
      },
      cryptoKey,
      toArrayBufferView(plaintext),
    );
  } catch (cause) {
    throw new CloudEnvelopeError(
      "AuthenticationFailed",
      "CloudEnvelope v1 encryption failed",
      { cause },
    );
  }
  const ctWithTag = new Uint8Array(encrypted);
  const out = new Uint8Array(1 + NONCE_SIZE_BYTES + ctWithTag.byteLength);
  out[0] = VERSION_V1;
  out.set(nonce, 1);
  out.set(ctWithTag, 1 + NONCE_SIZE_BYTES);
  return out;
}

/** Decrypts and authenticates a `CloudEnvelope` v1 envelope. */
export async function decryptV1(
  key: AesGcmKeyInput,
  accountId: string,
  itemId: string,
  envelope: Uint8Array,
  blobIdx: number = INLINE_BLOB_IDX,
): Promise<Uint8Array<ArrayBuffer>> {
  const cryptoKey = await resolveAesGcmKey(key, "decrypt");
  const aad = buildBaseAad(accountId, itemId, blobIdx);
  if (envelope.byteLength === 0) {
    throw new CloudEnvelopeError("TruncatedData", "CloudEnvelope v1 is empty");
  }
  if (envelope[0] !== VERSION_V1) {
    throw new CloudEnvelopeError(
      "UnsupportedVersion",
      `unsupported CloudEnvelope v1 version byte: 0x${envelope[0].toString(16).padStart(2, "0")}`,
    );
  }
  if (envelope.byteLength < V1_OVERHEAD_BYTES) {
    throw new CloudEnvelopeError(
      "TruncatedData",
      `CloudEnvelope v1 truncated: expected at least ${V1_OVERHEAD_BYTES} bytes, got ${envelope.byteLength}`,
    );
  }
  const nonce = envelope.subarray(1, 1 + NONCE_SIZE_BYTES);
  const ctWithTag = envelope.subarray(1 + NONCE_SIZE_BYTES);
  try {
    const decrypted = await crypto.subtle.decrypt(
      {
        name: "AES-GCM",
        iv: toArrayBufferView(nonce),
        additionalData: aad,
        tagLength: TAG_SIZE_BYTES * 8,
      },
      cryptoKey,
      toArrayBufferView(ctWithTag),
    );
    return new Uint8Array(decrypted);
  } catch (cause) {
    throw new CloudEnvelopeError(
      "AuthenticationFailed",
      "CloudEnvelope v1 authentication failed (accountId/itemId/blobIdx/key mismatch or tampered ciphertext)",
      { cause },
    );
  }
}

/** Validates, encodes, and encrypts `payload` as a v1 inline manifest (`blobIdx = -1`). */
export async function encryptPayloadV1(
  key: AesGcmKeyInput,
  accountId: string,
  payload: CloudItemPayloadV1,
  itemId: string = payload.pasteUuid,
  enforceInlineSizeLimit = true,
): Promise<Uint8Array<ArrayBuffer>> {
  const json = encodeCloudItemPayloadV1(payload);
  const envelope = await encryptV1(
    key,
    accountId,
    itemId,
    utf8Encode(json),
    INLINE_BLOB_IDX,
  );
  if (enforceInlineSizeLimit && envelope.byteLength > MAX_INLINE_CIPHER_BYTES) {
    throw new CloudEnvelopeError(
      "InvalidPayload",
      `encrypted inline manifest size ${envelope.byteLength} exceeds max ${MAX_INLINE_CIPHER_BYTES} bytes`,
    );
  }
  return envelope;
}

/** Decrypts a v1 inline manifest (`blobIdx = -1`) and decodes a validated `CloudItemPayloadV1`. */
export async function decryptPayloadV1(
  key: AesGcmKeyInput,
  accountId: string,
  itemId: string,
  envelope: Uint8Array,
): Promise<CloudItemPayloadV1> {
  const plaintext = await decryptV1(
    key,
    accountId,
    itemId,
    envelope,
    INLINE_BLOB_IDX,
  );
  let jsonText: string;
  try {
    jsonText = utf8DecodeStrict(plaintext);
  } catch (cause) {
    throw new CloudEnvelopeError(
      "InvalidPayload",
      "decrypted CloudItemPayloadV1 is not valid UTF-8",
      { cause },
    );
  }
  return decodeCloudItemPayloadV1(jsonText);
}

// ─── SHA-256 Verification ───────────────────────────────────────────────

/** Verifies `actualSha256Hex` against `expectedSha256Hex` in constant time. */
export function verifyPlaintextSha256(
  actualSha256Hex: string,
  expectedSha256Hex: string,
): void {
  if (!isValidSha256Hex(expectedSha256Hex) || !isValidSha256Hex(actualSha256Hex)) {
    throw new CloudEnvelopeError(
      "InvalidPayload",
      "SHA-256 digest must be 64 hex characters",
    );
  }
  const expected = expectedSha256Hex.toLowerCase();
  const actual = actualSha256Hex.toLowerCase();
  if (!constantTimeEqualAscii(expected, actual)) {
    throw new CloudEnvelopeError(
      "Sha256Mismatch",
      `CloudEnvelope v2 plaintext SHA-256 mismatch: expected=${expected}, actual=${actual}`,
    );
  }
}

// ─── CloudEnvelope v2 Streaming Reader Helper ───────────────────────────

class BytePuller {
  private readonly iterator: AsyncIterator<Uint8Array>;
  private pending: Uint8Array | null = null;
  private pendingOffset = 0;
  private done = false;

  constructor(input: ByteStreamInput) {
    if (input instanceof Uint8Array) {
      this.iterator = (async function* () {
        if (input.byteLength > 0) yield input;
      })();
    } else if (Symbol.asyncIterator in input) {
      this.iterator = input[Symbol.asyncIterator]();
    } else {
      const reader = input.getReader();
      this.iterator = (async function* () {
        try {
          while (true) {
            const { value, done } = await reader.read();
            if (done) break;
            if (value && value.byteLength > 0) yield value;
          }
        } finally {
          reader.releaseLock();
        }
      })();
    }
  }

  /** Fills `dest[startOffset..startOffset + maxLen]`, returning the number of bytes written. */
  async readUpTo(
    dest: Uint8Array,
    startOffset: number,
    maxLen: number,
  ): Promise<number> {
    let written = 0;
    while (written < maxLen) {
      if (!this.pending || this.pendingOffset >= this.pending.byteLength) {
        if (this.done) break;
        const next = await this.iterator.next();
        if (next.done) {
          this.done = true;
          this.pending = null;
          break;
        }
        if (next.value.byteLength === 0) continue;
        this.pending = next.value;
        this.pendingOffset = 0;
      }
      const available = this.pending.byteLength - this.pendingOffset;
      const take = Math.min(available, maxLen - written);
      dest.set(
        this.pending.subarray(this.pendingOffset, this.pendingOffset + take),
        startOffset + written,
      );
      this.pendingOffset += take;
      written += take;
    }
    return written;
  }

  async close(): Promise<void> {
    if (!this.done && this.iterator.return) {
      await this.iterator.return();
      this.done = true;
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

// ─── CloudEnvelope v2 Encrypt ───────────────────────────────────────────

/**
 * Streams plaintext from `input` into `onChunk` using `CloudEnvelope` v2 chunked
 * AES-256-GCM with constant `O(chunkSize)` memory.
 */
export async function encryptBlobV2Stream(
  key: AesGcmKeyInput,
  accountId: string,
  itemId: string,
  blobIdx: number,
  input: ByteStreamInput,
  onChunk: ByteChunkSink,
  options: EncryptBlobV2Options = {},
): Promise<CloudBlobEncryptResult> {
  const cryptoKey = await resolveAesGcmKey(key, "encrypt");
  if (!Number.isInteger(blobIdx) || blobIdx < 0 || blobIdx > MAX_I32) {
    throw new CloudEnvelopeError(
      "InvalidInput",
      `CloudEnvelope v2 requires blobIdx >= 0, got ${blobIdx}`,
    );
  }
  const chunkSize = options.chunkSize ?? DEFAULT_CHUNK_SIZE_BYTES;
  validateChunkSize(chunkSize);

  const noncePrefix =
    options.noncePrefix !== undefined
      ? toArrayBufferView(options.noncePrefix)
      : (() => {
          const p = new Uint8Array(V2_NONCE_PREFIX_SIZE_BYTES);
          crypto.getRandomValues(p);
          return p;
        })();

  const header = encodeV2Header(chunkSize, noncePrefix);
  const baseAad = buildBaseAad(accountId, itemId, blobIdx);

  const plainBuf = new Uint8Array(chunkSize);
  const peekBuf = new Uint8Array(1);
  const nonceBuf = new Uint8Array(NONCE_SIZE_BYTES);
  nonceBuf.set(noncePrefix, 0);
  const nonceView = new DataView(nonceBuf.buffer);
  const chunkAad = new Uint8Array(baseAad.byteLength + 5);
  chunkAad.set(baseAad, 0);
  const aadView = new DataView(chunkAad.buffer);

  const hasher = new StreamingSha256();
  const puller = new BytePuller(input);

  let hasPeek = false;
  let plaintextTotal = 0;
  let ciphertextTotal = 0;
  let chunkIndex = 0;

  try {
    await onChunk(header);
    ciphertextTotal += header.byteLength;

    while (true) {
      let filled = 0;
      if (hasPeek) {
        plainBuf[0] = peekBuf[0];
        filled = 1;
        hasPeek = false;
      }
      filled += await puller.readUpTo(plainBuf, filled, chunkSize - filled);

      let isFinal: boolean;
      if (filled < chunkSize) {
        isFinal = true;
      } else {
        const peekRead = await puller.readUpTo(peekBuf, 0, 1);
        if (peekRead === 0) {
          isFinal = true;
        } else {
          hasPeek = true;
          isFinal = false;
        }
      }

      if ((!isFinal && chunkIndex === MAX_U32) || chunkIndex > MAX_U32) {
        throw new CloudEnvelopeError(
          "ChunkLimitExceeded",
          `CloudEnvelope v2 chunk index exceeded u32 limit (${MAX_U32})`,
        );
      }

      nonceView.setUint32(V2_NONCE_PREFIX_SIZE_BYTES, chunkIndex, false);
      aadView.setUint32(baseAad.byteLength, chunkIndex, false);
      chunkAad[baseAad.byteLength + 4] = isFinal ? 1 : 0;

      const slice = plainBuf.subarray(0, filled);
      if (filled > 0) {
        hasher.update(slice);
      }

      let encrypted: ArrayBuffer;
      try {
        encrypted = await crypto.subtle.encrypt(
          {
            name: "AES-GCM",
            iv: nonceBuf,
            additionalData: chunkAad,
            tagLength: TAG_SIZE_BYTES * 8,
          },
          cryptoKey,
          slice,
        );
      } catch (cause) {
        throw new CloudEnvelopeError(
          "AuthenticationFailed",
          `CloudEnvelope v2 encryption failed at chunkIndex=${chunkIndex}`,
          { cause },
        );
      }

      const cipherChunk = new Uint8Array(encrypted);
      await onChunk(cipherChunk);

      plaintextTotal += filled;
      ciphertextTotal += cipherChunk.byteLength;
      chunkIndex += 1;

      options.onProgress?.(plaintextTotal, ciphertextTotal);
      if (isFinal) break;
    }

    return {
      plaintextBytes: plaintextTotal,
      ciphertextBytes: ciphertextTotal,
      chunkCount: chunkIndex,
      chunkSize,
      plaintextSha256Hex: hasher.digestHex(),
    };
  } finally {
    await puller.close();
  }
}

/** In-memory convenience wrapper around `encryptBlobV2Stream` returning `{ envelope, result }`. */
export async function encryptBlobV2(
  key: AesGcmKeyInput,
  accountId: string,
  itemId: string,
  blobIdx: number,
  plaintext: Uint8Array,
  options: EncryptBlobV2Options = {},
): Promise<{
  envelope: Uint8Array<ArrayBuffer>;
  result: CloudBlobEncryptResult;
}> {
  const chunks: Uint8Array[] = [];
  const result = await encryptBlobV2Stream(
    key,
    accountId,
    itemId,
    blobIdx,
    plaintext,
    (chunk) => {
      chunks.push(chunk);
    },
    options,
  );
  return { envelope: concatChunks(chunks), result };
}

// ─── CloudEnvelope v2 Decrypt ───────────────────────────────────────────

/**
 * Streams and authenticates a `CloudEnvelope` v2 ciphertext stream from `input` into
 * `onChunk` with constant `O(chunkSize)` memory.
 */
export async function decryptBlobV2Stream(
  key: AesGcmKeyInput,
  accountId: string,
  itemId: string,
  blobIdx: number,
  input: ByteStreamInput,
  onChunk: ByteChunkSink,
  options: DecryptBlobV2Options = {},
): Promise<CloudBlobDecryptResult> {
  return decryptBlobV2Core(
    key,
    accountId,
    itemId,
    blobIdx,
    input,
    onChunk,
    null,
    options,
  );
}

/**
 * Resumes streaming `CloudEnvelope` v2 decryption from a chunk-aligned checkpoint
 * (e.g. HTTP 206 Partial Content starting at `checkpoint.ciphertextBytesConsumed`).
 * Returns an empty `plaintextSha256Hex`; callers must verify full-file SHA-256 separately.
 */
export async function decryptBlobV2FromCheckpointStream(
  key: AesGcmKeyInput,
  accountId: string,
  itemId: string,
  blobIdx: number,
  checkpoint: CloudBlobDownloadCheckpoint,
  input: ByteStreamInput,
  onChunk: ByteChunkSink,
  options: DecryptBlobV2Options = {},
): Promise<CloudBlobDecryptResult> {
  if (
    !Number.isInteger(checkpoint.completedChunks) ||
    checkpoint.completedChunks <= 0 ||
    !Number.isSafeInteger(checkpoint.plaintextBytesWritten) ||
    checkpoint.plaintextBytesWritten < 0 ||
    !Number.isSafeInteger(checkpoint.ciphertextBytesConsumed) ||
    checkpoint.ciphertextBytesConsumed < V2_HEADER_SIZE_BYTES
  ) {
    throw new CloudEnvelopeError(
      "InvalidInput",
      "invalid checkpoint bounds for resumed decryption",
    );
  }
  return decryptBlobV2Core(
    key,
    accountId,
    itemId,
    blobIdx,
    input,
    onChunk,
    checkpoint,
    { ...options, expectedPlaintextSha256Hex: undefined },
  );
}

/** In-memory convenience wrapper around `decryptBlobV2Stream` returning `{ plaintext, result }`. */
export async function decryptBlobV2(
  key: AesGcmKeyInput,
  accountId: string,
  itemId: string,
  blobIdx: number,
  envelope: Uint8Array,
  options: DecryptBlobV2Options = {},
): Promise<{
  plaintext: Uint8Array<ArrayBuffer>;
  result: CloudBlobDecryptResult;
}> {
  const chunks: Uint8Array[] = [];
  const result = await decryptBlobV2Stream(
    key,
    accountId,
    itemId,
    blobIdx,
    envelope,
    (chunk) => {
      chunks.push(chunk);
    },
    options,
  );
  return { plaintext: concatChunks(chunks), result };
}

async function decryptBlobV2Core(
  key: AesGcmKeyInput,
  accountId: string,
  itemId: string,
  blobIdx: number,
  input: ByteStreamInput,
  onChunk: ByteChunkSink,
  resumeFrom: CloudBlobDownloadCheckpoint | null,
  options: DecryptBlobV2Options,
): Promise<CloudBlobDecryptResult> {
  const cryptoKey = await resolveAesGcmKey(key, "decrypt");
  if (!Number.isInteger(blobIdx) || blobIdx < 0 || blobIdx > MAX_I32) {
    throw new CloudEnvelopeError(
      "InvalidInput",
      `CloudEnvelope v2 requires blobIdx >= 0, got ${blobIdx}`,
    );
  }

  let normalizedExpectedSha: string | null = null;
  if (options.expectedPlaintextSha256Hex !== undefined) {
    if (!isValidSha256Hex(options.expectedPlaintextSha256Hex)) {
      throw new CloudEnvelopeError(
        "InvalidPayload",
        "expectedPlaintextSha256Hex must be 64 hex characters",
      );
    }
    normalizedExpectedSha = options.expectedPlaintextSha256Hex.toLowerCase();
  }

  const puller = new BytePuller(input);

  try {
    let header: CloudEnvelopeV2Header;
    let plaintextTotal: number;
    let ciphertextTotal: number;
    let chunkIndex: number;

    if (resumeFrom !== null) {
      validateChunkSize(resumeFrom.header.chunkSize);
      if (resumeFrom.header.noncePrefix.byteLength !== V2_NONCE_PREFIX_SIZE_BYTES) {
        throw new CloudEnvelopeError(
          "InvalidInput",
          `checkpoint noncePrefix must be ${V2_NONCE_PREFIX_SIZE_BYTES} bytes`,
        );
      }
      header = resumeFrom.header;
      plaintextTotal = resumeFrom.plaintextBytesWritten;
      ciphertextTotal = resumeFrom.ciphertextBytesConsumed;
      chunkIndex = resumeFrom.completedChunks;
    } else {
      const headerBuf = new Uint8Array(V2_HEADER_SIZE_BYTES);
      const headerRead = await puller.readUpTo(headerBuf, 0, V2_HEADER_SIZE_BYTES);
      if (headerRead < V2_HEADER_SIZE_BYTES) {
        throw new CloudEnvelopeError(
          "TruncatedData",
          `CloudEnvelope v2 header truncated: expected ${V2_HEADER_SIZE_BYTES} bytes, got ${headerRead}`,
        );
      }
      header = decodeV2Header(headerBuf);
      plaintextTotal = 0;
      ciphertextTotal = V2_HEADER_SIZE_BYTES;
      chunkIndex = 0;
    }

    const chunkSize = header.chunkSize;
    const maxCipherChunkSize = chunkSize + TAG_SIZE_BYTES;
    const baseAad = buildBaseAad(accountId, itemId, blobIdx);

    const cipherBuf = new Uint8Array(maxCipherChunkSize);
    const peekBuf = new Uint8Array(1);
    const nonceBuf = new Uint8Array(NONCE_SIZE_BYTES);
    nonceBuf.set(header.noncePrefix, 0);
    const nonceView = new DataView(nonceBuf.buffer);
    const chunkAad = new Uint8Array(baseAad.byteLength + 5);
    chunkAad.set(baseAad, 0);
    const aadView = new DataView(chunkAad.buffer);

    const hasher = new StreamingSha256();
    let hasPeek = false;

    while (true) {
      let filled = 0;
      if (hasPeek) {
        cipherBuf[0] = peekBuf[0];
        filled = 1;
        hasPeek = false;
      }
      filled += await puller.readUpTo(
        cipherBuf,
        filled,
        maxCipherChunkSize - filled,
      );

      if (filled === 0) {
        throw new CloudEnvelopeError(
          "TruncatedData",
          `CloudEnvelope v2 stream ended before final chunk (chunkIndex=${chunkIndex})`,
        );
      }
      if (filled < TAG_SIZE_BYTES) {
        throw new CloudEnvelopeError(
          "TruncatedData",
          `CloudEnvelope v2 chunk ${chunkIndex} truncated: ${filled} bytes < ${TAG_SIZE_BYTES} tag size`,
        );
      }

      let isFinal: boolean;
      if (filled < maxCipherChunkSize) {
        isFinal = true;
      } else {
        const peekRead = await puller.readUpTo(peekBuf, 0, 1);
        if (peekRead === 0) {
          isFinal = true;
        } else {
          hasPeek = true;
          isFinal = false;
        }
      }

      const plainLen = filled - TAG_SIZE_BYTES;
      if (
        isFinal &&
        options.expectedPlaintextBytes !== undefined &&
        plaintextTotal + plainLen < options.expectedPlaintextBytes
      ) {
        throw new CloudEnvelopeError(
          "TruncatedData",
          `CloudEnvelope v2 stream truncated at chunkIndex=${chunkIndex}: received ${plaintextTotal + plainLen} of ${options.expectedPlaintextBytes} plaintext bytes`,
        );
      }

      if (chunkIndex > 0 && filled === TAG_SIZE_BYTES) {
        throw new CloudEnvelopeError(
          "InvalidPayload",
          `non-canonical empty trailing chunk at chunkIndex=${chunkIndex}`,
        );
      }
      if ((!isFinal && chunkIndex === MAX_U32) || chunkIndex > MAX_U32) {
        throw new CloudEnvelopeError(
          "ChunkLimitExceeded",
          `CloudEnvelope v2 chunk index exceeded u32 limit (${MAX_U32})`,
        );
      }

      nonceView.setUint32(V2_NONCE_PREFIX_SIZE_BYTES, chunkIndex, false);
      aadView.setUint32(baseAad.byteLength, chunkIndex, false);
      chunkAad[baseAad.byteLength + 4] = isFinal ? 1 : 0;

      let plainBuf: ArrayBuffer;
      try {
        plainBuf = await crypto.subtle.decrypt(
          {
            name: "AES-GCM",
            iv: nonceBuf,
            additionalData: chunkAad,
            tagLength: TAG_SIZE_BYTES * 8,
          },
          cryptoKey,
          cipherBuf.subarray(0, filled),
        );
      } catch (cause) {
        throw new CloudEnvelopeError(
          "AuthenticationFailed",
          `CloudEnvelope v2 authentication failed at chunkIndex=${chunkIndex} (isFinal=${isFinal})`,
          { cause },
        );
      }

      const plainChunk = new Uint8Array(plainBuf);
      if (plainChunk.byteLength > 0) {
        if (resumeFrom === null) {
          hasher.update(plainChunk);
        }
        await onChunk(plainChunk);
      }

      plaintextTotal += plainChunk.byteLength;
      ciphertextTotal += filled;
      chunkIndex += 1;

      if (!isFinal && options.onChunkVerified) {
        await options.onChunkVerified({
          header,
          completedChunks: chunkIndex,
          plaintextBytesWritten: plaintextTotal,
          ciphertextBytesConsumed: ciphertextTotal,
        });
      }
      options.onProgress?.(plaintextTotal, ciphertextTotal);

      if (isFinal) break;
    }

    const actualSha256Hex = resumeFrom === null ? hasher.digestHex() : "";
    if (normalizedExpectedSha !== null) {
      verifyPlaintextSha256(actualSha256Hex, normalizedExpectedSha);
    }

    return {
      plaintextBytes: plaintextTotal,
      ciphertextBytes: ciphertextTotal,
      chunkCount: chunkIndex,
      chunkSize,
      plaintextSha256Hex: actualSha256Hex,
    };
  } finally {
    await puller.close();
  }
}
