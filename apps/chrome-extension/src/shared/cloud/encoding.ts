import {
  base64Decode as coreBase64Decode,
  base64Encode as coreBase64Encode,
} from "@/shared/core";

const textEncoder = new TextEncoder();
const textDecoderStrict = new TextDecoder("utf-8", { fatal: true });

const HEX_CHARS = "0123456789abcdef";
const STRICT_BASE64_RE = /^(?:[A-Za-z0-9+/]{4})*(?:[A-Za-z0-9+/]{2}==|[A-Za-z0-9+/]{3}=)?$/;
const STRICT_BASE64URL_RE = /^[A-Za-z0-9_-]*$/;

/** UTF-8 encode string into bytes. */
export function utf8Encode(text: string): Uint8Array<ArrayBuffer> {
  const encoded = textEncoder.encode(text);
  return toArrayBufferView(encoded);
}

/** Strict UTF-8 decode bytes into string (throws on invalid UTF-8 sequences). */
export function utf8DecodeStrict(bytes: Uint8Array): string {
  return textDecoderStrict.decode(bytes);
}

/**
 * Ensures a `Uint8Array` is backed by a standard `ArrayBuffer` (required by strict
 * TypeScript DOM `BufferSource` overloads on WebCrypto APIs).
 */
export function toArrayBufferView(bytes: Uint8Array): Uint8Array<ArrayBuffer> {
  if (bytes.buffer instanceof ArrayBuffer) {
    return bytes as Uint8Array<ArrayBuffer>;
  }
  const copy = new Uint8Array(bytes.byteLength);
  copy.set(bytes);
  return copy;
}

/** Encode bytes as lowercase hex. */
export function hexEncode(bytes: Uint8Array): string {
  let out = "";
  for (let i = 0; i < bytes.byteLength; i++) {
    const b = bytes[i];
    out += HEX_CHARS[b >> 4] + HEX_CHARS[b & 0x0f];
  }
  return out;
}

/** Decode ASCII hex string into bytes (throws on odd length or non-hex chars). */
export function hexDecode(hex: string): Uint8Array<ArrayBuffer> {
  if (hex.length % 2 !== 0) {
    throw new Error(`Invalid hex string length: ${hex.length}`);
  }
  const out = new Uint8Array(hex.length / 2);
  for (let i = 0; i < out.length; i++) {
    const hi = parseHexNibble(hex.charCodeAt(i * 2));
    const lo = parseHexNibble(hex.charCodeAt(i * 2 + 1));
    if (hi < 0 || lo < 0) {
      throw new Error(`Invalid hex character at index ${i * 2}`);
    }
    out[i] = (hi << 4) | lo;
  }
  return out;
}

function parseHexNibble(code: number): number {
  if (code >= 0x30 && code <= 0x39) return code - 0x30;
  if (code >= 0x61 && code <= 0x66) return code - 0x61 + 10;
  if (code >= 0x41 && code <= 0x46) return code - 0x41 + 10;
  return -1;
}

/** Standard RFC 4648 base64 encode (with `=` padding). */
export function base64Encode(bytes: Uint8Array): string {
  return coreBase64Encode(bytes);
}

/** Standard base64 decode (accepts unpadded or padded standard base64). */
export function base64Decode(encoded: string): Uint8Array<ArrayBuffer> {
  return toArrayBufferView(coreBase64Decode(encoded));
}

/**
 * Strict RFC 4648 base64 decoder. Rejects whitespace, non-alphabet characters,
 * invalid padding lengths, and non-canonical non-zero trailing pad bits.
 */
export function decodeStrictBase64(raw: string): Uint8Array<ArrayBuffer> | null {
  if (raw.length === 0) return new Uint8Array(0);
  if (raw.length % 4 !== 0 || !STRICT_BASE64_RE.test(raw)) {
    return null;
  }
  // Verify canonical zero trailing bits when padded.
  if (raw.endsWith("==")) {
    const prev = base64CharValue(raw.charCodeAt(raw.length - 3));
    if ((prev & 0x0f) !== 0) return null;
  } else if (raw.endsWith("=")) {
    const prev = base64CharValue(raw.charCodeAt(raw.length - 2));
    if ((prev & 0x03) !== 0) return null;
  }
  try {
    return base64Decode(raw);
  } catch {
    return null;
  }
}

function base64CharValue(code: number): number {
  if (code >= 0x41 && code <= 0x5a) return code - 0x41; // A-Z
  if (code >= 0x61 && code <= 0x7a) return code - 0x61 + 26; // a-z
  if (code >= 0x30 && code <= 0x39) return code - 0x30 + 52; // 0-9
  if (code === 0x2b) return 62; // +
  if (code === 0x2f) return 63; // /
  return -1;
}

/** Unpadded RFC 4648 §5 base64url encode (matches Rust `URL_SAFE_NO_PAD`). */
export function base64UrlEncode(bytes: Uint8Array): string {
  return base64Encode(bytes)
    .replace(/\+/g, "-")
    .replace(/\//g, "_")
    .replace(/=+$/g, "");
}

/** Base64url decode (accepts unpadded or properly padded base64url). */
export function base64UrlDecode(raw: string): Uint8Array<ArrayBuffer> {
  const unpadded = raw.replace(/=+$/g, "");
  if (!STRICT_BASE64URL_RE.test(unpadded)) {
    throw new Error("Invalid base64url character");
  }
  const rem = unpadded.length % 4;
  if (rem === 1) {
    throw new Error("Invalid base64url length");
  }
  const standard =
    unpadded.replace(/-/g, "+").replace(/_/g, "/") +
    (rem === 0 ? "" : "=".repeat(4 - rem));
  const decoded = decodeStrictBase64(standard);
  if (!decoded) {
    throw new Error("Malformed base64url payload");
  }
  return decoded;
}

/** Constant-time equality comparison for equal-length ASCII strings or byte arrays. */
export function constantTimeEqualBytes(a: Uint8Array, b: Uint8Array): boolean {
  if (a.byteLength !== b.byteLength) return false;
  let diff = 0;
  for (let i = 0; i < a.byteLength; i++) {
    diff |= a[i] ^ b[i];
  }
  return diff === 0;
}

export function constantTimeEqualAscii(a: string, b: string): boolean {
  if (a.length !== b.length) return false;
  let diff = 0;
  for (let i = 0; i < a.length; i++) {
    diff |= a.charCodeAt(i) ^ b.charCodeAt(i);
  }
  return diff === 0;
}

// ─── Streaming SHA-256 (FIPS 180-4, O(1) RAM) ───────────────────────────

const SHA256_K = new Uint32Array([
  0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1,
  0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3,
  0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786,
  0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
  0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147,
  0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13,
  0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
  0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
  0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a,
  0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208,
  0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
]);

function rotr32(x: number, n: number): number {
  return (x >>> n) | (x << (32 - n));
}

/**
 * Incremental FIPS 180-4 SHA-256 hasher using constant O(1) memory, enabling
 * single-pass streaming plaintext verification across multi-megabyte v2 blobs.
 */
export class StreamingSha256 {
  private readonly h = new Uint32Array([
    0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
    0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
  ]);
  private readonly buffer = new Uint8Array(64);
  private readonly w = new Uint32Array(64);
  private bufferLength = 0;
  private totalBytes = 0n;

  update(data: Uint8Array): this {
    if (data.byteLength === 0) return this;
    this.totalBytes += BigInt(data.byteLength);

    let offset = 0;
    if (this.bufferLength > 0) {
      const needed = 64 - this.bufferLength;
      const take = Math.min(needed, data.byteLength);
      this.buffer.set(data.subarray(0, take), this.bufferLength);
      this.bufferLength += take;
      offset += take;
      if (this.bufferLength === 64) {
        this.compressBlock(this.buffer, 0);
        this.bufferLength = 0;
      }
    }

    while (offset + 64 <= data.byteLength) {
      this.compressBlock(data, offset);
      offset += 64;
    }

    if (offset < data.byteLength) {
      const remaining = data.byteLength - offset;
      this.buffer.set(data.subarray(offset), 0);
      this.bufferLength = remaining;
    }
    return this;
  }

  /** Returns the 32-byte digest without mutating the running hasher state. */
  digest(): Uint8Array<ArrayBuffer> {
    const hCopy = new Uint32Array(this.h);
    const tail = new Uint8Array(this.bufferLength < 56 ? 64 : 128);
    tail.set(this.buffer.subarray(0, this.bufferLength), 0);
    tail[this.bufferLength] = 0x80;

    const totalBits = this.totalBytes * 8n;
    const view = new DataView(tail.buffer);
    const hi = Number((totalBits >> 32n) & 0xffffffffn);
    const lo = Number(totalBits & 0xffffffffn);
    view.setUint32(tail.length - 8, hi, false);
    view.setUint32(tail.length - 4, lo, false);

    const wCopy = new Uint32Array(64);
    for (let off = 0; off < tail.length; off += 64) {
      compressInto(hCopy, wCopy, tail, off);
    }

    const out = new Uint8Array(32);
    const outView = new DataView(out.buffer);
    for (let i = 0; i < 8; i++) {
      outView.setUint32(i * 4, hCopy[i], false);
    }
    return out;
  }

  /** Returns the 64-char lowercase hex digest without mutating the running state. */
  digestHex(): string {
    return hexEncode(this.digest());
  }

  private compressBlock(block: Uint8Array, offset: number): void {
    compressInto(this.h, this.w, block, offset);
  }
}

function compressInto(
  h: Uint32Array,
  w: Uint32Array,
  block: Uint8Array,
  offset: number,
): void {
  for (let i = 0; i < 16; i++) {
    const j = offset + i * 4;
    w[i] =
      ((block[j] << 24) |
        (block[j + 1] << 16) |
        (block[j + 2] << 8) |
        block[j + 3]) >>>
      0;
  }
  for (let i = 16; i < 64; i++) {
    const s0 = rotr32(w[i - 15], 7) ^ rotr32(w[i - 15], 18) ^ (w[i - 15] >>> 3);
    const s1 = rotr32(w[i - 2], 17) ^ rotr32(w[i - 2], 19) ^ (w[i - 2] >>> 10);
    w[i] = (w[i - 16] + s0 + w[i - 7] + s1) >>> 0;
  }

  let a = h[0];
  let b = h[1];
  let c = h[2];
  let d = h[3];
  let e = h[4];
  let f = h[5];
  let g = h[6];
  let hh = h[7];

  for (let i = 0; i < 64; i++) {
    const s1 = rotr32(e, 6) ^ rotr32(e, 11) ^ rotr32(e, 25);
    const ch = (e & f) ^ (~e & g);
    const temp1 = (hh + s1 + ch + SHA256_K[i] + w[i]) >>> 0;
    const s0 = rotr32(a, 2) ^ rotr32(a, 13) ^ rotr32(a, 22);
    const maj = (a & b) ^ (a & c) ^ (b & c);
    const temp2 = (s0 + maj) >>> 0;

    hh = g;
    g = f;
    f = e;
    e = (d + temp1) >>> 0;
    d = c;
    c = b;
    b = a;
    a = (temp1 + temp2) >>> 0;
  }

  h[0] = (h[0] + a) >>> 0;
  h[1] = (h[1] + b) >>> 0;
  h[2] = (h[2] + c) >>> 0;
  h[3] = (h[3] + d) >>> 0;
  h[4] = (h[4] + e) >>> 0;
  h[5] = (h[5] + f) >>> 0;
  h[6] = (h[6] + g) >>> 0;
  h[7] = (h[7] + hh) >>> 0;
}

/** Computes lowercase hex SHA-256 of `bytes`. */
export function sha256Hex(bytes: Uint8Array): string {
  return new StreamingSha256().update(bytes).digestHex();
}

/** Computes lowercase hex SHA-256 of UTF-8 text. */
export function sha256HexUtf8(text: string): string {
  return sha256Hex(utf8Encode(text));
}
