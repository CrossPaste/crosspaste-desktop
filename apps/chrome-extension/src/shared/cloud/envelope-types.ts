/**
 * Shared constants and structured error types for `CloudEnvelope` v1/v2,
 * byte-aligned with `crates/crosspaste-crypto/src/cloud_envelope/mod.rs` and
 * `crates/crosspaste-crypto/tests/fixtures/cloud-envelope-vectors.json`.
 */

export const AAD_DOMAIN = "crosspaste-cloud-envelope-v1";
export const ALGORITHM = "AES-256-GCM";

export const KEY_SIZE_BYTES = 32;
export const NONCE_SIZE_BYTES = 12;
export const TAG_SIZE_BYTES = 16;

export const VERSION_V1 = 0x01;
export const V1_OVERHEAD_BYTES = 1 + NONCE_SIZE_BYTES + TAG_SIZE_BYTES; // 29
export const INLINE_BLOB_IDX = -1;
export const MAX_INLINE_CIPHER_BYTES = 64 * 1024; // 65536
export const MAX_THUMBNAIL_BYTES = 40 * 1024; // 40960

export const VERSION_V2 = 0x02;
export const V2_NONCE_PREFIX_SIZE_BYTES = 8;
export const V2_HEADER_SIZE_BYTES = 1 + 4 + V2_NONCE_PREFIX_SIZE_BYTES; // 13
export const DEFAULT_CHUNK_SIZE_BYTES = 4 * 1024 * 1024; // 4194304
export const MIN_CHUNK_SIZE_BYTES = 1;
export const MAX_CHUNK_SIZE_BYTES = 16 * 1024 * 1024; // 16777216

export const PAYLOAD_SCHEMA_VERSION = 1;
export const MAX_PASTE_UUID_LENGTH = 64;

const SHA256_HEX_RE = /^[0-9a-fA-F]{64}$/;

export type CloudEnvelopeErrorReason =
  | "InvalidKey"
  | "InvalidInput"
  | "UnsupportedVersion"
  | "TruncatedData"
  | "InvalidChunkSize"
  | "AuthenticationFailed"
  | "InvalidPayload"
  | "Sha256Mismatch"
  | "ChunkLimitExceeded"
  | "Io";

export class CloudEnvelopeError extends Error {
  readonly reason: CloudEnvelopeErrorReason;
  readonly cause?: unknown;

  constructor(
    reason: CloudEnvelopeErrorReason,
    message: string,
    options?: { cause?: unknown },
  ) {
    super(message);
    this.name = "CloudEnvelopeError";
    this.reason = reason;
    if (options && "cause" in options) {
      this.cause = options.cause;
    }
  }
}

export function isValidSha256Hex(value: string): boolean {
  return SHA256_HEX_RE.test(value);
}

export function validateChunkSize(chunkSize: number): void {
  if (
    !Number.isInteger(chunkSize) ||
    chunkSize < MIN_CHUNK_SIZE_BYTES ||
    chunkSize > MAX_CHUNK_SIZE_BYTES
  ) {
    throw new CloudEnvelopeError(
      "InvalidChunkSize",
      `chunkSize must be in ${MIN_CHUNK_SIZE_BYTES}..=${MAX_CHUNK_SIZE_BYTES}, got ${chunkSize}`,
    );
  }
}
