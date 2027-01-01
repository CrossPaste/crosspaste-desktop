import { readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import {
  CROSSPASTE_SEED,
  CrossPasteHash,
  StreamingMurmurHash3,
  formatHex128,
  hash128x64,
} from "../index";

const CURRENT_DIR = path.dirname(fileURLToPath(import.meta.url));
const FIXTURES_DIR = path.resolve(
  CURRENT_DIR,
  "../../../../../../crates/crosspaste-core/tests/fixtures",
);

interface GoldenHashCase {
  base64: string;
  hash: string;
}

interface GoldenHashArrayCase {
  items: string[];
  hash: string;
}

interface KotlinGoldenFixture {
  hashes: GoldenHashCase[];
  hashArrays: GoldenHashArrayCase[];
}

interface FileHashGoldenCase {
  size: number;
  seed: number;
  hash: string;
}

interface FileHashGoldenFixture {
  fileBufferSize: number;
  cases: FileHashGoldenCase[];
}

const kotlinGolden: KotlinGoldenFixture = JSON.parse(
  readFileSync(path.join(FIXTURES_DIR, "kotlin_golden.json"), "utf8"),
);

const fileHashGolden: FileHashGoldenFixture = JSON.parse(
  readFileSync(path.join(FIXTURES_DIR, "kotlin_file_hash_golden.json"), "utf8"),
);

function generatePatternBytes(size: number, seed: number): Uint8Array {
  const out = new Uint8Array(size);
  for (let i = 0; i < size; i++) {
    out[i] = (i * 31 + seed) & 0xff;
  }
  return out;
}

function hashStreamed(input: Uint8Array, seed: number, pieceSize: number): [bigint, bigint] {
  const streaming = new StreamingMurmurHash3(seed);
  const step = Math.max(1, pieceSize);
  for (let offset = 0; offset < input.byteLength; offset += step) {
    streaming.update(input.subarray(offset, Math.min(offset + step, input.byteLength)));
  }
  return streaming.finish();
}

describe("CrossPasteHash golden vectors (crosspaste-core parity)", () => {
  it("matches every raw-byte hash vector in kotlin_golden.json", () => {
    expect(kotlinGolden.hashes.length).toBeGreaterThan(0);
    for (const { base64, hash } of kotlinGolden.hashes) {
      const bytes = CrossPasteHash.base64Decode(base64);
      expect(CrossPasteHash.hashBytes(bytes), `base64=${base64}`).toBe(hash);
      // Verify slice view with non-zero byteOffset produces identical output
      const padded = new Uint8Array(bytes.byteLength + 7);
      padded.set(bytes, 3);
      const sub = padded.subarray(3, 3 + bytes.byteLength);
      expect(CrossPasteHash.hashBytes(sub), `subarray base64=${base64}`).toBe(hash);
      // Verify Int8Array compatibility
      const signed = new Int8Array(sub.buffer, sub.byteOffset, sub.byteLength);
      expect(CrossPasteHash.hashBytes(signed), `Int8Array base64=${base64}`).toBe(hash);
    }
  });

  it("matches every UTF-8 string array hash vector in kotlin_golden.json", () => {
    expect(kotlinGolden.hashArrays.length).toBeGreaterThan(0);
    for (const { items, hash } of kotlinGolden.hashArrays) {
      expect(CrossPasteHash.hashStrings(items), JSON.stringify(items)).toBe(hash);
      expect(CrossPasteHash.hashText(items.join("")), JSON.stringify(items)).toBe(hash);
    }
  });

  it("matches every file hash vector in kotlin_file_hash_golden.json", () => {
    expect(fileHashGolden.cases).toHaveLength(13);
    for (const { size, seed, hash } of fileHashGolden.cases) {
      const content = generatePatternBytes(size, seed);
      expect(CrossPasteHash.hashFileBytes(content), `file size=${size}`).toBe(hash);

      if (size === 0) {
        expect(CrossPasteHash.hashBytes(content)).toBe("");
        expect(hash).not.toBe("");
      } else {
        expect(CrossPasteHash.hashBytes(content), `bytes size=${size}`).toBe(hash);
      }

      for (const piece of [1, 7, 16, 4093]) {
        if (size > 200_000 && piece < 16) continue;
        const [h1, h2] = hashStreamed(content, CROSSPASTE_SEED, piece);
        expect(formatHex128(h1, h2), `size=${size} piece=${piece}`).toBe(hash);
      }
    }
  });

  it("matches one-shot and streaming MurmurHash3 across seeds, boundaries, and high-bit tails", () => {
    const sample = new TextEncoder().encode("Test string");
    for (const seed of [0, 1, 42, 0xdeadbeef, 0xffffffff]) {
      expect(hashStreamed(sample, seed, 3)).toEqual(hash128x64(sample, seed));
    }

    for (let len = 1; len <= 31; len++) {
      const highBitBytes = Uint8Array.from({ length: len }, (_, i) => (0x80 + i) & 0xff);
      expect(hashStreamed(highBitBytes, 42, 5), `len=${len}`).toEqual(
        hash128x64(highBitBytes, 42),
      );
    }

    const streaming = new StreamingMurmurHash3(42);
    const buf = new Uint8Array([1, 2, 3, 0x80, 0xff]);
    streaming.update(buf, 2);
    expect(streaming.finish()).toEqual(hash128x64(buf.subarray(2), 42));
  });

  it("rejects out-of-bounds StreamingMurmurHash3.update ranges", () => {
    const input = new Uint8Array(8);
    expect(() => new StreamingMurmurHash3().update(input, -1)).toThrow(RangeError);
    expect(() => new StreamingMurmurHash3().update(input, 9)).toThrow(RangeError);
    expect(() => new StreamingMurmurHash3().update(input, 4, 5)).toThrow(RangeError);
    expect(() => new StreamingMurmurHash3().update(input, 0, -1)).toThrow(RangeError);
  });

  it("round-trips base64Encode and base64Decode", () => {
    const payload = generatePatternBytes(70_000, 7);
    const encoded = CrossPasteHash.base64Encode(payload);
    expect(CrossPasteHash.base64Decode(encoded)).toEqual(payload);
  });
});
