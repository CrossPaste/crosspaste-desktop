/**
 * MurmurHash3 x64 128-bit implementation, bit-compatible with
 * `crates/crosspaste-core/src/codec/murmur3.rs`.
 */

const MASK64 = 0xffff_ffff_ffff_ffffn;
const C1 = 0x87c3_7b91_1142_53d5n;
const C2 = 0x4cf5_ad43_2745_937fn;
const M = 5n;
const N1 = 0x52dc_e729n;
const N2 = 0x3849_5ab5n;
const FMIX1 = 0xff51_afd7_ed55_8ccdn;
const FMIX2 = 0xc4ce_b9fe_1a85_ec53n;
const BLOCK_SIZE = 16;

const HEX_TABLE: readonly string[] = Array.from({ length: 256 }, (_, i) =>
  i.toString(16).padStart(2, "0"),
);

function rotl64(x: bigint, r: bigint): bigint {
  return ((x << r) | (x >> (64n - r))) & MASK64;
}

function mixK1(k: bigint): bigint {
  return (rotl64((k * C1) & MASK64, 31n) * C2) & MASK64;
}

function mixK2(k: bigint): bigint {
  return (rotl64((k * C2) & MASK64, 33n) * C1) & MASK64;
}

function fmix64(h: bigint): bigint {
  h ^= h >> 33n;
  h = (h * FMIX1) & MASK64;
  h ^= h >> 33n;
  h = (h * FMIX2) & MASK64;
  return h ^ (h >> 33n);
}

function readLittleEndian(bytes: Uint8Array, start: number, end: number): bigint {
  let acc = 0n;
  for (let i = start; i < end; i++) {
    acc ^= BigInt(bytes[i]) << BigInt(8 * (i - start));
  }
  return acc;
}

function processBlock(
  state: [bigint, bigint],
  k1: bigint,
  k2: bigint,
): void {
  let h1 = state[0];
  let h2 = state[1];

  h1 ^= mixK1(k1);
  h1 = (rotl64(h1, 27n) + h2) & MASK64;
  h1 = ((h1 * M) + N1) & MASK64;

  h2 ^= mixK2(k2);
  h2 = (rotl64(h2, 31n) + h1) & MASK64;
  h2 = ((h2 * M) + N2) & MASK64;

  state[0] = h1;
  state[1] = h2;
}

function finalize(
  h1: bigint,
  h2: bigint,
  tail: Uint8Array,
  tailLen: number,
  totalLen: bigint,
): [bigint, bigint] {
  if (tailLen > 8) {
    h2 ^= mixK2(readLittleEndian(tail, 8, tailLen));
  }
  if (tailLen > 0) {
    h1 ^= mixK1(readLittleEndian(tail, 0, Math.min(tailLen, 8)));
  }

  h1 ^= totalLen;
  h2 ^= totalLen;
  h1 = (h1 + h2) & MASK64;
  h2 = (h2 + h1) & MASK64;
  h1 = fmix64(h1);
  h2 = fmix64(h2);
  h1 = (h1 + h2) & MASK64;
  h2 = (h2 + h1) & MASK64;
  return [h1, h2];
}

/**
 * Compute MurmurHash3 x64 128-bit `[h1, h2]` for `key` with unsigned 32-bit `seed`.
 */
export function hash128x64(key: Uint8Array, seed = 0): [bigint, bigint] {
  const seed64 = BigInt(seed >>> 0);
  const state: [bigint, bigint] = [seed64, seed64];
  const blockCount = Math.floor(key.byteLength / BLOCK_SIZE);

  if (blockCount > 0) {
    const view = new DataView(key.buffer, key.byteOffset, key.byteLength);
    for (let i = 0; i < blockCount; i++) {
      const offset = i * BLOCK_SIZE;
      const k1 = view.getBigUint64(offset, true);
      const k2 = view.getBigUint64(offset + 8, true);
      processBlock(state, k1, k2);
    }
  }

  const tailOffset = blockCount * BLOCK_SIZE;
  const tail = key.subarray(tailOffset);
  return finalize(state[0], state[1], tail, tail.byteLength, BigInt(key.byteLength));
}

/**
 * Incremental MurmurHash3 x64 128-bit matching `StreamingMurmurHash3` in `crosspaste-core`.
 */
export class StreamingMurmurHash3 {
  private readonly state: [bigint, bigint];
  private totalLen = 0n;
  private readonly buffer = new Uint8Array(BLOCK_SIZE);
  private readonly bufferView = new DataView(this.buffer.buffer);
  private bufferSize = 0;

  constructor(seed = 0) {
    const seed64 = BigInt(seed >>> 0);
    this.state = [seed64, seed64];
  }

  update(input: Uint8Array, offset = 0, length = input.byteLength - offset): void {
    if (offset < 0 || length < 0 || offset + length > input.byteLength) {
      throw new RangeError(
        `Invalid slice range: offset=${offset}, length=${length}, byteLength=${input.byteLength}`,
      );
    }
    if (length === 0) return;

    this.totalLen = (this.totalLen + BigInt(length)) & MASK64;

    let slice =
      offset === 0 && length === input.byteLength
        ? input
        : input.subarray(offset, offset + length);

    if (this.bufferSize > 0) {
      const take = Math.min(BLOCK_SIZE - this.bufferSize, slice.byteLength);
      this.buffer.set(slice.subarray(0, take), this.bufferSize);
      this.bufferSize += take;
      slice = slice.subarray(take);
      if (this.bufferSize < BLOCK_SIZE) return;

      processBlock(
        this.state,
        this.bufferView.getBigUint64(0, true),
        this.bufferView.getBigUint64(8, true),
      );
      this.bufferSize = 0;
    }

    const blockCount = Math.floor(slice.byteLength / BLOCK_SIZE);
    if (blockCount > 0) {
      const view = new DataView(slice.buffer, slice.byteOffset, slice.byteLength);
      for (let i = 0; i < blockCount; i++) {
        const blockOffset = i * BLOCK_SIZE;
        processBlock(
          this.state,
          view.getBigUint64(blockOffset, true),
          view.getBigUint64(blockOffset + 8, true),
        );
      }
    }

    const tail = slice.subarray(blockCount * BLOCK_SIZE);
    if (tail.byteLength > 0) {
      this.buffer.set(tail, 0);
      this.bufferSize = tail.byteLength;
    }
  }

  finish(): [bigint, bigint] {
    return finalize(
      this.state[0],
      this.state[1],
      this.buffer,
      this.bufferSize,
      this.totalLen,
    );
  }
}

/**
 * Format `[h1, h2]` as 32 lowercase hex characters, each 64-bit half little-endian
 * (matches `crosspaste_core::codec::hex128`).
 */
export function formatHex128(h1: bigint, h2: bigint): string {
  let out = "";
  let v1 = h1;
  for (let i = 0; i < 8; i++) {
    out += HEX_TABLE[Number(v1 & 0xffn)];
    v1 >>= 8n;
  }
  let v2 = h2;
  for (let i = 0; i < 8; i++) {
    out += HEX_TABLE[Number(v2 & 0xffn)];
    v2 >>= 8n;
  }
  return out;
}
