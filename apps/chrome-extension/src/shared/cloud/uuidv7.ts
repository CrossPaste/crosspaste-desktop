/**
 * RFC 9562 UUID v7 generator and cloud `itemId` / `pasteUuid` validation.
 *
 * Layout (128 bits):
 * - 48 bits: Unix timestamp in milliseconds (big-endian, monotonic within same ms)
 * - 4 bits:  version = 0b0111 (7)
 * - 12 bits: monotonic counter / sub-ms randomness (`rand_a`)
 * - 2 bits:  variant = 0b10 (RFC 4122/9562)
 * - 62 bits: cryptographic randomness (`rand_b`)
 */

const UUID_V7_RE =
  /^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i;
const INVALID_ITEM_ID_CHARS = /[\x00-\x1f\x7f/\\\s]/;
export const MAX_CLOUD_ITEM_ID_LENGTH = 64;

const HEX: readonly string[] = Array.from({ length: 256 }, (_, i) =>
  i.toString(16).padStart(2, "0"),
);

let lastTimestampMs = 0;
let lastSeq12 = 0;

/**
 * Generates a canonical lowercase RFC 9562 UUID v7 string.
 * Monotonically ordered even when called multiple times within the same millisecond.
 */
export function generateUuidV7(nowMs: number = Date.now()): string {
  const bytes = new Uint8Array(16);
  crypto.getRandomValues(bytes);

  let ts = Math.max(0, Math.floor(nowMs));
  let seq12: number;

  if (ts > lastTimestampMs) {
    lastTimestampMs = ts;
    // Start each new millisecond with a random 11-bit offset (leaves >= 2048 headroom).
    seq12 = ((bytes[6] & 0x07) << 8) | bytes[7];
    lastSeq12 = seq12;
  } else {
    // Same or slightly regressed wall clock: increment monotonic 12-bit sequence.
    if (lastSeq12 >= 0x0fff) {
      lastTimestampMs += 1;
      lastSeq12 = 0;
    } else {
      lastSeq12 += 1;
    }
    ts = lastTimestampMs;
    seq12 = lastSeq12;
  }

  // 48-bit big-endian Unix ms timestamp
  const hi = Math.floor(ts / 0x100000000);
  const lo = ts >>> 0;
  bytes[0] = (hi >>> 8) & 0xff;
  bytes[1] = hi & 0xff;
  bytes[2] = (lo >>> 24) & 0xff;
  bytes[3] = (lo >>> 16) & 0xff;
  bytes[4] = (lo >>> 8) & 0xff;
  bytes[5] = lo & 0xff;

  // Version 7 (0111) + 12-bit monotonic seq
  bytes[6] = 0x70 | ((seq12 >>> 8) & 0x0f);
  bytes[7] = seq12 & 0xff;

  // Variant 10xxxxxx
  bytes[8] = (bytes[8] & 0x3f) | 0x80;

  return (
    HEX[bytes[0]] +
    HEX[bytes[1]] +
    HEX[bytes[2]] +
    HEX[bytes[3]] +
    "-" +
    HEX[bytes[4]] +
    HEX[bytes[5]] +
    "-" +
    HEX[bytes[6]] +
    HEX[bytes[7]] +
    "-" +
    HEX[bytes[8]] +
    HEX[bytes[9]] +
    "-" +
    HEX[bytes[10]] +
    HEX[bytes[11]] +
    HEX[bytes[12]] +
    HEX[bytes[13]] +
    HEX[bytes[14]] +
    HEX[bytes[15]]
  );
}

/** Returns true if `value` is a syntactically valid RFC 9562 UUID v7 string. */
export function isUuidV7(value: string): boolean {
  return UUID_V7_RE.test(value);
}

/**
 * Validates that `itemId` conforms to `crosspaste-cloud` itemId constraints:
 * 1..=64 non-whitespace chars without `/`, `\`, control chars, `.`, or `..`.
 */
export function isValidCloudItemId(itemId: string): boolean {
  if (
    itemId.length === 0 ||
    itemId.length > MAX_CLOUD_ITEM_ID_LENGTH ||
    itemId === "." ||
    itemId === ".." ||
    INVALID_ITEM_ID_CHARS.test(itemId)
  ) {
    return false;
  }
  return true;
}
